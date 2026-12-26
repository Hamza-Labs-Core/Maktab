//! Plain text presentation for synchronized panes and inline review.
use crate::locale::{isolate_bidi_text, Locale};
use maktab_protocol::history::{Hunk, Kind, Mode};
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;
pub struct Redline {
    pub id: Uuid,
    pub mode: Mode,
    pub description: String,
    pub baseline: String,
    pub target: String,
    pub prefix: String,
    pub removed: String,
    pub inserted: String,
    pub suffix: String,
}
/// Trim only whole shared grapheme clusters. Inline consumers render removed and
/// inserted as del/ins text nodes. Pane consumers retain the complete strings.
pub fn redline(h: &Hunk, mode: Mode, locale: Locale) -> Redline {
    let (en, ar) = match h.kind {
        Kind::Insert => ("Insertion", "إضافة"),
        Kind::Delete => ("Deletion", "حذف"),
        Kind::Move => ("Move", "نقل"),
        Kind::Replace => ("Replacement", "استبدال"),
        Kind::Format => ("Formatting", "تنسيق"),
        Kind::Formula => ("Formula", "صيغة"),
        Kind::Value => ("Value", "قيمة"),
        Kind::Structure => ("Structure", "بنية"),
        Kind::Unavailable => ("Unavailable", "غير متاح"),
    };
    let a = h.before.as_deref().unwrap_or_default();
    let b = h.after.as_deref().unwrap_or_default();
    let start: usize = a
        .graphemes(true)
        .zip(b.graphemes(true))
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len())
        .sum();
    let end: usize = a[start..]
        .graphemes(true)
        .rev()
        .zip(b[start..].graphemes(true).rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len())
        .sum();
    let baseline = isolate_bidi_text(a);
    let target = isolate_bidi_text(b);
    let description = match locale {
        Locale::Ar => format!("{ar}، الأساس {baseline}، الهدف {target}"),
        Locale::En => format!("{en}, baseline {baseline}, target {target}"),
    };
    Redline {
        id: h.id,
        mode,
        description,
        baseline,
        target,
        prefix: a[..start].into(),
        removed: a[start..a.len() - end].into(),
        inserted: b[start..b.len() - end].into(),
        suffix: a[a.len() - end..].into(),
    }
}
#[test]
fn arabic_marks_stay_with_their_base() {
    let h = Hunk {
        id: Uuid::nil(),
        kind: Kind::Replace,
        left: None,
        right: None,
        before: Some("X بَ 1".into()),
        after: Some("X بِ 1".into()),
        author: None,
    };
    let inline = redline(&h, Mode::Inline, Locale::Ar);
    let panes = redline(&h, Mode::SideBySide, Locale::En);
    assert_eq!(inline.id, panes.id);
    assert_eq!(inline.removed, "بَ");
    assert_eq!(inline.inserted, "بِ");
    assert!(inline.description.contains("الأساس"));
    assert!(panes.description.contains("baseline"));
}
