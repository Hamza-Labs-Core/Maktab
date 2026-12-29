//! Golden wire vectors, malformed frame rejection, pair sequencing, and bilingual sync
//! contract tests for `maktab.collab.v1` (`S05-02`).

use maktab_protocol::collab::{
    decode_frame, decode_frame_header, decode_hello, decode_offer_cbor, decode_presence,
    decode_snapshot, encode_frame, encode_frame_header, AckPayload, Codec, CollabError,
    CorruptInputCode, Digest, ErrorPayload, FrameBody, FrameHeader, FrameKind, HelloPayload,
    InboundEvent, InboundSequencer, NeedPayload, NeedReason, OfferMetadata, OutboundSequencer,
    PeerId, PingPongPayload, PresencePayload, ResetPayload, ResetReason, SnapshotPayload, Stamp,
    StreamDirection, SyncShortcut, SyncStatusLabel, WelcomePayload, WireErrorCode, WireLimits,
    COLLAB_FRAME_HEADER_LEN, COLLAB_SCHEMA_VERSION, MAX_CONTROL_FRAME_BYTES,
    MAX_PRESENCE_FRAME_BYTES, MAX_UPDATE_FRAME_BYTES,
};
use maktab_protocol::native::Locale;
use maktab_protocol::{ActorId, DocumentId, OperationId};
use uuid::Uuid;

/// Exact 36-byte golden header fixture from S05-02:
/// UPDATE (`0x04`), UUID ending `01`, epoch `2`, sequence `3`, payload_len `4`.
const GOLDEN_UPDATE_HEADER: [u8; COLLAB_FRAME_HEADER_LEN] = [
    0x4d, 0x4b, 0x01, 0x04, 0x00, 0x00, 0x00, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03,
    0x00, 0x00, 0x00, 0x04,
];

fn sample_doc() -> DocumentId {
    DocumentId(Uuid::from_u128(1))
}

fn sample_stamp() -> Stamp {
    Stamp {
        codec: Codec::LoroV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 2,
        vector: vec![1, 2, 3],
        frontier: vec![4, 5],
    }
}

fn fake_sha256(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, &b) in bytes.iter().enumerate() {
        out[i % 32] ^= b.wrapping_add(i as u8);
    }
    out
}

#[test]
fn golden_36_byte_header_round_trips_byte_for_byte() {
    let header = FrameHeader {
        kind: FrameKind::Update,
        doc_id: DocumentId(Uuid::from_u128(1)),
        epoch: 2,
        seq: 3,
        payload_len: 4,
    };
    let encoded = encode_frame_header(header).expect("encode golden header");
    assert_eq!(encoded, GOLDEN_UPDATE_HEADER);
    let decoded = decode_frame_header(&GOLDEN_UPDATE_HEADER).expect("decode golden header");
    assert_eq!(decoded, header);

    // Full UPDATE frame with 4-byte body matches the golden header prefix.
    let full = encode_frame(
        header.doc_id,
        header.epoch,
        header.seq,
        &FrameBody::Update(vec![0xde, 0xad, 0xbe, 0xef]),
    )
    .expect("encode full update");
    assert_eq!(&full[..COLLAB_FRAME_HEADER_LEN], &GOLDEN_UPDATE_HEADER);
    assert_eq!(&full[COLLAB_FRAME_HEADER_LEN..], &[0xde, 0xad, 0xbe, 0xef]);
    let parsed = decode_frame(&full, Some(header.doc_id)).expect("decode full update");
    assert_eq!(parsed.header, header);
    assert_eq!(parsed.body, FrameBody::Update(vec![0xde, 0xad, 0xbe, 0xef]));
}

