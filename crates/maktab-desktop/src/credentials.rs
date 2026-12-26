//! Call only after explicit sign-in or resume. The host provisions an owner-only
//! state directory (inherited private DACL on Windows) shared by suite processes.
use maktab_crypto::{
    base64url_encode, sha256, KeyPurpose, OsRandom, RegionalKey, SealedBox, SecretBytes,
    SecretString,
};
use maktab_protocol::{auth::AuthEnvironment, DeviceId, HomeRegion};
use maktab_sdk::auth::refresh::{
    CredentialLock, CredentialStore, Protection, StoreError, StoredGrant,
};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::PathBuf,
    sync::Arc,
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Unavailable,
    Locked,
    Denied,
    Absent,
    TooLarge,
    Invalid,
}
pub enum Purpose {
    Session,
    Dpop,
    Mirror,
}
pub struct Scope<'a> {
    pub environment: AuthEnvironment,
    pub user: &'a str,
    pub issuer: &'a str,
    pub account: &'a str,
    pub region: HomeRegion,
    pub sandbox: &'a str,
}
pub struct StoreKey {
    label: String,
    region: HomeRegion,
}
impl Scope<'_> {
    pub fn key(&self, purpose: Purpose) -> Result<StoreKey, Failure> {
        let mut input = Vec::new();
        let tag = match purpose {
            Purpose::Session => "session",
            Purpose::Dpop => "dpop",
            Purpose::Mirror => "mirror",
        };
        for part in [
            "maktab.desktop.v1",
            self.environment.as_str(),
            self.user,
            self.issuer,
            self.account,
            self.region.as_str(),
            self.sandbox,
            tag,
        ] {
            if part.is_empty() || part.len() > 4096 {
                return Err(Failure::Invalid);
            }
            input.extend_from_slice(&(part.len() as u32).to_be_bytes());
            input.extend_from_slice(part.as_bytes());
        }
        Ok(StoreKey {
            label: base64url_encode(&sha256(&input)),
            region: self.region,
        })
    }
}
impl StoreKey {
    pub fn label(&self) -> &str {
        &self.label
    }
}
/// Implement only with OS-protected storage. A sandbox must inject its own
/// Secret portal provider and must never retry against the host keyring.
pub trait SecretStore: Send + Sync {
    fn unlock(&self, key: &StoreKey) -> Result<SecretBytes, Failure>;
    fn replace(&self, key: &StoreKey, value: &SecretBytes) -> Result<(), Failure>;
    fn forget(&self, key: &StoreKey) -> Result<(), Failure>;
}
pub fn check_blob(bytes: &[u8]) -> Result<(), Failure> {
    if bytes.len() > 2560 {
        Err(Failure::TooLarge)
    } else {
        Ok(())
    }
}
pub struct NativeStore(Arc<keyring_core::CredentialStore>);
fn classify(error: keyring_core::Error) -> Failure {
    match error {
        keyring_core::Error::NoEntry => Failure::Absent,
        #[cfg(target_os = "linux")]
        keyring_core::Error::NoStorageAccess(e)
            if matches!(
                e.downcast_ref::<secret_service::Error>(),
                Some(secret_service::Error::Locked)
            ) =>
        {
            Failure::Locked
        }
        keyring_core::Error::NoStorageAccess(_) => Failure::Denied,
        keyring_core::Error::TooLong(..) => Failure::TooLarge,
        _ => Failure::Unavailable,
    }
}
impl NativeStore {
    #[cfg(windows)]
    pub fn connect() -> Result<Self, Failure> {
        Ok(Self(
            windows_native_keyring_store::Store::new().map_err(classify)?,
        ))
    }
    #[cfg(target_os = "linux")]
    pub fn connect() -> Result<Self, Failure> {
        if std::path::Path::new("/.flatpak-info").exists()
            || std::env::var_os("FLATPAK_ID").is_some()
        {
            return Err(Failure::Denied);
        }
        Ok(Self(
            zbus_secret_service_keyring_store::Store::new().map_err(classify)?,
        ))
    }
    #[cfg(target_os = "macos")]
    pub fn connect(group: &str) -> Result<Self, Failure> {
        let (team, name) = group.split_once('.').ok_or(Failure::Denied)?;
        if team.len() != 10
            || !team
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            || name.is_empty()
        {
            return Err(Failure::Denied);
        }
        let config = std::collections::HashMap::from([("access-group", group)]);
        Ok(Self(
            apple_native_keyring_store::protected::Store::new_with_configuration(&config)
                .map_err(classify)?,
        ))
    }
    fn entry(&self, key: &StoreKey) -> Result<keyring_core::Entry, Failure> {
        keyring_core::Entry::new_in_store(&self.0, "dev.hamzalabs.maktab", &key.label)
            .map_err(classify)
    }
}
fn operation<T>(
    name: &'static str,
    run: impl FnOnce() -> Result<T, Failure>,
) -> Result<T, Failure> {
    let start = std::time::Instant::now();
    let result = run();
    let failure = match result.as_ref().err() {
        None => "none",
        Some(Failure::Unavailable) => "unavailable",
        Some(Failure::Denied) => "denied",
        Some(Failure::Locked) => "locked",
        Some(Failure::Absent) => "absent",
        Some(Failure::Invalid) => "invalid",
        Some(Failure::TooLarge) => "too_large",
    };
    tracing::info!(name: "credentials.operation", operation=name, platform=std::env::consts::OS, duration_ms=start.elapsed().as_millis() as u64, failure);
    result
}
impl SecretStore for NativeStore {
    fn unlock(&self, key: &StoreKey) -> Result<SecretBytes, Failure> {
        operation("unlock", || {
            self.entry(key)?
                .get_secret()
                .map(SecretBytes::new)
                .map_err(classify)
        })
    }
    fn replace(&self, key: &StoreKey, value: &SecretBytes) -> Result<(), Failure> {
        operation("replace", || {
            check_blob(value.expose())?;
            self.entry(key)?
                .set_secret(value.expose())
                .map_err(classify)
        })
    }
    fn forget(&self, key: &StoreKey) -> Result<(), Failure> {
        operation("forget", || {
            self.entry(key)?.delete_credential().map_err(classify)
        })
    }
}

