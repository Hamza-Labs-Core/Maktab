use maktab_crypto::{audit::CheckpointKey, secret::base64url_encode};
use maktab_protocol::sign::integration::Command;
use maktab_server::{
    http::{Method, RequestHead},
    sign::{
        envelopes::Error,
        integrations::{NativeCallback, SignedBroker},
    },
};
#[test]
fn raw_authentication_precedes_decode_and_rejects_duplicates() {
    let key = CheckpointKey::from_seed(&[13; 32]);
    let broker = SignedBroker {
        public_key: key.public_key(),
    };
    let raw = b"{ }";
    let sig = base64url_encode(&key.sign(raw));
    let h = RequestHead::new(Method::Post, "/v1/sign/callbacks/test")
        .with_header("x-broker-signature", &sig);
    assert!(matches!(broker.verify(&h, raw, 1), Err(Error::Invalid)));
    assert!(matches!(
        broker.verify(&h, b"{}", 1),
        Err(Error::Verification)
    ));
    assert!(matches!(
        broker.verify(&h.with_header("X-Broker-Signature", sig), raw, 1),
        Err(Error::Verification)
    ));
}
#[test]
fn commands_have_no_free_text_or_browser_settlement() {
    for json in [
        r#"{"purpose":"checkout","field":"00000000-0000-0000-0000-000000000001","terms_version":1,"captured":true}"#,
        r#"{"purpose":"remind","slot":"00000000-0000-0000-0000-000000000001","channel":"whatsapp","locale":"ar","body":"CANARY"}"#,
        r#"{"purpose":"idv","slot":"00000000-0000-0000-0000-000000000001","document":"iqama","national_id":"CANARY"}"#,
    ] {
        assert!(serde_json::from_str::<Command>(json).is_err());
    }
}
