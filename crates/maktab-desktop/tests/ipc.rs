#![cfg(any(feature = "cloud", feature = "hub-ipc"))]
use maktab_desktop::ipc::*;
use maktab_protocol::{AppType, HomeRegion, WorkspaceId};
use uuid::Uuid;
const ID: &str = "12345678-1234-1234-1234-123456789abc";
fn frame(json: &str) -> Vec<u8> {
    let mut bytes = (json.len() as u32).to_be_bytes().to_vec();
    bytes.extend(json.as_bytes());
    bytes
}
#[test]
fn strict_links() {
    let url = format!("maktab://open/eu/{ID}/{ID}");
    let link = RegionalRef::parse(&url).unwrap();
    assert!(link
        .authorize(
            HomeRegion::Us,
            WorkspaceId(Uuid::parse_str(ID).unwrap()),
            AppType::Nosos,
            |_| panic!()
        )
        .is_err());
    for bad in [
        format!("{url}?code=x"),
        format!("{url}#"),
        format!("{url}/"),
        url.replace("open", "user@open"),
        url.replace("/eu/", "/ae/"),
        url.replace("/eu/", "/eu%2f/"),
        "maktab://auth/callback".into(),
    ] {
        assert!(RegionalRef::parse(&bad).is_err());
    }
}
#[test]
fn bounded_deduplication() {
    let mut router = Router::new(AppType::Nosos);
    let json = format!(
        r#"{{"v":1,"request_id":"{ID}","expires":110,"target_app":"nosos","kind":"Wake"}}"#
    );
    for bad in [
        frame(&json.replace("Wake", "OAuthReturn")),
        frame(&json.replace("110", "100")),
        frame(&json.replace("nosos", "rosoom")),
        frame(&json.replace("1,", "1,\"code\":0,")),
        vec![0; 65541],
        vec![0; 3],
    ] {
        assert!(router.accept(&bad, 100).is_err());
    }
    assert!(router.accept(&frame(&json), 100).is_ok());
    assert!(router.accept(&frame(&json), 100).is_err());
}

#[test]
fn only_matching_live_status_can_supply_a_count() {
    let id = Uuid::parse_str(ID).unwrap();
    let scope = Uuid::from_u128(11);
    let request = || PendingStatus::new(id, scope, 100).unwrap();
    let valid = reply(id, Outcome::Accepted, Some(0)).unwrap();
    assert_eq!(request().complete(scope, 99, &valid).unwrap(), 0);
    assert!(request().complete(id, 99, &valid).is_err());
    assert!(request().complete(scope, 100, &valid).is_err());
    for bytes in [
        reply(scope, Outcome::Accepted, Some(1)).unwrap(),
        reply(id, Outcome::Accepted, None).unwrap(),
        reply(id, Outcome::Busy, Some(0)).unwrap(),
        valid[1..].to_vec(),
    ] {
        assert!(request().complete(scope, 99, &bytes).is_err());
    }
}

#[cfg(feature = "cloud")]
#[test]
fn protocol_entry_accepts_exactly_one_reference() {
    use maktab_desktop::activation::protocol;
    let url = std::ffi::OsString::from(format!("maktab://open/me-ksa/{ID}/{ID}"));
    assert!(protocol(&["--open-ref".into(), url.clone()]).is_ok());
    assert!(protocol(&["--open-ref".into(), url, "other.svg".into()]).is_err());
    assert!(protocol(&[
        "--open-ref".into(),
        "dev.hamzalabs.maktab:/auth/callback".into()
    ])
    .is_err());
}