/// Flatpak host supplies the per-application Secret portal response after
/// user consent. Never persist that response or share it between app IDs.
pub struct PortalStore {
    root: SecretBytes,
    dir: PathBuf,
}
impl PortalStore {
    pub fn new(root: SecretBytes, dir: PathBuf) -> Result<Self, Failure> {
        if root.len() < 32 {
            return Err(Failure::Denied);
        }
        Ok(Self { root, dir })
    }
    fn path(&self, key: &StoreKey) -> PathBuf {
        self.dir.join(format!("{}.wrapped", key.label))
    }
    fn cipher(&self, key: &StoreKey) -> Result<RegionalKey, Failure> {
        RegionalKey::derive(key.region, KeyPurpose::VerifierBox, &self.root)
            .map_err(|_| Failure::Invalid)
    }
}
fn portal_io(e: std::io::Error) -> Failure {
    match e.kind() {
        std::io::ErrorKind::NotFound => Failure::Absent,
        std::io::ErrorKind::PermissionDenied => Failure::Denied,
        _ => Failure::Unavailable,
    }
}
impl SecretStore for PortalStore {
    fn unlock(&self, key: &StoreKey) -> Result<SecretBytes, Failure> {
        operation("unlock", || {
            let mut bytes = Vec::new();
            File::open(self.path(key))
                .map_err(portal_io)?
                .take(4097)
                .read_to_end(&mut bytes)
                .map_err(portal_io)?;
            if bytes.len() > 4096 {
                return Err(Failure::TooLarge);
            }
            self.cipher(key)?
                .open(
                    &[b"desktop.portal.v1", key.label.as_bytes()],
                    &SealedBox::from_bytes(bytes),
                )
                .map_err(|_| Failure::Denied)
        })
    }
    fn replace(&self, key: &StoreKey, value: &SecretBytes) -> Result<(), Failure> {
        operation("replace", || {
            check_blob(value.expose())?;
            let sealed = self
                .cipher(key)?
                .seal(
                    &OsRandom,
                    &[b"desktop.portal.v1", key.label.as_bytes()],
                    value.expose(),
                )
                .map_err(|_| Failure::Unavailable)?;
            let mut tmp = tempfile::NamedTempFile::new_in(&self.dir).map_err(portal_io)?;
            tmp.write_all(sealed.as_bytes()).map_err(portal_io)?;
            tmp.as_file().sync_all().map_err(portal_io)?;
            tmp.persist(self.path(key))
                .map_err(|_| Failure::Unavailable)?;
            Ok(())
        })
    }
    fn forget(&self, key: &StoreKey) -> Result<(), Failure> {
        operation("forget", || {
            fs::remove_file(self.path(key)).map_err(portal_io)
        })
    }
}

