#![deny(unsafe_code)]
use maktab_desktop::ipc::{reply, Action, Outcome, Router};
use maktab_desktop_hub::{launcher::*, monitor::*, Hub};
use maktab_protocol::{AppType, HomeRegion};
use uuid::Uuid;
fn scope() -> Scope {
    Scope {
        handle: Uuid::from_u128(1),
        workspace: Uuid::from_u128(2),
        region: HomeRegion::MeKsa,
        expires: 150,
        sequence: 8,
        account: "حساب".into(),
        shared: vec![Recent {
            doc: Uuid::from_u128(3),
            title: "ملف".into(),
            app: AppType::Rosoom,
        }],
        local: vec![],
    }
}
#[test]
fn frame_allocation_is_bounded() {
    assert!(read_frame(&65537u32.to_be_bytes()[..]).is_err());
    assert!(read_frame(&[0, 0, 0, 1][..]).is_err());
    let mut limit = 65536u32.to_be_bytes().to_vec();
    limit.resize(65540, 0);
    assert_eq!(read_frame(limit.as_slice()).unwrap(), limit);
}
#[test]
fn isolated_open_and_expiry() {
    let s = scope();
    assert!(s.request(AppType::Nosos, Intent::Open(1), 100).is_err());
    assert!(s.request(AppType::Nosos, Intent::Open(0), 150).is_err());
    let req = s.request(AppType::Nosos, Intent::Open(0), 100).unwrap();
    assert_eq!(req.target, AppType::Rosoom);
    assert!(!String::from_utf8_lossy(&req.frame).contains("ملف"));
    let mut router = Router::scoped(req.target, s.handle).unwrap();
    assert!(Router::scoped(req.target, s.workspace)
        .unwrap()
        .accept(&req.frame, 100)
        .is_err());
    let (_, Action::OpenRef(link)) = router.accept(&req.frame, 100).unwrap() else {
        panic!()
    };
    assert!(router.accept(&req.frame, 100).is_err());
    assert!(link
        .authorize(
            s.region,
            maktab_protocol::WorkspaceId(s.workspace),
            req.target,
            |_| None
        )
        .is_err());
}
#[test]
fn status_retry_and_invalid_metadata() {
    let mut s = scope();
    let mut router = Router::scoped(AppType::Nosos, s.handle).unwrap();
    let req = s.request(AppType::Nosos, Intent::Retry, 100).unwrap();
    let (id, action) = router.accept(&req.frame, 100).unwrap();
    assert!(matches!(action, Action::ScopedWake(8)));
    assert_eq!(
        req.pending
            .complete(
                s.handle,
                101,
                &reply(id, Outcome::Accepted, Some(7)).unwrap()
            )
            .unwrap(),
        7
    );
    s.shared[0].title = "\u{202e}bad".into();
    assert!(!s.valid(101));
    s.shared.clear();
    s.region = HomeRegion::Ae;
    assert!(!s.valid(101));
}
#[test]
fn headless_startup() {
    use slint::ComponentHandle;
    i_slint_backend_testing::init_no_event_loop();
    let hub = Hub::new().unwrap();
    assert!(!hub.get_connected());
    assert_eq!(hub.get_pending(), -1);
    hub.show().unwrap();
    hub.invoke_focus_language();
    hub.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: " ".into() });
    hub.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: " ".into() });
    assert!(hub.get_arabic());
    hub.set_connected(true);
    hub.set_pending(4);
    slint::platform::update_timers_and_animations();
    for label in ["فتح نصوص", "التغييرات المعلّقة 4", "إعادة المحاولة"]
    {
        assert!(
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&hub, label)
                .next()
                .is_some()
        );
    }
    hub.hide().unwrap();
}
#[test]
fn lease_recovery() {
    use maktab_sdk::mirror::{Grant, Mirror, Scope as StoreScope};
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        Mirror::open(
            &dir.path().join("store"),
            &StoreScope {
                environment: "qa".into(),
                domain: "shared".into(),
                issuer: "issuer".into(),
                account: Uuid::from_u128(5),
                tenant: Uuid::from_u128(6),
                workspace: scope().workspace,
                region: scope().region,
            },
            zeroize::Zeroizing::new([1; 32]),
            Grant::SharedUntil(60000),
            0,
        )
        .unwrap()
    };
    let mut hub = open();
    let mut host = open();
    let mut lease = Lease::acquire(&mut hub, 0).unwrap();
    lease.tick(&mut hub, 5000).unwrap();
    assert!(host.acquire(15001).is_err());
    let next = host.acquire(20001).unwrap();
    assert!(lease.release(&mut hub, 20002).is_err());
    host.renew(next, 20003).unwrap();
}

#[test]
fn one_pipe_carries_exactly_one_nonempty_utf8_frame() {
    for bytes in [
        vec![0, 0, 0, 0],
        vec![0, 0, 0, 1, 255],
        vec![0, 0, 0, 2, 123, 125, 10],
    ] {
        assert!(read_frame(bytes.as_slice()).is_err());
    }
}
