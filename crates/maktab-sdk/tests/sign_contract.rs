use maktab_sdk::sign::{automation::Callback, embedded::*};
#[test]
fn contract() {
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("../../../docs/api/sign.openapi.yaml")).unwrap();
    for p in [CREATE, PREVIEW] {
        assert!(doc["paths"][p]["post"].is_object());
    }
    let fixture = &doc["components"]["schemas"]["Callback"]["example"];
    let event: Callback = serde_json::from_value(fixture.clone()).unwrap();
    assert_eq!(serde_json::to_value(event).unwrap(), *fixture);
}
