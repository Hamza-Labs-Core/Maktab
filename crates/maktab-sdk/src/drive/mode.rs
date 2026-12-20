//! Client side of the immutable encryption-mode boundary (S04-04).
//!
//! The server fixes the mode of an item when it is created and never changes it. The
//! client holds the same line from its side:
//!
//! * a new item always names its mode. It is never taken from a file name, a folder, a
//!   MIME type, a template or a default ([`CreateMode`]);
//! * the first mode seen for an item ID is pinned, and a later answer that reports the
//!   other mode is refused, so a restore, a rollback or a tampered response cannot move a
//!   Vault item to Standard ([`ModePins`]);
//! * Vault bytes are encrypted on the device before upload and only client-encrypted
//!   kinds of data may be sent for a Vault item ([`upload_form`], [`vault_allows`]);
//! * changing the mode is not an update. It is an export the person confirms, into a
//!   new item with a new ID, new history and new keys ([`plan_mode_change`]).

use maktab_protocol::drive::BlobPurpose;
use maktab_protocol::EncryptionMode;
use std::collections::HashMap;
use uuid::Uuid;

/// Why the client refused a mode decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModeError {
    /// No mode was chosen for a new item.
    ModeRequired,
    /// The server reported a mode other than the one pinned for this item.
    ModeChanged,
    /// Source and target mode are the same, so there is nothing to convert.
    SameMode,
    /// A conversion needs an explicit confirmation by the person.
    ConfirmationRequired,
    /// The target of a conversion must be a new item ID.
    FreshItemRequired,
    /// This kind of data is produced by the server and can never belong to a Vault item.
    NotAllowedInVault,
}

/// The mode of a new item. It can only be built from an explicit choice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreateMode(EncryptionMode);

impl CreateMode {
    /// `choice` is what the person or the calling feature picked. `None` is an error:
    /// the SDK has no default mode.
    pub fn explicit(choice: Option<EncryptionMode>) -> Result<Self, ModeError> {
        choice.map(Self).ok_or(ModeError::ModeRequired)
    }

    pub const fn mode(self) -> EncryptionMode {
        self.0
    }
}

/// How bytes leave the device for an item of a given mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UploadForm {
    /// Standard: plaintext over TLS to the home region, sealed there under the workspace
    /// key held by the regional KMS.
    RegionalEnvelope,
    /// Vault: encrypted on the device first. The server stores ciphertext and holds no key.
    ClientCiphertext,
}

pub const fn upload_form(mode: EncryptionMode) -> UploadForm {
    match mode {
        EncryptionMode::Standard => UploadForm::RegionalEnvelope,
        EncryptionMode::Vault => UploadForm::ClientCiphertext,
    }
}

/// Whether a Vault item may carry this kind of data. Only client-encrypted kinds are
/// allowed: the original, CRDT updates, snapshots, the preservation manifest, a
/// client-encrypted projection and attachments. Server previews, tiles, text extraction,
/// exports, signed PDFs and quarantine copies never exist for a Vault item. The regional
/// database enforces the same list.
pub const fn vault_allows(purpose: BlobPurpose) -> bool {
    matches!(
        purpose,
        BlobPurpose::Original
            | BlobPurpose::CrdtUpdate
            | BlobPurpose::Snapshot
            | BlobPurpose::Manifest
            | BlobPurpose::Projection
            | BlobPurpose::Attachment
    )
}

/// Check the kind of data against the mode before any byte is sent.
pub fn check_upload(mode: EncryptionMode, purpose: BlobPurpose) -> Result<UploadForm, ModeError> {
    if mode == EncryptionMode::Vault && !vault_allows(purpose) {
        return Err(ModeError::NotAllowedInVault);
    }
    Ok(upload_form(mode))
}

/// Modes the client has seen, by item ID. The first answer wins.
#[derive(Clone, Debug, Default)]
pub struct ModePins {
    pins: HashMap<Uuid, EncryptionMode>,
}

impl ModePins {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the mode the server reported for `item`. The first mode is pinned. A
    /// different mode later is refused and the pin stays as it was.
    pub fn observe(&mut self, item: Uuid, reported: EncryptionMode) -> Result<(), ModeError> {
        match self.pins.get(&item) {
            Some(pinned) if *pinned != reported => Err(ModeError::ModeChanged),
            Some(_) => Ok(()),
            None => {
                self.pins.insert(item, reported);
                Ok(())
            }
        }
    }

    pub fn pinned(&self, item: Uuid) -> Option<EncryptionMode> {
        self.pins.get(&item).copied()
    }
}

/// The steps of a confirmed mode change. It is always a copy into a new item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModeChangePlan {
    pub source_item: Uuid,
    pub target_item: Uuid,
    pub target_mode: EncryptionMode,
    /// The export is produced on the device. The server never re-encrypts across modes.
    pub client_side_export: bool,
    /// The new item starts its own history. No version of the source is carried over.
    pub new_history: bool,
    /// The new item gets new keys. No key of the source is reused.
    pub new_keys: bool,
    /// A Standard target is new server-readable content, so it goes through upload
    /// quarantine like any other upload.
    pub quarantine: bool,
}

