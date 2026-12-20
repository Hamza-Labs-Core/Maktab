//! Four-part lossless native preservation pipeline (`S05-01`).
//!
//! 1. Immutable verified source artifact (`Artifact`)
//! 2. CRDT document (`CollabEngine`)
//! 3. Preservation manifest (`Manifest`, `inventory`, `manifest`)
//! 4. Native projection & independent reopen verification (`projection`, `verify`)

pub mod inventory;
pub mod manifest;
pub mod projection;
pub mod verify;
pub mod zip_sandbox;

use crate::engine::{utf16_to_scalar_offset, EngineCapabilities, EngineConfig};
use crate::open_engine;
use maktab_protocol::collab::{
    decode_frame_header, decode_offer_cbor, BlobId, Codec, Digest, NativeKind, PeerId,
    COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::DocumentId;
use uuid::Uuid;

/// Bounded fuzz entry point exercised by `fuzz/fuzz_targets/manifest.rs` and unit tests.
///
/// Feeds arbitrary untrusted bytes through manifest validation, ZIP/PDF sandbox parsing,
/// UTF-16 boundary checks, CBOR OFFER / frame header decoding, and CRDT update imports.
/// Must never panic or allocate unboundedly.
pub fn fuzz_entry(data: &[u8]) {
    let budgets = inventory::SandboxBudgets {
        max_archive_bytes: 256 * 1024,
        max_entries: 128,
        max_entry_uncompressed_bytes: 64 * 1024,
        max_uncompressed_bytes: 256 * 1024,
        max_expansion_ratio: 32,
        max_pdf_revisions: 64,
    };

    // 1. Frame header + CBOR OFFER decoder.
    let _ = decode_frame_header(data);
    let _ = decode_offer_cbor(data);

    // 2. Bounded offline sandbox parsers for OOXML/ZIP and PDF.
    let _ = zip_sandbox::read_zip_archive(data, budgets);
    let doc = DocumentId(Uuid::from_u128(0xF022));
    let blob = BlobId(Uuid::from_u128(0xF023));
    for kind in [NativeKind::Docx, NativeKind::Pdf] {
        if let Ok(inv) = inventory::inventory_source(doc, blob, kind, data, budgets) {
            let _ = manifest::validate_manifest(&inv.manifest, data.len() as u64);
        }
    }

    // 3. Manifest JSON parsing + validation.
    if let Ok(m) = serde_json::from_slice::<maktab_protocol::collab::Manifest>(data) {
        let _ = manifest::validate_manifest(&m, data.len() as u64);
    }

    // 4. UTF-16 boundary check on UTF-8 slice if valid.
    if let Ok(s) = core::str::from_utf8(data) {
        for offset in 0..=s.encode_utf16().count().min(32) {
            let _ = utf16_to_scalar_offset(s, offset);
        }
    }

    // 5. Truncated / malformed CRDT update imports on enabled codecs.
    let caps = EngineCapabilities {
        loro_enabled: cfg!(feature = "loro-engine"),
        yrs_enabled: cfg!(feature = "yrs-engine"),
    };
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        if !caps.is_enabled(codec) {
            continue;
        }
        let cfg = EngineConfig {
            doc_id: doc,
            codec,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(99),
            manifest: Digest::ZERO,
        };
        if let Ok(mut engine) = open_engine(cfg, caps) {
            let _ = engine.import(data);
        }
    }
}
