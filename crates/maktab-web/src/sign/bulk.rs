use maktab_protocol::sign::{
    automation::{Dispatch, Preview, RowError},
    commands::Locale,
};
use std::fmt::Write;
pub fn render(p: &Preview, locale: Locale) -> String {
    let ar = locale == Locale::Ar;
    let (lang, dir, title, send, errors) = if ar {
        (
            "ar",
            "rtl",
            "معاينة المستلمين",
            "إرسال المحدد",
            [
                "مكرر",
                "بيانات اتصال غير صالحة",
                "لغة غير صالحة",
                "قيمة مطلوبة",
                "جاهز",
            ],
        )
    } else {
        (
            "en",
            "ltr",
            "Recipient preview",
            "Send selected",
            [
                "Duplicate",
                "Invalid contact",
                "Invalid language",
                "Required value",
                "Ready",
            ],
        )
    };
    let mut html = format!(
        r#"<fieldset lang="{lang}" dir="{dir}"><legend>{title} ({}/{})</legend>"#,
        p.valid,
        p.rows.len()
    );
    for row in &p.rows {
        let index = match row.error {
            Some(RowError::Duplicate) => 0,
            Some(RowError::Contact) => 1,
            Some(RowError::Locale) => 2,
            Some(RowError::Required) => 3,
            None => 4,
        };
        let disabled = if row.error.is_some() { "disabled" } else { "" };
        let _ = write!(
            html,
            r#"<label><input type="checkbox" name="rows" value="{}" {disabled}>{} <bdi>***@***</bdi> {}</label>"#,
            row.row, row.row, errors[index]
        );
    }
    let _ = write!(html, "<button type=\"submit\">{send}</button></fieldset>");
    html
}
pub fn confirm(p: &Preview, rows: Vec<u32>) -> Option<Dispatch> {
    (!rows.is_empty()
        && rows
            .iter()
            .all(|id| p.rows.iter().any(|r| r.row == *id && r.error.is_none())))
    .then_some(Dispatch {
        rows,
        preview_sha: p.preview_sha,
    })
}