/// Plan a mode change. `confirmed` is the person's explicit confirmation; `target_item`
/// must be a new ID.
pub fn plan_mode_change(
    source_item: Uuid,
    source_mode: EncryptionMode,
    target_item: Uuid,
    target_mode: EncryptionMode,
    confirmed: bool,
) -> Result<ModeChangePlan, ModeError> {
    if source_mode == target_mode {
        return Err(ModeError::SameMode);
    }
    if source_item == target_item {
        return Err(ModeError::FreshItemRequired);
    }
    if !confirmed {
        return Err(ModeError::ConfirmationRequired);
    }
    Ok(ModeChangePlan {
        source_item,
        target_item,
        target_mode,
        client_side_export: true,
        new_history: true,
        new_keys: true,
        quarantine: target_mode == EncryptionMode::Standard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn a_new_item_needs_an_explicit_mode() {
        assert_eq!(CreateMode::explicit(None), Err(ModeError::ModeRequired));
        let standard = CreateMode::explicit(Some(EncryptionMode::Standard)).unwrap();
        assert_eq!(standard.mode(), EncryptionMode::Standard);
        let vault = CreateMode::explicit(Some(EncryptionMode::Vault)).unwrap();
        assert_eq!(vault.mode(), EncryptionMode::Vault);
    }

    #[test]
    fn vault_bytes_are_encrypted_on_the_device() {
        assert_eq!(
            upload_form(EncryptionMode::Vault),
            UploadForm::ClientCiphertext
        );
        assert_eq!(
            upload_form(EncryptionMode::Standard),
            UploadForm::RegionalEnvelope
        );
    }

    #[test]
    fn vault_takes_client_encrypted_kinds_only() {
        let allowed = [
            BlobPurpose::Original,
            BlobPurpose::CrdtUpdate,
            BlobPurpose::Snapshot,
            BlobPurpose::Manifest,
            BlobPurpose::Projection,
            BlobPurpose::Attachment,
        ];
        for purpose in BlobPurpose::ALL {
            let expected = allowed.contains(purpose);
            assert_eq!(vault_allows(*purpose), expected, "{purpose}");
            assert_eq!(
                check_upload(EncryptionMode::Vault, *purpose).is_ok(),
                expected,
                "{purpose}"
            );
            // Standard carries every kind.
            assert_eq!(
                check_upload(EncryptionMode::Standard, *purpose),
                Ok(UploadForm::RegionalEnvelope)
            );
        }
        // The codes the regional database accepts for Vault.
        let codes: Vec<u16> = allowed.iter().map(|purpose| purpose.code()).collect();
        assert_eq!(codes, vec![1, 2, 3, 4, 5, 9]);
    }

    #[test]
    fn the_first_mode_is_pinned_and_a_change_is_refused() {
        let mut pins = ModePins::new();
        assert_eq!(pins.pinned(id(1)), None);
        pins.observe(id(1), EncryptionMode::Vault).unwrap();
        pins.observe(id(1), EncryptionMode::Vault).unwrap();
        assert_eq!(
            pins.observe(id(1), EncryptionMode::Standard),
            Err(ModeError::ModeChanged)
        );
        // The refused answer does not move the pin.
        assert_eq!(pins.pinned(id(1)), Some(EncryptionMode::Vault));
        // Another item is independent.
        pins.observe(id(2), EncryptionMode::Standard).unwrap();
        assert_eq!(
            pins.observe(id(2), EncryptionMode::Vault),
            Err(ModeError::ModeChanged)
        );
    }

    #[test]
    fn a_mode_change_is_a_confirmed_export_into_a_new_item() {
        let (v, s) = (EncryptionMode::Vault, EncryptionMode::Standard);
        assert_eq!(
            plan_mode_change(id(1), v, id(2), v, true),
            Err(ModeError::SameMode)
        );
        assert_eq!(
            plan_mode_change(id(1), v, id(1), s, true),
            Err(ModeError::FreshItemRequired)
        );
        assert_eq!(
            plan_mode_change(id(1), v, id(2), s, false),
            Err(ModeError::ConfirmationRequired)
        );

        let to_standard = plan_mode_change(id(1), v, id(2), s, true).unwrap();
        assert_eq!(to_standard.target_item, id(2));
        assert_eq!(to_standard.target_mode, s);
        assert!(to_standard.client_side_export && to_standard.new_history && to_standard.new_keys);
        assert!(to_standard.quarantine, "a Standard target is quarantined");

        let to_vault = plan_mode_change(id(1), s, id(2), v, true).unwrap();
        assert!(to_vault.client_side_export && to_vault.new_history && to_vault.new_keys);
        assert!(!to_vault.quarantine);
    }
}
