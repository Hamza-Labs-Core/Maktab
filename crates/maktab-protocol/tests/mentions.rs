//! Whom a comment names. The browser and the Worker read the same cases.
use maktab_protocol::comments::handles;

#[test]
fn handles_follow_the_shared_cases() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/collab/mentions.json")).unwrap();
    let cases = cases.as_array().unwrap();
    assert!(cases.len() > 10);
    for case in cases {
        let expected: Vec<&str> = case["handles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let text = case["text"].as_str().unwrap();
        assert_eq!(handles(text), expected, "{text}");
    }
}
