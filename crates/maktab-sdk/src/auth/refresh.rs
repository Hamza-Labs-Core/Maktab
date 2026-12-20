//! Serialized, single-use refresh on the installation.
//!
//! Refresh secrets are one-time: presenting a spent one revokes the whole grant family.
//! So every refresh holds the store's lock, re-reads the stored generation, and skips the
//! network when another task or process already rotated. If the outcome of a refresh
//! call is unknown (sent, but no answer), the old secret may already be spent: the client
//! forgets the grant and signs in again rather than risk reuse.
//!
//! Credentials live only in platform-protected storage (Keychain, Keystore, DPAPI, Secret
//! Service). Unprotected stores are refused, and logout forgets both the grant and the
//! installation proof key.

use core::fmt;
use maktab_crypto::SecretString;
use maktab_protocol::native::NativeTokenResponse;
use maktab_protocol::DeviceId;

/// How a credential or key store protects its contents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protection {
    /// Non-exportable hardware-backed key (Secure Enclave, StrongBox, TPM).
    Hardware,
    /// OS credential store bound to the user/app.
    OsProtected,
    /// Plain files or memory without OS protection: refused.
    Unprotected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreError {
    Unavailable,
    Unprotected,
}

/// Stored grant: the current refresh secret and its generation.
#[derive(Clone)]
pub struct StoredGrant {
    pub refresh_token: SecretString,
    pub generation: u64,
    pub device_id: DeviceId,
}

impl fmt::Debug for StoredGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredGrant")
            .field("generation", &self.generation)
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

/// Platform credential store. `lock` must serialize refresh across tasks and processes
/// of this installation (an OS mutex, file lock or keychain transaction).
pub trait CredentialStore: Send + Sync {
    fn protection(&self) -> Protection;
    fn lock(&self) -> Result<Box<dyn CredentialLock + '_>, StoreError>;
}

/// Held for the whole refresh.
pub trait CredentialLock {
    fn load(&self) -> Result<Option<StoredGrant>, StoreError>;
    fn save(&self, grant: StoredGrant) -> Result<(), StoreError>;
    fn clear(&self) -> Result<(), StoreError>;
}

/// Installation proof key storage.
pub trait InstallationKeys: Send + Sync {
    fn protection(&self) -> Protection;
    /// Delete the private key; a later sign-in enrolls a new key.
    fn forget(&self) -> Result<(), StoreError>;
}

/// Result of one refresh call as the client observed it.
#[derive(Debug)]
pub enum RefreshCall {
    Issued(NativeTokenResponse),
    /// The region answered `invalid_grant` (spent, revoked, removed device, ...).
    Rejected,
    /// Definite non-answer before sending, or a 503 answer: nothing was consumed.
    Unavailable,
    /// Sent but no answer: the secret may have been consumed.
    Ambiguous,
}

#[derive(Debug)]
pub enum RefreshOutcome {
    /// New tokens; the successor secret is stored.
    Refreshed(NativeTokenResponse),
    /// Someone else rotated first: use the stored grant at this generation.
    AlreadyRotated { generation: u64 },
    /// Try again later; nothing changed.
    RetryLater,
    /// The grant is gone; sign in again.
    SignInAgain,
}

/// Serializes refresh for one installation and owns its proof key's lifecycle.
pub struct RefreshCoordinator<S: CredentialStore, K: InstallationKeys> {
    store: S,
    keys: K,
}

fn keyring_event(outcome: &'static str, reason: &'static str) {
    tracing::info!(name: "native.keyring", outcome, reason);
}

impl<S: CredentialStore, K: InstallationKeys> RefreshCoordinator<S, K> {
    /// Both the credential store and the proof-key store must be platform protected.
    pub fn new(store: S, keys: K) -> Result<Self, StoreError> {
        if store.protection() == Protection::Unprotected
            || keys.protection() == Protection::Unprotected
        {
            keyring_event("rejected", "forbidden");
            return Err(StoreError::Unprotected);
        }
        keyring_event("accepted", "none");
        Ok(Self { store, keys })
    }

