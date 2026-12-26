#![cfg(feature = "cloud")]
use maktab_crypto::{SecretBytes, SecretString};
use maktab_desktop::credentials::*;
use maktab_protocol::{auth::AuthEnvironment, DeviceId, HomeRegion};
use maktab_sdk::auth::refresh::{CredentialStore, StoredGrant};
use std::{collections::HashMap, sync::Mutex};
use uuid::Uuid;

#[derive(Default)]
struct Fake(Mutex<HashMap<String, SecretBytes>>);
impl SecretStore for Fake {
    fn unlock(&self, k: &StoreKey) -> Result<SecretBytes, Failure> {
        self.0
            .lock()
            .unwrap()
            .get(k.label())
            .cloned()
            .ok_or(Failure::Absent)
    }
    fn replace(&self, k: &StoreKey, v: &SecretBytes) -> Result<(), Failure> {
        self.0.lock().unwrap().insert(k.label().into(), v.clone());
        Ok(())
    }
    fn forget(&self, k: &StoreKey) -> Result<(), Failure> {
        self.0.lock().unwrap().remove(k.label());
        Ok(())
    }
}
fn scope() -> Scope<'static> {
    Scope {
        environment: AuthEnvironment::Qa,
        user: "local",
        account: "canary",
        issuer: "https://auth.qa.hamzalabs.dev",
        region: HomeRegion::Eu,
        sandbox: "host",
    }
}
#[test]
fn scope_isolation_and_encoded_limits() {
    for n in [2559, 2560, 2561] {
        assert_eq!(check_blob(&vec![0; n]).is_ok(), n <= 2560);
    }
    let mut s = scope();
    let key = s.key(Purpose::Session).unwrap();
    assert_ne!(key.label(), s.key(Purpose::Dpop).unwrap().label());
    assert!(!key.label().contains("canary"));
    s.sandbox = "another";
    assert_ne!(key.label(), s.key(Purpose::Session).unwrap().label());
    s = scope();
    s.account = "other";
    assert_ne!(key.label(), s.key(Purpose::Session).unwrap().label());
}
#[test]
fn portal_is_bound_to_the_application_secret() {
    let dir = tempfile::tempdir().unwrap();
    let make =
        |byte| PortalStore::new(SecretBytes::new(vec![byte; 32]), dir.path().into()).unwrap();
    let key = scope().key(Purpose::Mirror).unwrap();
    make(1)
        .replace(&key, &SecretBytes::from_slice(b"canary"))
        .unwrap();
    assert_eq!(make(2).unlock(&key).unwrap_err(), Failure::Denied);
    assert_eq!(make(1).unlock(&key).unwrap().expose(), b"canary");
    make(1).forget(&key).unwrap();
    assert_eq!(make(1).unlock(&key).unwrap_err(), Failure::Absent);
}
#[test]
fn atomic_rotation_and_corruption() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let store = Grants::new(Fake::default(), &scope(), dir.path().into()).unwrap();
    for generation in 1..=2 {
        let token = format!("secret-canary-{generation}").repeat(1024);
        let guard = store.lock().unwrap();
        assert_eq!(
            guard
                .load()
                .unwrap()
                .map(|g| g.generation)
                .unwrap_or_default(),
            generation - 1
        );
        guard
            .save(StoredGrant {
                refresh_token: SecretString::new(token.clone()),
                device_id: DeviceId(Uuid::from_u128(1)),
                generation,
            })
            .unwrap();
        drop(guard);
        let saved = store.lock().unwrap().load().unwrap().unwrap();
        assert_eq!(saved.generation, generation);
        assert_eq!(saved.device_id, DeviceId(Uuid::from_u128(1)));
        assert_eq!(saved.refresh_token.expose(), token);
    }
    for file in std::fs::read_dir(dir.path()).unwrap() {
        let path = file.unwrap().path();
        let data = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&data).contains("secret-canary"));
        if path.extension().unwrap() == "sealed" {
            std::fs::write(path, b"tampered").unwrap();
        }
    }
    let guard = store.lock().unwrap();
    assert!(guard.load().is_err());
    guard.clear().unwrap();
    assert!(guard.load().unwrap().is_none());
}
