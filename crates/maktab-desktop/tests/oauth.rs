#![cfg(feature = "cloud")]
use maktab_desktop::oauth::*;
use maktab_protocol::{
    auth::{AuthEnvironment, UnixTime},
    native::{DeviceAuthorization, Locale, NativeStartResponse, PollState},
    HomeRegion, WorkspaceId,
};
use maktab_sdk::auth::device_code::{PollObservation, PollStep};
use std::{
    cell::RefCell,
    io::Write,
    net::TcpStream,
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;
fn account() -> Account {
    Account::consumer(
        AuthEnvironment::Qa,
        WorkspaceId(Uuid::from_u128(1)),
        HomeRegion::Eu,
    )
    .unwrap()
}
#[derive(Default)]
struct Api(RefCell<(String, String, String)>);
impl RegionalAuth for Api {
    type Pending = ();
    fn start(&self, r: Start<'_>) -> Result<NativeStartResponse, Error> {
        assert_ne!(r.state.expose(), r.nonce.expose());
        *self.0.borrow_mut() = (
            r.redirect.into(),
            r.state.expose().into(),
            r.challenge.into(),
        );
        Ok(NativeStartResponse {
            tx: Uuid::from_u128(1),
            authorization_url: format!("{}/authorize", r.account.issuer()),
            expires_at: UnixTime(u64::MAX),
            iss_required: true,
        })
    }
    fn exchange(&self, r: Exchange<'_>) -> Result<(), Error> {
        let data = self.0.borrow();
        assert_eq!(r.redirect, data.0);
        assert_eq!(
            maktab_crypto::pkce_s256_challenge(r.verifier.expose()),
            data.2
        );
        assert_eq!(r.code.expose(), "canary");
        assert!(!format!("{:?}", r.code).contains("canary"));
        Ok(())
    }
}
#[test]
fn bound_before_browser_and_cancel_before_exchange() {
    let api = Api::default();
    for cancel in [false, true] {
        let token = AtomicBool::new(false);
        let result = sign_in(
            &account(),
            &api,
            |_| {
                let data = api.0.borrow();
                let host = data
                    .0
                    .strip_prefix("http://")
                    .unwrap()
                    .split('/')
                    .next()
                    .unwrap();
                let mut socket = TcpStream::connect(host).unwrap();
                write!(socket,"GET /oauth/callback?code=canary&state={}&iss={} HTTP/1.1\r\nHost: {host}\r\n\r\n",data.1,account().issuer()).unwrap();
                token.store(cancel, Ordering::Release);
                Ok(())
            },
            &token,
            Locale::En,
        );
        assert_eq!(
            result,
            if cancel {
                Err(Error::Cancelled)
            } else {
                Ok(())
            }
        );
    }
}
#[test]
fn device_pacing_and_policy() {
    assert!(Account::consumer(
        AuthEnvironment::Production,
        WorkspaceId(Uuid::from_u128(1)),
        HomeRegion::MeKsa
    )
    .is_err());
    let mut flow = DeviceFlow::new(
        &account(),
        DeviceAuthorization {
            tx: Uuid::from_u128(2),
            user_code: "AB-CD".into(),
            verification_uri: format!("{}/activate", account().issuer()),
            expires_in: 30,
            interval: 5,
        },
        0,
    )
    .unwrap();
    assert_eq!(flow.poll(4, |_| panic!()), PollStep::WaitSecs(1));
    assert_eq!(
        flow.poll(5, |_| PollObservation::State(PollState::SlowDown)),
        PollStep::WaitSecs(10)
    );
    assert_eq!(flow.poll(14, |_| panic!()), PollStep::WaitSecs(1));
    assert_eq!(
        flow.poll(15, |_| PollObservation::State(PollState::Denied)),
        PollStep::Stop(PollState::Denied)
    );
    assert_eq!(
        flow.poll(18, |_| panic!()),
        PollStep::Stop(PollState::Denied)
    );
}
