//! Stable logical anchors and plain-text discussion payloads.
use crate::{
    drive::{ItemKind, Revision, VersionId},
    ActorId,
};
use alloc::{collections::BTreeSet, string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidComment;
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Affinity {
    Before,
    After,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StickyIndex {
    pub character: Uuid,
    pub affinity: Affinity,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagramTarget {
    Node(Uuid),
    Edge(Uuid),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Anchor {
    Text {
        block: Uuid,
        start: StickyIndex,
        end: StickyIndex,
        suggestion: Option<Uuid>,
    },
    Cells {
        sheet: Uuid,
        from: (Uuid, Uuid),
        to: (Uuid, Uuid),
    },
    Slide {
        slide: Uuid,
        shape: Uuid,
    },
    Diagram {
        page: Uuid,
        target: DiagramTarget,
    },
    Pdf {
        slot: Uuid,
        bbox: [f32; 4],
    },
}
impl Anchor {
    pub fn kind(&self) -> ItemKind {
        match self {
            Self::Text { .. } => ItemKind::Nosos,
            Self::Cells { .. } => ItemKind::Jadawel,
            Self::Slide { .. } => ItemKind::Shara2e7,
            Self::Diagram { .. } => ItemKind::Rosoom,
            Self::Pdf { .. } => ItemKind::Wathaeq,
        }
    }
    pub fn validate(&self, engine: ItemKind) -> Result<(), InvalidComment> {
        let valid = match self {
            Self::Text {
                block,
                start,
                end,
                suggestion,
            } => {
                !block.is_nil()
                    && !start.character.is_nil()
                    && !end.character.is_nil()
                    && !suggestion.is_some_and(|id| id.is_nil())
            }
            Self::Cells { sheet, from, to } => [*sheet, from.0, from.1, to.0, to.1]
                .iter()
                .all(|id| !id.is_nil()),
            Self::Slide { slide, shape } => !slide.is_nil() && !shape.is_nil(),
            Self::Diagram {
                page,
                target: DiagramTarget::Node(id) | DiagramTarget::Edge(id),
            } => !page.is_nil() && !id.is_nil(),
            Self::Pdf { slot, bbox: b } => {
                !slot.is_nil()
                    && b.iter().all(|x| x.is_finite() && (0.0..=1.0).contains(x))
                    && b[0] < b[2]
                    && b[1] < b[3]
            }
        };
        if valid && engine == self.kind() {
            Ok(())
        } else {
            Err(InvalidComment)
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorState {
    Attached,
    Orphaned,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub version: VersionId,
    pub frontier: Vec<u8>,
    pub anchor: Anchor,
}
/// Most people that one comment can name.
pub const MAX_MENTIONS: usize = 20;

/// Whom a comment names, as it was typed: each once, and at most [`MAX_MENTIONS`]. An address
/// in the text is no name, and neither is the mark at the end of a sentence. `handles` of
/// `live-wire.mjs` does the same, and both are held to `tests/fixtures/collab/mentions.json`.
pub fn handles(text: &str) -> Vec<&str> {
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | ':' | '-');
    let mut found = Vec::new();
    let mut before = ' ';
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        let starts = c == '@'
            && !before.is_alphanumeric()
            && !part(before)
            && after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if !starts {
            before = c;
            rest = after;
            continue;
        }
        let end = after.find(|c: char| !part(c)).unwrap_or(after.len());
        let handle = after[..end].trim_end_matches(['.', ':', '@', '-']);
        if handle.len() <= 200 && !found.contains(&handle) {
            found.push(handle);
            if found.len() == MAX_MENTIONS {
                break;
            }
        }
        before = after[..end].chars().next_back().unwrap_or(' ');
        rest = &after[end..];
    }
    found
}

/// Half-open UTF-8 byte offsets, ordered by start in each comment.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MentionSpan {
    pub recipient_id: ActorId,
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommentBody {
    pub body: String,
    #[serde(default)]
    pub mentions: Vec<MentionSpan>,
}
impl CommentBody {
    pub fn validate(&self) -> Result<BTreeSet<ActorId>, InvalidComment> {
        if self.body.len() > 8192 || self.body.trim().is_empty() || self.body.contains('\0') {
            return Err(InvalidComment);
        }
        let mut ids = BTreeSet::new();
        let mut end = 0;
        for m in &self.mentions {
            if m.recipient_id.0.is_nil()
                || m.start < end
                || m.start >= m.end
                || self.body.get(m.start..m.end).is_none()
            {
                return Err(InvalidComment);
            }
            end = m.end;
            ids.insert(m.recipient_id);
            if ids.len() > MAX_MENTIONS {
                return Err(InvalidComment);
            }
        }
        Ok(ids)
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Comment {
    pub comment_id: Uuid,
    pub author_id: ActorId,
    #[serde(flatten)]
    pub content: CommentBody,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct CommentThread {
    pub thread_id: Uuid,
    pub author_id: ActorId,
    #[serde(flatten)]
    pub binding: Binding,
    pub anchor_state: AnchorState,
    pub resolved_by: Option<ActorId>,
    pub revision: Revision,
    pub comments: Vec<Comment>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    #[test]
    fn stable_targets_and_engine_tags() {
        let id = Uuid::from_u128(1);
        let sticky = StickyIndex {
            character: id,
            affinity: Affinity::After,
        };
        let cases = [
            Anchor::Text {
                block: id,
                start: sticky,
                end: StickyIndex {
                    affinity: Affinity::Before,
                    ..sticky
                },
                suggestion: None,
            },
            Anchor::Cells {
                sheet: id,
                from: (id, id),
                to: (id, id),
            },
            Anchor::Slide {
                slide: id,
                shape: id,
            },
            Anchor::Diagram {
                page: id,
                target: DiagramTarget::Edge(id),
            },
            Anchor::Pdf {
                slot: id,
                bbox: [0., 0., 1., 1.],
            },
        ];
        for a in &cases {
            assert!(a.validate(a.kind()).is_ok());
            assert!(a.validate(ItemKind::File).is_err());
        }
        let nil = Uuid::nil();
        for a in [
            Anchor::Text {
                block: id,
                start: sticky,
                end: sticky,
                suggestion: Some(nil),
            },
            Anchor::Cells {
                sheet: id,
                from: (id, nil),
                to: (id, id),
            },
            Anchor::Slide {
                slide: id,
                shape: nil,
            },
            Anchor::Diagram {
                page: id,
                target: DiagramTarget::Node(nil),
            },
            Anchor::Pdf {
                slot: nil,
                bbox: [0., 0., 1., 1.],
            },
        ] {
            assert!(a.validate(a.kind()).is_err());
        }
    }
    #[test]
    fn crop_must_have_positive_area_inside_page() {
        for bbox in [
            [f32::NAN, 0., 1., 1.],
            [0., 0., f32::INFINITY, 1.],
            [-0.1, 0., 1., 1.],
            [0., 0., 1., 1.1],
            [0.8, 0., 0.2, 1.],
            [0., 0.7, 1., 0.2],
            [0., 0., 0., 1.],
            [0., 1., 1., 1.],
        ] {
            assert!(Anchor::Pdf {
                slot: Uuid::from_u128(1),
                bbox
            }
            .validate(ItemKind::Wathaeq)
            .is_err());
        }
    }
    #[test]
    fn byte_limits_boundaries_and_unique_recipients() {
        let mut draft = CommentBody {
            body: "م".repeat(4096),
            mentions: vec![],
        };
        assert!(draft.validate().is_ok());
        draft.body.push('a');
        assert!(draft.validate().is_err());
        draft.body.pop();
        for i in 0..21 {
            draft.mentions.push(MentionSpan {
                start: i * 2,
                end: i * 2 + 2,
                recipient_id: ActorId(Uuid::from_u128(i as u128 + 1)),
            });
        }
        assert!(draft.validate().is_err());
        draft.mentions[20].recipient_id = draft.mentions[0].recipient_id;
        assert_eq!(draft.validate().unwrap().len(), 20);
        draft.mentions[0].end = 1;
        assert!(draft.validate().is_err());
        draft.mentions[0].end = 4;
        assert!(draft.validate().is_err());
    }
}
