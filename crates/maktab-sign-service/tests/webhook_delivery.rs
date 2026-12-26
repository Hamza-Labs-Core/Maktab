use maktab_crypto::secret::SecretBytes;
use maktab_sign_service::webhooks::*;
#[test]
fn exact_bytes() {
    let key = Key {
        id: 1,
        secret: SecretBytes::new(vec![b'k'; 32]),
    };
    let tag = key.sign(1700000000, b"{}").unwrap();
    assert_eq!(
        tag.iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(""),
        "0b3b35525c10b3757ffa78df69037021fc3168d8390a51a4fcb4a8d56a25b557"
    );
    for (id, now, body, ok) in [
        (1, 1700000300, "{}", true),
        (2, 1700000000, "{}", false),
        (1, 1700000301, "{}", false),
        (1, 1700000000, "{ }", false),
    ] {
        assert_eq!(key.verify(id, now, 1700000000, body.as_bytes(), &tag), ok);
    }
}
#[test]
fn fail_closed() {
    for address in [
        "127.0.0.1",
        "169.254.169.254",
        "::ffff:127.0.0.1",
        "10.1.2.3",
        "100.64.0.1",
    ] {
        assert!(!public(address.parse().unwrap()));
    }
    assert_eq!(outcome(302, 1, 0, 0), Outcome::Dead);
    assert_eq!(outcome(429, 1, 60, 0), Outcome::Retry(60));
}

#[test]
fn rotation() {
    let old = Key {
        id: 1,
        secret: SecretBytes::new(vec![1; 32]),
    };
    let bytes=br#"{"version":1,"event_id":"00000000-0000-4000-8000-000000000001","type":"Sent","envelope":"00000000-0000-4000-8000-000000000002","sequence":1,"region":"eu","at":100}"#;
    let tag = old.sign(100, bytes).unwrap();
    let ring = Ring {
        current: Key {
            id: 2,
            secret: SecretBytes::new(vec![2; 32]),
        },
        previous: Some((old, 100)),
    };
    assert!(ring.receive(1, 400, 100, bytes, &tag).is_ok());
    assert!(ring.receive(1, 401, 100, bytes, &tag).is_err());
    assert!(ring.receive(2, 101, 100, bytes, &tag).is_err());
}
