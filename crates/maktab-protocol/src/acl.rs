//! Document permissions and ACL rows (S04-04).
//!
//! Effective rights are the union of eligible allows minus every explicit deny,
//! intersected with the organization ceiling. Nothing is granted by default. Signing is an
//! independent envelope capability: no document role includes it and it implies no read or
//! edit right.

use crate::auth::UnixTime;
use crate::DocumentRole;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Permission bit set stored in `doc_acl.allow_bits` and `doc_acl.deny_bits`.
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrincipalType {
    Actor,
    Group,
    Link,
}

impl PrincipalType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Actor => "actor",
            Self::Group => "group",
            Self::Link => "link",
        }
    }
}

/// One `doc_acl` row. Mentions never create one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AclEntry {
    pub principal_type: PrincipalType,
    pub principal_id: Uuid,
    pub allow: Permissions,
    pub deny: Permissions,
    pub expires_at: Option<UnixTime>,
    /// Link grants only: the object link generation this grant was issued for.
    pub link_generation: Option<u64>,
    /// Link grants only: a watermarked view can never fetch originals or exports.
    pub watermark_only: bool,
}

impl AclEntry {
    pub const fn actor(actor: Uuid, allow: Permissions) -> Self {
        Self {
            principal_type: PrincipalType::Actor,
            principal_id: actor,
            allow,
            deny: Permissions::NONE,
            expires_at: None,
            link_generation: None,
            watermark_only: false,
        }
    }

    pub const fn group(group: Uuid, allow: Permissions) -> Self {
        Self {
            principal_type: PrincipalType::Group,
            principal_id: group,
            allow,
            deny: Permissions::NONE,
            expires_at: None,
            link_generation: None,
            watermark_only: false,
        }
    }

    pub const fn denying(mut self, deny: Permissions) -> Self {
        self.deny = deny;
        self
    }

    pub const fn expiring(mut self, at: UnixTime) -> Self {
        self.expires_at = Some(at);
        self
    }

    pub fn is_live(&self, now: UnixTime) -> bool {
        self.expires_at.is_none_or(|at| now < at)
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

    #[test]
    fn entries_expire() {
        let entry = AclEntry::actor(Uuid::from_u128(1), Permissions::READ).expiring(UnixTime(10));
        assert!(entry.is_live(UnixTime(9)));
        assert!(!entry.is_live(UnixTime(10)));
        assert!(AclEntry::group(Uuid::from_u128(2), Permissions::READ).is_live(UnixTime(u64::MAX)));
    }
}
