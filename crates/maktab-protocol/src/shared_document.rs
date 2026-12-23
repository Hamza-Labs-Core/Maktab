//! Owner-only download and conditional Stop sharing.
use crate::drive::{ItemId, VersionId};
use alloc::{format, string::String, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharingError {
    Disabled,
    Documents(u64),
    FileBytes(u64),
    Changed,
    Unpublished,
    Denied,
    Unavailable,
    Save,
    Corrupt,
}

impl SharingError {
    pub fn messages(self) -> (String, String) {
        let (en, ar) = match self {
            Self::Disabled => ("Sharing is turned off.", "المشاركة متوقفة."),
            Self::Documents(n) => {
                return (
                    format!("You can share up to {n} documents."),
                    format!("يمكنك مشاركة {n} مستندات كحد أقصى."),
                )
            }
            Self::FileBytes(n) => {
                return (
                    format!("Choose a file no larger than {n} bytes."),
                    format!("اختر ملفًا لا يتجاوز حجمه {n} بايت."),
                )
            }
            Self::Unpublished => (
                "Sharing continues. The latest live edits are not yet available as a verified file.",
                "تستمر المشاركة. لم تتوفر بعد نسخة موثّقة من الملف تتضمن أحدث التعديلات.",
            ),
            Self::Changed => (
                "The document changed. Save the latest copy and try again.",
                "تغيّر المستند. احفظ أحدث نسخة وحاول مجددًا.",
            ),
            Self::Denied => (
                "Only the owner can stop sharing this document.",
                "لا يمكن إيقاف مشاركة المستند إلا لمالكه.",
            ),
            Self::Unavailable => (
                "Check your connection and the sharing status.",
                "تحقق من الاتصال وحالة المشاركة.",
            ),
            Self::Save => (
                "Sharing continues. Check free space and choose a new file name.",
                "تستمر المشاركة. تحقق من المساحة المتاحة واختر اسم ملف جديدًا.",
            ),
            Self::Corrupt => (
                "The copy did not match. Sharing continues. Download it again.",
                "النسخة غير مطابقة. تستمر المشاركة. نزّلها مجددًا.",
            ),
        };
        (en.into(), ar.into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomPosition {
    pub epoch: i32,
    pub lsn: i64,
}

/// Returned only on the authenticated owner channel. Never log the digest.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Seal {
    pub room: Option<RoomPosition>,
    pub item: ItemId,
    pub version: VersionId,
    pub revision: i64,
    pub digest: [u8; 32],
}
pub struct Download {
    pub seal: Seal,
    pub bytes: Vec<u8>,
}
pub trait StopSharing {
    fn latest(&mut self, item: ItemId) -> Result<Download, SharingError>;
    fn stop(&mut self, saved: Seal) -> Result<(), SharingError>;
}