    /// Refresh the grant the caller saw at `observed_generation`.
    pub fn refresh(
        &self,
        observed_generation: u64,
        call: impl FnOnce(&SecretString) -> RefreshCall,
    ) -> Result<RefreshOutcome, StoreError> {
        let lock = self.store.lock()?;
        let Some(current) = lock.load()? else {
            return Ok(RefreshOutcome::SignInAgain);
        };
        if current.generation != observed_generation {
            return Ok(RefreshOutcome::AlreadyRotated {
                generation: current.generation,
            });
        }
        match call(&current.refresh_token) {
            RefreshCall::Issued(response) => {
                lock.save(StoredGrant {
                    refresh_token: SecretString::new(response.refresh_token.clone()),
                    generation: current.generation + 1,
                    device_id: response.device_id,
                })?;
                Ok(RefreshOutcome::Refreshed(response))
            }
            RefreshCall::Unavailable => Ok(RefreshOutcome::RetryLater),
            RefreshCall::Rejected | RefreshCall::Ambiguous => {
                lock.clear()?;
                Ok(RefreshOutcome::SignInAgain)
            }
        }
    }

    /// Logout: forget the grant and the installation key. Both are always attempted;
    /// the first error is returned.
    pub fn forget(&self) -> Result<(), StoreError> {
        let grant = self.store.lock().and_then(|lock| lock.clear());
        let key = self.keys.forget();
        let result = grant.and(key);
        keyring_event(
            if result.is_ok() {
                "revoked"
            } else {
                "rejected"
            },
            if result.is_ok() {
                "none"
            } else {
                "temporarily_unavailable"
            },
        );
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};
    use uuid::Uuid;

    #[derive(Default)]
    struct MemoryStore {
        grant: Mutex<Option<StoredGrant>>,
        unprotected: bool,
        unavailable: std::sync::atomic::AtomicBool,
    }

