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

#[test]
fn lost_formulas_are_for_editors_and_mentions_for_accounts() {
    let doc = "/v1/live/af81117a-bc7c-411e-b777-12f9af801171";
    let at = |method, leaf: &str| route(method, &format!("{doc}/{leaf}"));
    let conflicts = at(Method::Get, "conflicts").unwrap();
    assert_eq!(at(Method::Post, "conflicts"), None);
    for (role, allowed) in [
        (DocumentRole::Owner, true),
        (DocumentRole::Editor, true),
        (DocumentRole::Commenter, false),
        (DocumentRole::Viewer, false),
    ] {
        assert_eq!(Access::Account(role).permits(conflicts), allowed);
        for method in [Method::Get, Method::Post] {
            assert!(Access::Account(role).permits(at(method, "mentions").unwrap()));
        }
    }
    // A link names no account that could be told anything.
    assert!(!Access::Link.permits(conflicts));
    assert!(!Access::Link.permits(at(Method::Get, "mentions").unwrap()));
}

#[test]
fn who_reads_versions_restores_them_and_sees_access() {
    use DocumentRole::{Commenter, Editor, Owner, Viewer};
    let doc = "/v1/live/af81117a-bc7c-411e-b777-12f9af801171";
    let at = |method, leaf: &str| route(method, &format!("{doc}/{leaf}"));
    let rules: [(Method, &str, &[DocumentRole]); 7] = [
        // Whether viewers may is a setting of the document, which the room asks for.
        (
            Method::Get,
            "versions",
            &[Owner, Editor, Commenter, Viewer][..],
        ),
        (Method::Post, "versions", &[Owner, Editor]),
        (Method::Post, "restore", &[Owner, Editor]),
        (Method::Post, "settle", &[Owner, Editor]),
        (Method::Get, "people", &[Owner, Editor, Commenter]),
        (Method::Get, "access", &[Owner]),
        (Method::Post, "access", &[Owner]),
    ];
    for (method, leaf, roles) in rules {
        let endpoint = at(method, leaf).unwrap();
        for role in [Owner, Editor, Commenter, Viewer] {
            let allowed = Access::Account(role).permits(endpoint);
            assert_eq!(allowed, roles.contains(&role), "{leaf} {role:?}");
        }
        assert!(!Access::Link.permits(endpoint), "{leaf}");
    }
    for (method, leaf) in [
        (Method::Get, "restore"),
        (Method::Get, "settle"),
        (Method::Post, "people"),
        (Method::Get, "versions/1"),
    ] {
        assert_eq!(at(method, leaf), None, "{leaf}");
    }
}
