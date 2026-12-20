//! Document permissions (S04-04).
//!
//! Effective rights are the rights of the role the sharing model resolves (S06-02,
//! `acl_entries` and ownership), intersected with the organization ceiling. Nothing is
//! granted by default. Signing is an independent envelope capability: no document role
//! includes it and it implies no read or edit right.

use crate::DocumentRole;
use serde::{Deserialize, Serialize};

/// Permission bit set of an effective role and of the organization ceiling.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Permissions(u32);

impl Permissions {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(1);
    pub const COMMENT: Self = Self(1 << 1);
    pub const EDIT: Self = Self(1 << 2);
    pub const MANAGE_ACL: Self = Self(1 << 3);
    pub const EXPORT: Self = Self(1 << 4);
    pub const DOWNLOAD: Self = Self(1 << 5);
    pub const SHARE: Self = Self(1 << 6);
    pub const SIGN: Self = Self(1 << 7);
    pub const ALL: Self = Self(0xff);

    /// Unknown bits are rejected, not ignored.
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !Self::ALL.0 == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl DocumentRole {
    /// Viewer reads, Commenter adds comments, Editor edits and may export and download,
    /// Owner manages the ACL and sharing. No role carries [`Permissions::SIGN`].
    pub const fn permissions(self) -> Permissions {
        let viewer = Permissions::READ;
        let commenter = viewer.union(Permissions::COMMENT);
        let editor = commenter
            .union(Permissions::EDIT)
            .union(Permissions::EXPORT)
            .union(Permissions::DOWNLOAD);
        match self {
            Self::Viewer => viewer,
            Self::Commenter => commenter,
            Self::Editor => editor,
            Self::Owner => editor
                .union(Permissions::MANAGE_ACL)
                .union(Permissions::SHARE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_are_ordered_and_never_include_signing() {
        let viewer = DocumentRole::Viewer.permissions();
        let commenter = DocumentRole::Commenter.permissions();
        let editor = DocumentRole::Editor.permissions();
        let owner = DocumentRole::Owner.permissions();
        assert_eq!(viewer, Permissions::READ);
        assert!(commenter.contains(viewer) && commenter.contains(Permissions::COMMENT));
        assert!(!commenter.contains(Permissions::EDIT));
        assert!(editor.contains(commenter) && editor.contains(Permissions::EDIT));
        assert!(!viewer.contains(Permissions::EXPORT));
        assert!(!viewer.contains(Permissions::DOWNLOAD));
        assert!(!editor.contains(Permissions::MANAGE_ACL));
        assert!(owner.contains(editor) && owner.contains(Permissions::MANAGE_ACL));
        for role in [viewer, commenter, editor, owner] {
            assert!(!role.contains(Permissions::SIGN));
        }
        assert!(!Permissions::SIGN.contains(Permissions::READ));
        assert!(!Permissions::SIGN.contains(Permissions::EDIT));
    }

    #[test]
    fn bit_sets_reject_unknown_bits_and_subtract_denies() {
        assert_eq!(Permissions::from_bits(0x100), None);
        assert_eq!(Permissions::from_bits(0xff), Some(Permissions::ALL));
        let allow = DocumentRole::Editor.permissions();
        let effective = allow.without(Permissions::EDIT);
        assert!(effective.contains(Permissions::READ));
        assert!(!effective.contains(Permissions::EDIT));
        assert!(Permissions::NONE.is_empty());
        assert!(allow.intersect(Permissions::READ) == Permissions::READ);
    }
}