/// One frame of each kind, with the epoch it is sent in. The web client is held to the same
/// ones, in the same order, by `workers/cloud-server/tests/wire.test.ts`.
fn sample_frames() -> Vec<(u32, FrameBody)> {
    let op_id = OperationId(Uuid::from_u128(0xAA01));
    let actor = ActorId(Uuid::from_u128(0xBB02));
    let session = Uuid::from_u128(0xCC03);
    let cp_id = Uuid::from_u128(0xDD04);
    let raw = vec![10, 20, 30, 40];

    vec![
        (
            0u32,
            FrameBody::Hello(HelloPayload {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                peer: PeerId(42),
                vector: vec![1, 2],
                frontier: vec![3, 4],
                last_lsn: 17,
                generation: 9,
                capabilities: 0b11,
            }),
        ),
        (
            2,
            FrameBody::Welcome(WelcomePayload {
                session,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 20,
                floor_lsn: 5,
                vector: vec![9, 8, 7],
                generation: 9,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        ),
        (
            2,
            FrameBody::Offer(OfferMetadata {
                op_id,
                peer: PeerId(42),
                base: sample_stamp(),
                intent_json: br#"{"kind":"set_metadata","key":"k","value":"v"}"#.to_vec(),
                bytes: raw.len() as u32,
                sha256: Digest(fake_sha256(&raw)),
                lsn: Some(21),
                actor: Some(actor),
                policy_rev: 3,
                peer_counter: None,
            }),
        ),
        (2, FrameBody::Update(raw.clone())),
        (
            2,
            FrameBody::Ack(AckPayload {
                op_id,
                lsn: 21,
                sha256: Digest(fake_sha256(&raw)),
                vector: vec![9, 8, 7, 6],
            }),
        ),
        (
            2,
            FrameBody::Need(NeedPayload {
                after_lsn: 17,
                vector: vec![1, 2],
                reason: NeedReason::MissingTail,
            }),
        ),
        (
            2,
            FrameBody::Snapshot(SnapshotPayload {
                checkpoint_id: cp_id,
                at_lsn: 20,
                stamp: sample_stamp(),
                digest: Digest([0x11; 32]),
                size: 4096,
                manifest: Digest([0x22; 32]),
                pending_digest: Some(Digest([0x33; 32])),
            }),
        ),
        (
            3,
            FrameBody::Reset(ResetPayload {
                reason: ResetReason::ShallowCompaction,
                current_epoch: 3,
                checkpoint_id: cp_id,
                floor_lsn: 20,
            }),
        ),
        (
            2,
            FrameBody::Error(ErrorPayload {
                op_id: Some(op_id),
                code: WireErrorCode::ForeignClientId,
                retryable: false,
                policy_rev: Some(4),
            }),
        ),
        (
            2,
            FrameBody::Presence(PresencePayload {
                session,
                tick: 55,
                focus: String::from("block:1"),
                selection: Some(vec![1, 2, 3]),
                ghost: None,
                viewport: Some(vec![4, 5]),
                following: Some(Uuid::from_u128(0xEE05)),
            }),
        ),
        (2, FrameBody::Ping(PingPongPayload { nonce: 0x1234_5678 })),
        (2, FrameBody::Pong(PingPongPayload { nonce: 0x1234_5678 })),
    ]
}

/// Bytes written by neither codec: `tests/fixtures/collab/frames.txt` has a kind and the hex
/// of its frame in each line.
#[test]
fn every_frame_kind_matches_the_vectors_shared_with_the_web_client() {
    let doc = sample_doc();
    let golden = include_str!("../../../tests/fixtures/collab/frames.txt");
    let frames = sample_frames();
    assert_eq!(golden.lines().count(), frames.len());
    for (idx, ((epoch, body), line)) in frames.into_iter().zip(golden.lines()).enumerate() {
        let bytes = encode_frame(doc, epoch, (idx + 1) as u32, &body).expect("encode frame");
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let (kind, expected) = line.trim().split_once(' ').expect("kind and frame");
        assert_eq!(hex, expected, "{kind}");
    }
}

#[test]
fn all_twelve_frame_kinds_round_trip_deterministically() {
    let doc = sample_doc();
    for (idx, (epoch, body)) in sample_frames().into_iter().enumerate() {
        let seq = (idx + 1) as u32;
        let bytes1 = encode_frame(doc, epoch, seq, &body).expect("encode frame");
        let bytes2 = encode_frame(doc, epoch, seq, &body).expect("deterministic re-encode");
        assert_eq!(bytes1, bytes2, "encoding must be deterministic");
        let decoded = decode_frame(&bytes1, Some(doc)).expect("decode frame");
        assert_eq!(decoded.header.doc_id, doc);
        assert_eq!(decoded.header.epoch, epoch);
        assert_eq!(decoded.header.seq, seq);
        assert_eq!(decoded.body, body);
    }
}

#[test]
fn malformed_headers_and_oversized_frames_are_rejected_before_allocating() {
    // 1. Truncated headers at every length 0..36.
    for len in 0..COLLAB_FRAME_HEADER_LEN {
        assert_eq!(
            decode_frame_header(&GOLDEN_UPDATE_HEADER[..len]),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidFrameHeader
            })
        );
    }

    // 2. Bad magic, bad version, unknown kind, non-zero flags, wrong header_len (swapped endianness).
    let mut bad_magic = GOLDEN_UPDATE_HEADER;
    bad_magic[0] = b'X';
    assert!(decode_frame_header(&bad_magic).is_err());

    let mut bad_ver = GOLDEN_UPDATE_HEADER;
    bad_ver[2] = 2;
    assert!(decode_frame_header(&bad_ver).is_err());

    let mut bad_kind = GOLDEN_UPDATE_HEADER;
    bad_kind[3] = 0x0d;
    assert!(decode_frame_header(&bad_kind).is_err());

    let mut reserved_flags = GOLDEN_UPDATE_HEADER;
    reserved_flags[5] = 1;
    assert!(decode_frame_header(&reserved_flags).is_err());

    // Swapped endianness for header_len (0x2400 instead of 0x0024).
    let mut swapped_header_len = GOLDEN_UPDATE_HEADER;
    swapped_header_len[6] = 0x24;
    swapped_header_len[7] = 0x00;
    assert!(decode_frame_header(&swapped_header_len).is_err());

    // 3. Length overflow: Presence > 4 KiB, Control > 64 KiB, Update > 1 MiB, u32::MAX.
    let cases = [
        (FrameKind::Presence, (MAX_PRESENCE_FRAME_BYTES + 1) as u32),
        (FrameKind::Hello, (MAX_CONTROL_FRAME_BYTES + 1) as u32),
        (FrameKind::Update, (MAX_UPDATE_FRAME_BYTES + 1) as u32),
        (FrameKind::Update, u32::MAX),
    ];
    for (kind, len) in cases {
        let mut hdr = GOLDEN_UPDATE_HEADER;
        hdr[3] = kind as u8;
        hdr[32..36].copy_from_slice(&len.to_be_bytes());
        assert_eq!(decode_frame_header(&hdr), Err(CollabError::BudgetExceeded));
    }

    // 4. Document mismatch rejected.
    let ping = encode_frame(
        sample_doc(),
        1,
        1,
        &FrameBody::Ping(PingPongPayload { nonce: 7 }),
    )
    .unwrap();
    assert!(decode_frame(&ping, Some(DocumentId(Uuid::from_u128(999)))).is_err());

    // 5. Trailing byte or truncated body rejected.
    let mut extra = ping.clone();
    extra.push(0x00);
    assert!(decode_frame(&extra, Some(sample_doc())).is_err());
    assert!(decode_frame(&ping[..ping.len() - 1], Some(sample_doc())).is_err());
}