    /// Lock that writes through interior mutability of the held guard.
    struct WriteGuard<'a>(Mutex<MutexGuard<'a, Option<StoredGrant>>>);

    impl CredentialLock for WriteGuard<'_> {
        fn load(&self) -> Result<Option<StoredGrant>, StoreError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn save(&self, grant: StoredGrant) -> Result<(), StoreError> {
            **self.0.lock().unwrap() = Some(grant);
            Ok(())
        }
        fn clear(&self) -> Result<(), StoreError> {
            **self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    impl CredentialStore for Arc<MemoryStore> {
        fn protection(&self) -> Protection {
            if self.unprotected {
                Protection::Unprotected
            } else {
                Protection::OsProtected
            }
        }
        fn lock(&self) -> Result<Box<dyn CredentialLock + '_>, StoreError> {
            if self.unavailable.load(Ordering::SeqCst) {
                return Err(StoreError::Unavailable);
            }
            Ok(Box::new(WriteGuard(Mutex::new(self.grant.lock().unwrap()))))
        }
    }

    #[derive(Clone)]
    struct Keys {
        forgotten: Arc<AtomicUsize>,
        protection: Protection,
    }

    impl Keys {
        fn hardware() -> Self {
            Self {
                forgotten: Arc::new(AtomicUsize::new(0)),
                protection: Protection::Hardware,
            }
        }
    }

    impl InstallationKeys for Keys {
        fn protection(&self) -> Protection {
            self.protection
        }
        fn forget(&self) -> Result<(), StoreError> {
            self.forgotten.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn device() -> DeviceId {
        DeviceId(Uuid::from_u128(7))
    }

    fn store_with(generation: u64) -> Arc<MemoryStore> {
        let store = Arc::new(MemoryStore::default());
        *store.grant.lock().unwrap() = Some(StoredGrant {
            refresh_token: SecretString::new("r0"),
            generation,
            device_id: device(),
        });
        store
    }

    fn issued(refresh: &str) -> RefreshCall {
        RefreshCall::Issued(NativeTokenResponse {
            access_token: String::from("a"),
            token_type: String::from("DPoP"),
            expires_in: 300,
            refresh_token: refresh.to_owned(),
            device_id: device(),
        })
    }

    #[test]
    fn unprotected_stores_are_refused() {
        let store = Arc::new(MemoryStore {
            unprotected: true,
            ..MemoryStore::default()
        });
        assert!(matches!(
            RefreshCoordinator::new(store, Keys::hardware()),
            Err(StoreError::Unprotected)
        ));
        let keys = Keys {
            protection: Protection::Unprotected,
            ..Keys::hardware()
        };
        assert!(matches!(
            RefreshCoordinator::new(store_with(0), keys),
            Err(StoreError::Unprotected)
        ));
    }

    #[test]
    fn logout_forgets_the_key_even_when_the_store_fails() {
        let store = store_with(0);
        let coordinator = RefreshCoordinator::new(store.clone(), Keys::hardware()).unwrap();
        store.unavailable.store(true, Ordering::SeqCst);
        assert_eq!(coordinator.forget(), Err(StoreError::Unavailable));
        assert_eq!(coordinator.keys.forgotten.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn concurrent_refreshes_spend_the_secret_once() {
        let store = store_with(0);
        let coordinator = RefreshCoordinator::new(store.clone(), Keys::hardware()).unwrap();
        let calls = AtomicUsize::new(0);
        let outcomes: Vec<RefreshOutcome> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        coordinator
                            .refresh(0, |secret| {
                                assert_eq!(secret.expose(), "r0");
                                calls.fetch_add(1, Ordering::SeqCst);
                                issued("r1")
                            })
                            .unwrap()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| matches!(outcome, RefreshOutcome::Refreshed(_)))
                .count(),
            1
        );
        assert!(outcomes.iter().all(|outcome| matches!(
            outcome,
            RefreshOutcome::Refreshed(_) | RefreshOutcome::AlreadyRotated { generation: 1 }
        )));
        let stored = store.grant.lock().unwrap().clone().unwrap();
        assert_eq!(stored.generation, 1);
        assert_eq!(stored.refresh_token.expose(), "r1");
    }

    #[test]
    fn ambiguous_or_rejected_refresh_means_sign_in_again() {
        for call in [RefreshCall::Ambiguous, RefreshCall::Rejected] {
            let store = store_with(3);
            let coordinator = RefreshCoordinator::new(store.clone(), Keys::hardware()).unwrap();
            assert!(matches!(
                coordinator.refresh(3, |_| call).unwrap(),
                RefreshOutcome::SignInAgain
            ));
            assert!(store.grant.lock().unwrap().is_none());
        }
        let store = store_with(3);
        let coordinator = RefreshCoordinator::new(store.clone(), Keys::hardware()).unwrap();
        assert!(matches!(
            coordinator
                .refresh(3, |_| RefreshCall::Unavailable)
                .unwrap(),
            RefreshOutcome::RetryLater
        ));
        assert_eq!(store.grant.lock().unwrap().as_ref().unwrap().generation, 3);
    }

    #[test]
    fn logout_forgets_grant_and_key() {
        let store = store_with(0);
        let coordinator = RefreshCoordinator::new(store.clone(), Keys::hardware()).unwrap();
        coordinator.forget().unwrap();
        assert!(store.grant.lock().unwrap().is_none());
        assert_eq!(coordinator.keys.forgotten.load(Ordering::SeqCst), 1);
        assert!(matches!(
            coordinator.refresh(0, |_| unreachable!()).unwrap(),
            RefreshOutcome::SignInAgain
        ));
        let debug = format!("{:?}", store_with(1).grant.lock().unwrap().clone().unwrap());
        assert!(!debug.contains("r0"));
    }
}