pub struct Grants<S> {
    provider: S,
    key: StoreKey,
    dir: PathBuf,
}
impl<S: SecretStore> Grants<S> {
    pub fn new(provider: S, scope: &Scope<'_>, dir: PathBuf) -> Result<Self, Failure> {
        Ok(Self {
            provider,
            key: scope.key(Purpose::Session)?,
            dir,
        })
    }
    fn record(&self) -> PathBuf {
        self.dir.join(format!("{}.sealed", self.key.label))
    }
    fn context(&self) -> [&[u8]; 2] {
        [b"maktab.desktop.grant.v1", self.key.label.as_bytes()]
    }
    fn cipher(&self, create: bool) -> Result<RegionalKey, StoreError> {
        let root = match self.provider.unlock(&self.key) {
            Ok(key) => key,
            Err(Failure::Absent) if create => {
                let key =
                    SecretBytes::random(&OsRandom, 32).map_err(|_| StoreError::Unavailable)?;
                self.provider
                    .replace(&self.key, &key)
                    .map_err(|_| StoreError::Unavailable)?;
                key
            }
            _ => return Err(StoreError::Unavailable),
        };
        // RefreshHandle is MAC-only. Seal the token with the AEAD purpose
        // and bind the record to the desktop format and credential scope.
        RegionalKey::derive(self.key.region, KeyPurpose::UpstreamBox, &root)
            .map_err(|_| StoreError::Unavailable)
    }
}
struct Locked<'a, S> {
    store: &'a Grants<S>,
    _lock: File,
}
fn unavailable(_: std::io::Error) -> StoreError {
    StoreError::Unavailable
}
impl<S: SecretStore> CredentialStore for Grants<S> {
    fn protection(&self) -> Protection {
        Protection::OsProtected
    }
    fn lock(&self) -> Result<Box<dyn CredentialLock + '_>, StoreError> {
        let meta = fs::symlink_metadata(&self.dir).map_err(unavailable)?;
        if !meta.is_dir() {
            return Err(StoreError::Unprotected);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(StoreError::Unprotected);
            }
        }
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join(format!("{}.lock", self.key.label)))
            .map_err(unavailable)?;
        file.lock().map_err(unavailable)?;
        Ok(Box::new(Locked {
            store: self,
            _lock: file,
        }))
    }
}
const LIMIT: usize = 1024 * 1024;
impl<S: SecretStore> CredentialLock for Locked<'_, S> {
    fn load(&self) -> Result<Option<StoredGrant>, StoreError> {
        let file = match File::open(self.store.record()) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(unavailable(e)),
        };
        let mut data = Vec::new();
        file.take((LIMIT + 1) as u64)
            .read_to_end(&mut data)
            .map_err(unavailable)?;
        if data.len() > LIMIT {
            return Err(StoreError::Unavailable);
        }
        let clear = self
            .store
            .cipher(false)?
            .open(&self.store.context(), &SealedBox::from_bytes(data))
            .map_err(|_| StoreError::Unavailable)?;
        let bytes = clear.expose();
        if bytes.len() <= 24 {
            return Err(StoreError::Unavailable);
        }
        let generation =
            u64::from_be_bytes(bytes[..8].try_into().map_err(|_| StoreError::Unavailable)?);
        let device_id =
            DeviceId(Uuid::from_slice(&bytes[8..24]).map_err(|_| StoreError::Unavailable)?);
        let refresh_token = SecretString::new(
            std::str::from_utf8(&bytes[24..]).map_err(|_| StoreError::Unavailable)?,
        );
        Ok(Some(StoredGrant {
            generation,
            device_id,
            refresh_token,
        }))
    }
    fn save(&self, grant: StoredGrant) -> Result<(), StoreError> {
        if grant.refresh_token.is_empty() || grant.refresh_token.len() > LIMIT - 128 {
            return Err(StoreError::Unavailable);
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(24 + grant.refresh_token.len()));
        bytes.extend_from_slice(&grant.generation.to_be_bytes());
        bytes.extend_from_slice(grant.device_id.0.as_bytes());
        bytes.extend_from_slice(grant.refresh_token.expose().as_bytes());
        let sealed = self
            .store
            .cipher(true)?
            .seal(&OsRandom, &self.store.context(), &bytes)
            .map_err(|_| StoreError::Unavailable)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.store.dir).map_err(unavailable)?;
        tmp.write_all(sealed.as_bytes()).map_err(unavailable)?;
        tmp.as_file().sync_all().map_err(unavailable)?;
        tmp.persist(self.store.record())
            .map_err(|_| StoreError::Unavailable)?;
        Ok(())
    }
    fn clear(&self) -> Result<(), StoreError> {
        let removed = match fs::remove_file(self.store.record()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(unavailable(e)),
        };
        match self.store.provider.forget(&self.store.key) {
            Ok(()) | Err(Failure::Absent) => removed,
            _ => Err(StoreError::Unavailable),
        }
    }
}
