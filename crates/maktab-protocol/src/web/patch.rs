//! Bounded semantic and selection patches projected from a worker into the DOM.
//!
//! Text is always applied through DOM text nodes by the shell. Nothing here is markup.

use super::frame::{Reader, Writer};
use super::WebErrorCode;
use alloc::string::String;
use alloc::vec::Vec;

/// Most nodes carried by one patch. Larger windows are paged with `Describe`.
pub const MAX_PATCH_NODES: usize = 256;

/// Most UTF-8 bytes of text carried by one node.
pub const MAX_NODE_TEXT_BYTES: usize = 4096;

/// Distinguishes two bidi carets that share one byte position.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Affinity {
    Upstream,
    Downstream,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TextPoint {
    pub block: u32,
    pub byte: u32,
    pub affinity: Affinity,
}

/// Logical selection. Anchor and focus keep their order.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Selection {
    pub anchor: TextPoint,
    pub focus: TextPoint,
}

impl TextPoint {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.block);
        w.u32(self.byte);
        w.u8(match self.affinity {
            Affinity::Upstream => 0,
            Affinity::Downstream => 1,
        });
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            block: r.u32()?,
            byte: r.u32()?,
            affinity: match r.u8()? {
                0 => Affinity::Upstream,
                1 => Affinity::Downstream,
                _ => return Err(WebErrorCode::BadFrame),
            },
        })
    }
}

impl Selection {
    pub(crate) fn write(&self, w: &mut Writer) {
        self.anchor.write(w);
        self.focus.write(w);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            anchor: TextPoint::read(r)?,
            focus: TextPoint::read(r)?,
        })
    }
}

/// Accessible role of one projected node.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Role {
    Document,
    Paragraph,
    Page,
    Cell,
    Shape,
    Slide,
}

const ROLES: [Role; 6] = [
    Role::Document,
    Role::Paragraph,
    Role::Page,
    Role::Cell,
    Role::Shape,
    Role::Slide,
];

/// What the shell must disclose alongside the patch.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PatchStatus {
    Complete,
    /// An optional font pack is missing and a substitute face was used.
    Substituted,
    /// More nodes or pixels exist than this reply carries.
    Partial,
    ReadOnly,
    /// Read only, because the file is digitally signed and an edit voids that.
    Signed,
    /// Read only, because the author of the file restricted editing.
    Restricted,
}

const STATUSES: [PatchStatus; 6] = [
    PatchStatus::Complete,
    PatchStatus::Substituted,
    PatchStatus::Partial,
    PatchStatus::ReadOnly,
    PatchStatus::Signed,
    PatchStatus::Restricted,
];

impl PatchStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Substituted => "substituted",
            Self::Partial => "partial",
            Self::ReadOnly => "read_only",
            Self::Signed => "signed",
            Self::Restricted => "restricted",
        }
    }
}

/// One semantic node keyed by a stable logical identifier.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Node {
    pub id: u64,
    pub role: Role,
    pub rtl: bool,
    pub text: String,
}

/// Bounded semantic patch for one revision and view.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Patch {
    pub rev: u32,
    pub view: u32,
    /// Opaque canonical state fingerprint after this revision. Local only.
    pub fingerprint: [u8; 32],
    pub upserts: Vec<Node>,
    pub removed: Vec<u64>,
    pub focus: Option<u64>,
    pub status: PatchStatus,
}

impl Patch {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.rev);
        w.u32(self.view);
        w.raw(&self.fingerprint);
        w.u16(self.upserts.len().min(u16::MAX as usize) as u16);
        for node in &self.upserts {
            w.u64(node.id);
            w.u8(ROLES
                .iter()
                .position(|r| *r == node.role)
                .map_or(0, |i| i as u8 + 1));
            w.bool(node.rtl);
            w.str(&node.text);
        }
        w.u16(self.removed.len().min(u16::MAX as usize) as u16);
        for id in &self.removed {
            w.u64(*id);
        }
        match self.focus {
            Some(id) => {
                w.u8(1);
                w.u64(id);
            }
            None => w.u8(0),
        }
        w.u8(STATUSES
            .iter()
            .position(|s| *s == self.status)
            .map_or(0, |i| i as u8));
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let rev = r.u32()?;
        let view = r.u32()?;
        let fingerprint = r.array()?;
        let count = r.u16()? as usize;
        if count > MAX_PATCH_NODES {
            return Err(WebErrorCode::Limit);
        }
        let mut upserts = Vec::with_capacity(count);
        for _ in 0..count {
            let id = r.u64()?;
            let role = (r.u8()? as usize)
                .checked_sub(1)
                .and_then(|i| ROLES.get(i))
                .copied()
                .ok_or(WebErrorCode::BadFrame)?;
            upserts.push(Node {
                id,
                role,
                rtl: r.bool()?,
                text: r.string(MAX_NODE_TEXT_BYTES)?,
            });
        }
        let count = r.u16()? as usize;
        if count > MAX_PATCH_NODES {
            return Err(WebErrorCode::Limit);
        }
        let mut removed = Vec::with_capacity(count);
        for _ in 0..count {
            removed.push(r.u64()?);
        }
        let focus = match r.u8()? {
            0 => None,
            1 => Some(r.u64()?),
            _ => return Err(WebErrorCode::BadFrame),
        };
        let status = STATUSES
            .get(r.u8()? as usize)
            .copied()
            .ok_or(WebErrorCode::BadFrame)?;
        Ok(Self {
            rev,
            view,
            fingerprint,
            upserts,
            removed,
            focus,
            status,
        })
    }

    /// True when the patch respects every per-patch bound and can be encoded.
    pub fn within_bounds(&self) -> bool {
        self.upserts.len() <= MAX_PATCH_NODES
            && self.removed.len() <= MAX_PATCH_NODES
            && self
                .upserts
                .iter()
                .all(|node| node.text.len() <= MAX_NODE_TEXT_BYTES)
    }
}
