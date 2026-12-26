use maktab_sign_import::{preview, Format};
#[test]
fn literals() {
    let rows = preview(
        "البريد الإلكتروني,الهاتف,اللغة,المعرف\na@example.org,+966501234567,ar,00012".as_bytes(),
        Format::Csv,
    )
    .unwrap();
    assert_eq!(rows[0].identifier, "00012");
    assert_eq!(rows[0].phone, "+966501234567");
    assert!(!rows[0].masked().target.contains("example"));
}
#[test]
fn deny() {
    for s in [
        "email,locale\n =X(),ar",
        "email,locale\n\u{1} @x,ar",
        "email,البريد الإلكتروني,locale\na,b,en",
        "a\tb",
        "email,locale\n+966123456789,en",
        "email,locale\n-a,en",
    ] {
        assert!(preview(s.as_bytes(), Format::Csv).is_err());
        assert!(preview(s.as_bytes(), Format::Xlsx).is_err());
    }
}