#[test]
fn noncanonical_cbor_duplicate_keys_indefinite_length_and_bearer_urls_are_rejected() {
    // Indefinite-length map (0xbf ... 0xff) rejected.
    assert!(decode_hello(&[0xbf, 0xff]).is_err());

    // Duplicate key {"nonce": 1, "nonce": 2} -> 0xa2 0x65 "nonce" 0x01 0x65 "nonce" 0x02.
    let dup = [
        0xa2, 0x65, b'n', b'o', b'n', b'c', b'e', 0x01, 0x65, b'n', b'o', b'n', b'c', b'e', 0x02,
    ];
    assert!(maktab_protocol::collab::decode_ping_pong(&dup).is_err());

    // Non-canonical integer encoding (uint 1 encoded as 1-byte extra 0x18 0x01).
    let noncanon_int = [0xa1, 0x65, b'n', b'o', b'n', b'c', b'e', 0x18, 0x01];
    assert!(maktab_protocol::collab::decode_ping_pong(&noncanon_int).is_err());

    // Non-canonical key ordering: {"b": 1, "a": 1} instead of {"a": 1, "b": 1}.
    let bad_order = [0xa2, 0x61, b'b', 0x01, 0x61, b'a', 0x01];
    assert!(decode_offer_cbor(&bad_order).is_err());

    // Excess nesting depth (> 32 nested arrays).
    let mut deep = vec![0x81u8; 40];
    deep.push(0x00);
    assert!(decode_hello(&deep).is_err());

    // Presence frame exceeding 4 KiB is rejected on encode and decode.
    let huge_presence = PresencePayload {
        session: Uuid::from_u128(1),
        tick: 1,
        focus: "a".repeat(MAX_PRESENCE_FRAME_BYTES + 16),
        selection: None,
        ghost: None,
        viewport: None,
        following: None,
    };
    assert_eq!(
        maktab_protocol::collab::encode_presence(&huge_presence),
        Err(CollabError::BudgetExceeded)
    );
    assert_eq!(
        decode_presence(&vec![0u8; MAX_PRESENCE_FRAME_BYTES + 1]),
        Err(CollabError::BudgetExceeded)
    );

    // Unknown key in SNAPSHOT (e.g., an illicit bearer `url`) is strictly rejected.
    let snap = SnapshotPayload {
        checkpoint_id: Uuid::from_u128(1),
        at_lsn: 10,
        stamp: sample_stamp(),
        digest: Digest([0xaa; 32]),
        size: 128,
        manifest: Digest([0xbb; 32]),
        pending_digest: None,
    };
    let mut encoded = maktab_protocol::collab::encode_snapshot(&snap).unwrap();
    // Bump map count from 6 (0xa6) to 7 (0xa7) and append "url": "https://evil".
    assert_eq!(encoded[0], 0xa6);
    encoded[0] = 0xa7;
    encoded.extend_from_slice(&[0x63, b'u', b'r', b'l', 0x64, b'h', b't', b't', b'p']);
    assert!(decode_snapshot(&encoded).is_err());
}

