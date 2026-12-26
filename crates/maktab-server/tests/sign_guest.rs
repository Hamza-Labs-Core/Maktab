use maktab_server::sign::guest::landing;
use uuid::Uuid;
#[test]
fn scanner_does_not_redeem_or_leak_a_link() {
    for head in [true, false] {
        let (headers, body) = landing(head, Uuid::from_u128(1), Uuid::from_u128(2));
        assert_eq!(headers.get("Cache-Control"), Some("private, no-store"));
        assert_eq!(headers.get("Referrer-Policy"), Some("no-referrer"));
        assert!(headers
            .get("Content-Security-Policy")
            .unwrap()
            .contains("frame-ancestors 'none'"));
        assert_eq!(body.is_empty(), head);
        if !head {
            assert!(
                body.find("history.replaceState").unwrap() < body.find("form.onsubmit").unwrap()
            );
            assert!(body.find("form.onsubmit").unwrap() < body.find("fetch(").unwrap());
            assert!(!body.contains("localStorage"));
            assert!(!body.contains("https://"));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn regional_guest_can_authorize_once_and_retrieve_only_published_files() {
    use maktab_crypto::{
        secret::{KeyPurpose, RegionalKey, SecretBytes},
        OsRandom,
    };
    use maktab_protocol::{
        auth::AuthEnvironment,
        sign::fields::{Answers, Field, Kind as FieldKind, Rect, Value},
    };
    use maktab_server::{
        http::{origin::RegionalSite, Method, RequestHead},
        sign::{
            envelopes::{fields::Renderer, guest::*, *},
            guest::Request,
        },
    };
    struct Backend;
    impl Verifier for Backend {
        fn verify(&self, _: Scope, _: Proof, _: Hash) -> bool {
            true
        }
    }
    impl Renderer for Backend {
        fn settled(&self, _: Scope, _: &Field) -> Option<Hash> {
            None
        }
        fn render(
            &self,
            _: Scope,
            _: Consent,
            _: &[Field],
            values: &Answers,
        ) -> Result<Hash, Error> {
            assert_eq!(values.len(), 1);
            Ok([8; 32])
        }
    }
    let id = Uuid::from_u128;
    let site = RegionalSite::new(AuthEnvironment::Production, HomeRegion::MeKsa).unwrap();
    let scope = Scope {
        tenant: id(1),
        workspace: id(2),
        envelope: id(3),
        region: site.region(),
    };
    let mut e = Envelope::new(
        Draft {
            scope,
            sender: id(4),
            original: [1; 32],
            terms: [2; 32],
            terms_version: 4,
            expires: 5000,
            slots: vec![Slot {
                id: id(5),
                identity: id(6),
                role: Role::Sign,
                group: 1,
                predecessor: None,
                assurance: 2,
            }],
        },
        Policy::default(),
    )
    .unwrap();
    let sender = Context {
        scope,
        actor: id(4),
        session: id(7),
        assurance: 2,
        sender: true,
        worker: false,
        expected: 1,
        key: id(8),
    };
    let csrf = SecretBytes::new(vec![b'a'; 32]);
    let head = |m, path: &str, n| {
        RequestHead::new(m, path)
            .with_header("host", site.host())
            .with_header("origin", site.origin())
            .with_header("Idempotency-Key", id(n).to_string())
    };
    let put = head(
        Method::Put,
        &format!("/v1/sign/envelopes/{}/fields", scope.envelope),
        9,
    )
    .with_header("If-Match", r#""0""#)
    .with_header("x-csrf-token", "a".repeat(32));
    let req = Request {
        site,
        head: &put,
        actor: sender,
        csrf: &csrf,
        now: 10,
    };
    let plan = vec![Field {
        id: id(10),
        page_slot: id(11),
        role: id(5),
        kind: FieldKind::Signature,
        rect_ppm: Rect([0, 0, 50000, 50000]),
        required: true,
        visible_if: None,
        required_if: None,
    }];
    assert_eq!(req.put_fields(&mut e, &[id(11)], plan, true), Ok(1));
    e.apply(sender, Action::SendPlan(1), || 10, &OsRandom, &Backend)
        .unwrap();
    let key = RegionalKey::derive(
        site.region(),
        KeyPurpose::ShareInviteToken,
        &SecretBytes::new(vec![1; 32]),
    )
    .unwrap();
    let host = GuestHost {
        origin: site.origin(),
        key: &key,
        random: &OsRandom,
        verifier: &Backend,
    };
    let grant = Grant::issue(&e, id(5), &key, 11).unwrap();
    let token = e.invitation(id(5)).unwrap().to_base64url();
    let body=serde_json::to_vec(&serde_json::json!({"locator":"opaque","csrf":"a".repeat(32),"locale":"ar","grant":token.expose()})).unwrap();
    let redeem = head(Method::Post, "/v1/sign/sessions/redeem", 12);
    let request = Request {
        site,
        head: &redeem,
        actor: Context {
            actor: id(6),
            sender: false,
            expected: e.version(),
            ..sender
        },
        csrf: &csrf,
        now: 11,
    };
    let (_, session) = request.redeem(&mut e, &host, &grant, &body).unwrap();
    assert!(request.redeem(&mut e, &host, &grant, &body).is_err());
    let context = session.context(&e, 12, id(13), e.version()).unwrap();
    let consent = e
        .freeze(
            context,
            id(5),
            Locale::Ar,
            &Answers::from([(id(10), Value::Text("مُ١2".into()))]),
            12,
            &Backend,
        )
        .unwrap();
    let post = || Post {
        origin: site.origin(),
        csrf: csrf.expose(),
        expected_csrf: &csrf,
    };
    let submit = |mfa| Submission {
        key: id(14),
        expected: context.expected,
        decision: Decision::Consent(consent),
        confirmed: true,
        online: true,
        independent_mfa: mfa,
    };
    assert_eq!(
        session.submit(&host, &mut e, post(), submit(false), 13),
        Err(Error::Forbidden)
    );
    let receipt = session
        .submit(&host, &mut e, post(), submit(true), 13)
        .unwrap();
    let lease = receipt.lease.unwrap();
    assert_eq!(
        session.submit(&host, &mut e, post(), submit(true), 13),
        Ok(receipt)
    );
    assert!(session.downloads(&e, 14).is_none());
    e.apply(
        Context {
            key: id(15),
            expected: e.version(),
            ..context
        },
        Action::Commit(lease, [3; 32]),
        || 14,
        &OsRandom,
        &Backend,
    )
    .unwrap();
    for (n, action) in [(16, Action::Seal([4; 32])), (17, Action::Publish([5; 32]))] {
        e.apply(
            Context {
                key: id(n),
                expected: e.version(),
                worker: true,
                ..sender
            },
            action,
            || 15,
            &OsRandom,
            &Backend,
        )
        .unwrap();
    }
    assert_eq!(session.downloads(&e, 16), Some(([4; 32], [5; 32])));
    assert!(session.downloads(&e, 1000).is_none());
    assert!(session.context(&e, 16, id(20), e.version()).is_err());
}
