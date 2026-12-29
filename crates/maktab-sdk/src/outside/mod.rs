//! Files that other programs rewrite while people work on them (`S09-09`).
//!
//! [`OutsideFile`] waits until a file is quiet ([`settle`]), reads it, and works out with
//! [`mod@merge`] what the other program changed. The app applies that to the live document. No
//! one's later work is overwritten: text that both wrote stays, for anything else that both
//! changed the live document wins, and when most of it would go, both versions are kept and a
//! person decides.
pub mod merge;
pub mod settle;
pub mod watch;

pub use merge::{merge, MergeDecision, MergePlan};
pub use settle::{FileSample, Settle, SettleConfig, Settled};
#[cfg(not(target_arch = "wasm32"))]
pub use watch::LocalFile;
pub use watch::{FileSource, OutsideFile, OutsideStep};

/// What to tell people about a file that wasn't merged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutsideNotice {
    /// More than half of the document would go.
    MostlyRemoved,
    /// It isn't clear which places the other program meant.
    Unsure,
    /// The file couldn't be read for a minute.
    Unreadable,
    /// Programs keep undoing each other's changes.
    Paused,
}

impl OutsideNotice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MostlyRemoved => "mostly_removed",
            Self::Unsure => "unsure",
            Self::Unreadable => "unreadable",
            Self::Paused => "paused",
        }
    }

    pub const fn message_en(self) -> &'static str {
        match self {
            Self::MostlyRemoved => {
                "Another program removed more than half of this document. Both versions were \
                 kept. Which one do you want to use?"
            }
            Self::Unsure => {
                "Another program changed this document, but its changes couldn't be matched \
                 safely. Both versions were kept. Which one do you want to use?"
            }
            Self::Unreadable => {
                "Another program changed the file, but it can't be read yet. Your document is \
                 safe and unchanged."
            }
            Self::Paused => {
                "Other programs keep changing the file back and forth, so their changes are \
                 paused. Your document is safe."
            }
        }
    }

    pub const fn message_ar(self) -> &'static str {
        match self {
            Self::MostlyRemoved => {
                "أزال برنامج آخر أكثر من نصف هذا المستند. احتفظنا بالنسختين. أيهما تريد أن تستخدم؟"
            }
            Self::Unsure => {
                "غيّر برنامج آخر هذا المستند، لكن تعذرت مطابقة تغييراته بأمان. احتفظنا بالنسختين. \
                 أيهما تريد أن تستخدم؟"
            }
            Self::Unreadable => {
                "غيّر برنامج آخر الملف، لكن تعذرت قراءته حتى الآن. مستندك محفوظ ولم يتغير."
            }
            Self::Paused => {
                "تعيد برامج أخرى تغيير الملف ذهابًا وإيابًا، لذلك أوقفنا دمج تغييراتها مؤقتًا. مستندك محفوظ."
            }
        }
    }
}