#[test]
fn pair_sequencer_enforces_strict_offer_then_update_without_interleaving() {
    let doc = sample_doc();
    let raw = vec![1, 2, 3, 4, 5];
    let offer = OfferMetadata::from_parts(
        OperationId(Uuid::from_u128(9)),
        PeerId(7),
        sample_stamp(),
        b"{}".to_vec(),
        raw.len(),
        Digest(fake_sha256(&raw)),
        1,
    )
    .unwrap();

    // 1. Bare UPDATE without preceding OFFER is rejected.
    let mut seq = InboundSequencer::new(StreamDirection::ClientToServer);
    let bare_update = decode_frame(
        &encode_frame(doc, 2, 1, &FrameBody::Update(raw.clone())).unwrap(),
        Some(doc),
    )
    .unwrap();
    assert!(seq.accept(bare_update, fake_sha256).is_err());

    // 2. Client OFFER carrying server-only `lsn` or `actor` is rejected.
    let mut forged_offer = offer.clone();
    forged_offer.lsn = Some(1);
    let forged_frame = decode_frame(
        &encode_frame(doc, 2, 1, &FrameBody::Offer(forged_offer)).unwrap(),
        Some(doc),
    )
    .unwrap();
    assert!(seq.accept(forged_frame, fake_sha256).is_err());

    // 3. Interleaving a PING between OFFER (seq 1) and UPDATE (seq 2) is rejected.
    let offer_frame = decode_frame(
        &encode_frame(doc, 2, 1, &FrameBody::Offer(offer.clone())).unwrap(),
        Some(doc),
    )
    .unwrap();
    assert_eq!(
        seq.accept(offer_frame, fake_sha256).unwrap(),
        InboundEvent::OfferReserved { expected_seq: 2 }
    );
    let ping_frame = decode_frame(
        &encode_frame(doc, 2, 2, &FrameBody::Ping(PingPongPayload { nonce: 1 })).unwrap(),
        Some(doc),
    )
    .unwrap();
    assert!(seq.accept(ping_frame, fake_sha256).is_err());

    // 4. Clean OFFER + UPDATE with matching digest succeeds; digest mismatch fails.
    let mut seq2 = InboundSequencer::new(StreamDirection::ClientToServer);
    let mut out = OutboundSequencer::new();
    let (oseq, useq) = out.next_pair().unwrap();
    let f_offer = decode_frame(
        &encode_frame(doc, 2, oseq, &FrameBody::Offer(offer.clone())).unwrap(),
        Some(doc),
    )
    .unwrap();
    let f_update = decode_frame(
        &encode_frame(doc, 2, useq, &FrameBody::Update(raw.clone())).unwrap(),
        Some(doc),
    )
    .unwrap();
    assert_eq!(
        seq2.accept(f_offer, fake_sha256).unwrap(),
        InboundEvent::OfferReserved { expected_seq: useq }
    );
    let ready = seq2.accept(f_update, fake_sha256).unwrap();
    match ready {
        InboundEvent::PairReady(pair) => {
            assert_eq!(pair.offer_seq, oseq);
            assert_eq!(pair.update_seq, useq);
            assert_eq!(pair.raw, raw);
        }
        other => panic!("expected PairReady, got {other:?}"),
    }

    // 5. Digest mismatch on UPDATE is rejected before decode.
    let (oseq2, useq2) = out.next_pair().unwrap();
    let f_offer2 = decode_frame(
        &encode_frame(doc, 2, oseq2, &FrameBody::Offer(offer)).unwrap(),
        Some(doc),
    )
    .unwrap();
    let mut tampered = raw.clone();
    tampered[0] ^= 0xff;
    let f_bad_update = decode_frame(
        &encode_frame(doc, 2, useq2, &FrameBody::Update(tampered)).unwrap(),
        Some(doc),
    )
    .unwrap();
    seq2.accept(f_offer2, fake_sha256).unwrap();
    assert_eq!(
        seq2.accept(f_bad_update, fake_sha256),
        Err(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );

    // 6. Disconnect discards incomplete pair cleanly.
    seq2.reset_on_disconnect();
    assert!(!seq2.has_pending_offer());
}

#[test]
fn bilingual_sync_labels_errors_and_shortcuts_cover_en_and_ar() {
    assert_eq!(
        SyncStatusLabel::SavedOnDevice.text(Locale::En),
        "Saved on device"
    );
    assert_eq!(
        SyncStatusLabel::SavedOnDevice.text(Locale::Ar),
        "حُفظ على الجهاز"
    );
    assert_eq!(SyncStatusLabel::Synced.text(Locale::En), "Synced");
    assert_eq!(SyncStatusLabel::Synced.text(Locale::Ar), "تمت المزامنة");

    for label in SyncStatusLabel::ALL {
        assert!(!label.text(Locale::En).is_empty());
        assert!(label
            .text(Locale::Ar)
            .chars()
            .any(|c| ('\u{0600}'..='\u{06ff}').contains(&c)));
    }
    for code in WireErrorCode::ALL {
        assert_eq!(WireErrorCode::from_code(code.as_str()), Some(code));
        assert!(!code.message(Locale::En).is_empty());
        assert!(code
            .message(Locale::Ar)
            .chars()
            .any(|c| ('\u{0600}'..='\u{06ff}').contains(&c)));
    }
    for shortcut in SyncShortcut::ALL {
        assert!(!shortcut.label(Locale::En).is_empty());
        assert!(shortcut
            .label(Locale::Ar)
            .chars()
            .any(|c| ('\u{0600}'..='\u{06ff}').contains(&c)));
        assert!(!shortcut.keys_windows_linux().is_empty());
        assert!(!shortcut.keys_apple().is_empty());
    }
}
