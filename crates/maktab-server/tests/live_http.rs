use maktab_protocol::DocumentRole;
use maktab_server::http::{
    live::{route, Access, Endpoint},
    Method,
};

#[test]
fn share_tokens_are_view_only_and_never_enter_the_history_protocol() {
    let private = Access::Account(DocumentRole::Editor);
    assert!(private.permits(Endpoint::Room));
    for access in [
        Access::Link,
        Access::Account(DocumentRole::Viewer),
        Access::Account(DocumentRole::Commenter),
    ] {
        assert!(!access.permits(Endpoint::Room));
        assert!(!access.permits(Endpoint::Manage));
        assert!(access.permits(Endpoint::Projection));
    }
    assert!(Access::Account(DocumentRole::Commenter).permits(Endpoint::Comments));
    assert!(!Access::Link.permits(Endpoint::Comments));
    assert_eq!(
        route(Method::Get, "/s/0123456789abcdef0123456789abcdef"),
        Some(Endpoint::Share)
    );
    assert_eq!(route(Method::Post, "/s/a/b"), None);
    assert_eq!(route(Method::Get, "/v1/live/../../room"), None);
}
