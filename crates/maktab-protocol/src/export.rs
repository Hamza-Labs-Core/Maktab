//! Only an explicit sharing action can construct a regional request.
pub mod print;
use crate::drive::{ItemId, VersionId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    Drive,
    Wathaeq,
    Sign,
}
impl Destination {
    pub const fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Drive => ("Save to Drive", "حفظ في Drive"),
            Self::Wathaeq => ("Open in Wathaeq", "فتح في وثائق"),
            Self::Sign => ("Prepare signature draft", "إعداد مسودة للتوقيع"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharePdf {
    pub destination: Destination,
    pub folder: ItemId,
    pub reviewed_version: VersionId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportError {
    Conflict,
    Hidden,
    Forbidden,
    Unsupported,
    Limit,
    Cancelled,
    Validation,
    Retry,
}
impl ExportError {
    pub const fn messages(self) -> (&'static str, &'static str) {
        match self {
            Self::Conflict => (
                "Check the reviewed version and destination.",
                "تحقق من الإصدار الذي راجعته والوجهة.",
            ),
            Self::Hidden => ("File unavailable.", "الملف غير متاح."),
            Self::Forbidden => ("Export is not allowed.", "التصدير غير مسموح."),
            Self::Unsupported => ("Unsupported content or font.", "المحتوى أو الخط غير مدعوم."),
            Self::Limit => ("PDF export limit exceeded.", "تم تجاوز حد تصدير PDF."),
            Self::Cancelled => ("Export cancelled.", "أُلغي التصدير."),
            Self::Validation => ("PDF verification failed.", "تعذر التحقق من ملف PDF."),
            Self::Retry => ("Try again.", "حاول مرة أخرى."),
        }
    }
}
