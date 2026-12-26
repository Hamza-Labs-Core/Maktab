#![cfg(feature = "cloud")]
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
