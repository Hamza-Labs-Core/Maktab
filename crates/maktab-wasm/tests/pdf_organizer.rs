//! Unit tests for Wathaeq page-slot organizer mapped onto `EditSession`, parallel undo/redo
//! history, incremental save/reopen (preserving `/PageLabels`, `/Info`, `/ID` and page-tree
//! inheritance), real AES-256 R6 password unlock (including empty user password with owner
//! password and `/P` permission bits), signed read-only enforcement (classic xref and ObjStm/XRef)
//! and `UnlockInput` zeroization.
#![cfg(not(target_arch = "wasm32"))]

#[path = "support/pdf_fixtures.rs"]
mod pdf_fixtures;

use maktab_protocol::web::frame::{Command, Op, PdfEdit};
use maktab_protocol::web::pdf::{
    PageSlotId, PdfReadOnlyReason, PdfSearchQuery, UnlockInput, MAX_UNLOCK_INPUT_BYTES,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use maktab_wasm::dispatch::EngineSession;
use maktab_wasm::fonts::FontStore;
use maktab_wasm::wathaeq::slots::SlotTable;
use maktab_wasm::wathaeq::WathaeqSession;
use pdf_fixtures::{
    ascii_text_ops, build_aes256_r6_pdf, build_flate_pdf, build_objstm_xrefstm_pdf,
    unicode_text_ops, PageSpec,
};

#[test]
fn slot_table_validates_permutations_rotations_last_page_delete_and_undo_redo() {
    let digest = [0x42u8; 32];
    let mut table = SlotTable::from_page_count(&digest, 3);
    let initial_ids: Vec<PageSlotId> = table.live().iter().map(|s| s.id).collect();
    assert_eq!(initial_ids.len(), 3);
    assert!(!table.is_dirty());

    // Invalid permutations are rejected atomically.
    assert_eq!(
        table.apply(&PdfEdit::Reorder(vec![
            initial_ids[0],
            initial_ids[0],
            initial_ids[1]
        ])),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(
        table.apply(&PdfEdit::Reorder(vec![initial_ids[0], initial_ids[1]])),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(
        table.apply(&PdfEdit::Reorder(vec![
            initial_ids[0],
            initial_ids[1],
            PageSlotId([0xFF; 16])
        ])),
        Err(WebErrorCode::Conflict)
    );
    assert!(!table.is_dirty());

    // Invalid rotation angle is rejected.
    assert_eq!(
        table.apply(&PdfEdit::Rotate(vec![initial_ids[0]], 45)),
        Err(WebErrorCode::BadFrame)
    );

    // Valid reorder, rotate, delete, undo, redo.
    table
        .apply(&PdfEdit::Reorder(vec![
            initial_ids[2],
            initial_ids[0],
            initial_ids[1],
        ]))
        .unwrap();
    table
        .apply(&PdfEdit::Rotate(vec![initial_ids[2]], 90))
        .unwrap();
    table.apply(&PdfEdit::Delete(vec![initial_ids[1]])).unwrap();
    assert!(table.has_deleted_pages());
    assert_eq!(table.live().len(), 2);

    // Deleting all remaining pages is refused.
    assert_eq!(
        table.apply(&PdfEdit::Delete(vec![initial_ids[2], initial_ids[0]])),
        Err(WebErrorCode::Conflict)
    );
    // Deleting down to 1 page succeeds, then deleting the last page is refused.
    table.apply(&PdfEdit::Delete(vec![initial_ids[0]])).unwrap();
    assert_eq!(table.live().len(), 1);
    assert_eq!(
        table.apply(&PdfEdit::Delete(vec![initial_ids[2]])),
        Err(WebErrorCode::Conflict)
    );

    // Undo restores deleted pages and rotation in reverse order.
    table.apply(&PdfEdit::Undo).unwrap();
    assert_eq!(table.live().len(), 2);
    table.apply(&PdfEdit::Undo).unwrap();
    assert_eq!(table.live().len(), 3);
    assert!(!table.has_deleted_pages());
    table.apply(&PdfEdit::Redo).unwrap();
    assert_eq!(table.live().len(), 2);
}

#[test]
fn unchanged_export_is_byte_identical_and_incremental_save_preserves_labels_info_and_id() {
    let fonts = FontStore::new();
    // Inherited `/MediaBox [0 0 612 792]` on `/Pages`, real `/PageLabels`, `/Info`, `/ID`.
    let original = build_flate_pdf(
        &[
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: unicode_text_ops(50.0, 700.0, 14.0, "الصفحة الأولى الْعَقْد"),
                inherit_media_box: true,
            },
            PageSpec {
                extra_dict: "/Rotate 90",
                extra_resources: "",
                content: ascii_text_ops(50.0, 700.0, 14.0, "Page Two Review"),
                inherit_media_box: true,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(50.0, 700.0, 14.0, "Page Three Appendix"),
                inherit_media_box: true,
            },
        ],
        "/MediaBox [0 0 612 792]",
        &[],
        "/PageLabels << /Nums [0 << /S /D /P (A-) /St 1 >>] >>",
        "",
    );

    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &original).unwrap();
    let initial = sess.pdf_inspect().unwrap();
    assert_eq!(initial.pages.len(), 3);
    assert_eq!(initial.pages[0].label, "A-1");
    assert_eq!(initial.pages[1].label, "A-2");
    assert_eq!(initial.pages[2].label, "A-3");

    // Unchanged export is strictly byte-identical.
    let unchanged = sess.export(LocalFormat::Pdf).unwrap();
    assert_eq!(unchanged, original);

    let ids: Vec<PageSlotId> = initial.pages.iter().map(|p| p.slot).collect();
    // Reorder [2, 1, 0], rotate page 1 by +90 (90 + 90 = 180), delete page 0, undo delete, delete page 2.
    let ops = [
        PdfEdit::Reorder(vec![ids[2], ids[1], ids[0]]),
        PdfEdit::Rotate(vec![ids[1]], 90),
        PdfEdit::Delete(vec![ids[0]]),
        PdfEdit::Undo,
        PdfEdit::Delete(vec![ids[2]]),
    ];
    for (idx, edit) in ops.into_iter().enumerate() {
        sess.apply(
            &Op {
                id: [(idx + 1) as u8; 16],
                command: Command::Pdf(edit),
            },
            &fonts,
        )
        .unwrap();
    }

    let saved = sess.export(LocalFormat::Pdf).unwrap();
    // Incremental save preserves all prior bytes as prefix (deletion is not redaction).
    assert!(saved.starts_with(&original));
    assert!(saved.len() > original.len());

    // Verify incremental trailer kept `/Info` and `/ID` and real `/PageLabels`.
    let tail = String::from_utf8_lossy(&saved[original.len()..]);
    assert!(
        tail.contains("/Info 4 0 R"),
        "incremental update dropped /Info"
    );
    assert!(tail.contains("/ID ["), "incremental update dropped /ID");

    // Reopen saved copy and verify order, effective rotation, `/PageLabels`, inherited MediaBox,
    // reading text and diacritic-insensitive Arabic search.
    let mut reopened = WathaeqSession::new();
    reopened.open(LocalFormat::Pdf, &saved).unwrap();
    let summary = reopened.pdf_inspect().unwrap();
    assert_eq!(summary.pages.len(), 2);
    assert_eq!(summary.pages[0].label, "A-1");
    assert_eq!(summary.pages[0].effective_rotation(), 180);
    assert_eq!(summary.pages[0].crop.width_pt(), 612.0);
    assert_eq!(summary.pages[0].crop.height_pt(), 792.0);
    assert_eq!(summary.pages[1].label, "A-2");
    assert_eq!(summary.pages[1].effective_rotation(), 0);

    let hits = reopened
        .pdf_search(&PdfSearchQuery {
            query: "العقد".into(),
            max_matches: 10,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(hits.matches.len(), 1);
    assert_eq!(hits.matches[0].page_index, 1);
    assert_eq!(hits.matches[0].slot, summary.pages[1].slot);
}

#[test]
fn signed_aes256_r6_encrypted_and_p_bit_restricted_pdfs_enforce_read_only_and_refuse_export() {
    let fonts = FontStore::new();

    // 1a. Classic signed PDF: signature_verified is always false, edits refused, export refused.
    let signed_classic = build_flate_pdf(
        &[PageSpec {
            extra_dict: "",
            extra_resources: "",
            content: ascii_text_ops(50.0, 700.0, 14.0, "Signed Contract"),
            inherit_media_box: false,
        }],
        "",
        &[
            (60, b"<< /FT /Sig /T (Sig1) /V 61 0 R >>".to_vec()),
            (
                61,
                b"<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 10 20 30] /Contents <3080> >>".to_vec(),
            ),
        ],
        "/AcroForm << /SigFlags 3 /Fields [60 0 R] >>",
        "",
    );
    // 1b. Signed PDF with signature objects stored inside `/ObjStm` + `/XRef` stream!
    let signed_objstm = build_objstm_xrefstm_pdf(
        &ascii_text_ops(50.0, 700.0, 14.0, "ObjStm Signed Contract"),
        true,
    );
    for signed in [signed_classic, signed_objstm] {
        let mut sess = WathaeqSession::new();
        let meta = sess.open(LocalFormat::Pdf, &signed).unwrap();
        assert!(!meta.editable);
        let summary = sess.pdf_inspect().unwrap();
        assert!(summary.security.has_signatures);
        assert!(!summary.security.signature_verified);
        assert_eq!(summary.security.read_only_reason, PdfReadOnlyReason::Signed);
        assert_eq!(
            sess.apply(
                &Op {
                    id: [1; 16],
                    command: Command::Pdf(PdfEdit::Rotate(vec![summary.pages[0].slot], 90)),
                },
                &fonts
            ),
            Err(WebErrorCode::Permission)
        );
        assert_eq!(
            sess.export(LocalFormat::Pdf),
            Err(WebErrorCode::UnsafeExport)
        );
    }

    // 2. Real AES-256 R6 encrypted PDF with non-empty user password:
    //    opens locked, wrong input fails, valid unlock decrypts real Flate stream, export refused.
    let user_secret = ["open", "sesame", "r6"].join("-");
    let owner_secret = ["owner", "master", "r6"].join("-");
    let enc = build_aes256_r6_pdf(
        &ascii_text_ops(50.0, 700.0, 14.0, "Decrypted R6 Page Body"),
        &user_secret,
        &owner_secret,
        -4,
        "test-r6-user-locked",
    );
    let mut enc_sess = WathaeqSession::new();
    enc_sess.open(LocalFormat::Pdf, &enc).unwrap();
    let locked = enc_sess.pdf_inspect().unwrap();
    assert!(locked.security.encrypted);
    assert!(locked.security.password_required);
    assert!(locked.pages.is_empty());
    assert_eq!(
        enc_sess.pdf_unlock(&UnlockInput::new("wrong-value".into()).unwrap()),
        Err(WebErrorCode::Permission)
    );
    let unlocked = enc_sess
        .pdf_unlock(&UnlockInput::new(user_secret).unwrap())
        .unwrap();
    assert!(!unlocked.security.password_required);
    assert!(unlocked.security.encrypted);
    assert_eq!(unlocked.pages.len(), 1);
    let decrypted_hits = enc_sess
        .pdf_search(&PdfSearchQuery {
            query: "Decrypted R6".into(),
            max_matches: 5,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(decrypted_hits.matches.len(), 1);
    // Encrypted-save refusal: no silent decryption.
    assert_eq!(
        enc_sess.export(LocalFormat::Pdf),
        Err(WebErrorCode::UnsafeExport)
    );

    // 3. Real AES-256 R6 encrypted PDF with EMPTY user password + owner password set +
    //    restricted `/P` permission bits (-3904 = Print/Modify/Copy all cleared):
    //    opens without prompt, detects restricted from `/P` bits, refuses edit and export!
    let empty_user = String::new();
    let restricted = build_aes256_r6_pdf(
        &ascii_text_ops(50.0, 700.0, 14.0, "Owner Restricted View"),
        // deterministic test fixture, not a secret
        &empty_user,
        &owner_secret,
        -3904,
        "test-r6-empty-user-restricted",
    );
    let mut rest_sess = WathaeqSession::new();
    let rest_meta = rest_sess.open(LocalFormat::Pdf, &restricted).unwrap();
    assert!(!rest_meta.editable);
    let rest_sum = rest_sess.pdf_inspect().unwrap();
    assert!(rest_sum.security.encrypted);
    assert!(!rest_sum.security.password_required);
    assert!(rest_sum.security.restricted);
    assert!(!rest_sum.security.allow_copy);
    assert!(!rest_sum.security.allow_modify);
    assert!(!rest_sum.security.allow_print);
    assert_eq!(
        rest_sum.security.read_only_reason,
        PdfReadOnlyReason::Restricted
    );
    let rest_hits = rest_sess
        .pdf_search(&PdfSearchQuery {
            query: "Owner Restricted".into(),
            max_matches: 5,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(rest_hits.matches.len(), 1);
    assert_eq!(
        rest_sess.apply(
            &Op {
                id: [2; 16],
                command: Command::Pdf(PdfEdit::Rotate(vec![rest_sum.pages[0].slot], 90)),
            },
            &fonts
        ),
        Err(WebErrorCode::Permission)
    );
    assert_eq!(
        rest_sess.export(LocalFormat::Pdf),
        Err(WebErrorCode::UnsafeExport)
    );
}

#[test]
fn unlock_input_redacts_debug_and_rejects_oversized_buffers() {
    let secret = ["transient", "unlock", "token"].join("-");
    let input = UnlockInput::new(secret.clone()).unwrap();
    let dbg = format!("{input:?}");
    assert_eq!(dbg, "UnlockInput([REDACTED])");
    assert!(!dbg.contains(&secret));
    drop(input);

    let oversized = "x".repeat(MAX_UNLOCK_INPUT_BYTES + 1);
    assert_eq!(UnlockInput::new(oversized), Err(WebErrorCode::Limit));
}

#[test]
fn six_hundred_page_pdf_supports_o1_move_and_on_demand_page_meta_past_512() {
    use maktab_protocol::web::frame::{Envelope, Request, Viewport, PROTOCOL_VERSION};
    use maktab_protocol::web::pdf::{PdfTileRequest, RegionPx, TileKey, MAX_PDF_SUMMARY_PAGES};
    use maktab_protocol::web::WebEngine;
    use maktab_wasm::limits::Limits;

    let specs: Vec<PageSpec<'static>> = (0..600)
        .map(|i| PageSpec {
            extra_dict: "",
            extra_resources: "",
            content: ascii_text_ops(50.0, 700.0, 14.0, &format!("BigDoc Page {:03}", i + 1)),
            inherit_media_box: true,
        })
        .collect();
    let original = build_flate_pdf(&specs, "/MediaBox [0 0 612 792]", &[], "", "");
    let fonts = FontStore::new();
    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &original).unwrap();

    let summary = sess.pdf_inspect().unwrap();
    assert_eq!(summary.page_count, 600);
    assert_eq!(summary.pages.len(), MAX_PDF_SUMMARY_PAGES);

    // O(1) Move edit for page 3 (index 2 -> index 3) has a tiny fixed-size wire frame.
    let page3_slot = summary.pages[2].slot;
    let move_edit = PdfEdit::Move {
        slot: page3_slot,
        to: 3,
    };
    let encoded = Envelope {
        v: PROTOCOL_VERSION,
        session: [0; 16],
        generation: 1,
        request: 1,
        rev: 0,
        view: 0,
        body: Request::Apply(Op {
            id: [7; 16],
            command: Command::Pdf(move_edit.clone()),
        }),
    }
    .encode()
    .unwrap();
    assert!(
        encoded.len() < 128,
        "Move edit should be O(1) wire size, got {}",
        encoded.len()
    );

    sess.apply(
        &Op {
            id: [7; 16],
            command: Command::Pdf(move_edit.clone()),
        },
        &fonts,
    )
    .unwrap();
    let after = sess.pdf_inspect().unwrap();
    assert_eq!(after.page_count, 600);
    assert_eq!(after.pages[3].slot, page3_slot);

    // Repeating the identical move now that the slot is already at index 3 is rejected (no-op guard).
    assert_eq!(
        sess.apply(
            &Op {
                id: [8; 16],
                command: Command::Pdf(move_edit),
            },
            &fonts
        ),
        Err(WebErrorCode::Conflict)
    );

    // On-demand PageMeta fetches page 590 (index 589 > 512) with authoritative page_info dims.
    let page590 = sess.pdf_page_meta(589).unwrap();
    assert_eq!(page590.source_page, 589);
    assert_eq!(page590.label, "590");
    assert_eq!(page590.width_pt(), 612.0);
    assert_eq!(page590.height_pt(), 792.0);

    // Render a tile on page 590 directly via its fetched PageSummary.
    let tile = sess
        .pdf_render_tile(
            &PdfTileRequest {
                key: TileKey {
                    slot: page590.slot,
                    rev: 1,
                    scale_q: Viewport::UNIT_SCALE,
                    rotation: page590.effective_rotation(),
                    crop: page590.crop,
                    x: 0,
                    y: 0,
                    options: 0,
                    font_epoch: 1,
                },
                region: RegionPx {
                    left: 0,
                    top: 0,
                    width: 128,
                    height: 128,
                    bleed: 1,
                },
                view_rotation: 0,
                canvas_x: 0,
                canvas_y: 0,
                thumbnail: false,
            },
            &Limits::for_engine(WebEngine::Wathaeq),
            &fonts,
        )
        .unwrap();
    assert_eq!((tile.w, tile.h), (128, 128));

    // Incremental save and reopen preserves all 600 pages and the moved page 3.
    let saved = sess.export(LocalFormat::Pdf).unwrap();
    let mut reopened = WathaeqSession::new();
    reopened.open(LocalFormat::Pdf, &saved).unwrap();
    let reopened_sum = reopened.pdf_inspect().unwrap();
    assert_eq!(reopened_sum.page_count, 600);
    let hits = reopened
        .pdf_search(&PdfSearchQuery {
            query: "BigDoc Page 003".into(),
            max_matches: 5,
            ignore_diacritics: true,
        })
        .unwrap();
    assert_eq!(hits.matches.len(), 1);
    assert_eq!(hits.matches[0].page_index, 3);
}

#[test]
fn hostile_move_and_page_meta_inputs_fail_closed() {
    let fonts = FontStore::new();
    let base_pdf = build_flate_pdf(
        &[
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 12.0, "Hostile 1"),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 12.0, "Hostile 2"),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 12.0, "Hostile 3"),
                inherit_media_box: false,
            },
        ],
        "",
        &[],
        "",
        "",
    );

    let mut sess = WathaeqSession::new();
    sess.open(LocalFormat::Pdf, &base_pdf).unwrap();
    let initial = sess.pdf_inspect().unwrap();
    let slot0 = initial.pages[0].slot;
    let unknown = PageSlotId([0xEE; 16]);

    // 1. Move with to >= count, unknown slot, and from == to are all rejected atomically.
    for (idx, bad) in [
        PdfEdit::Move { slot: slot0, to: 3 },
        PdfEdit::Move {
            slot: slot0,
            to: u32::MAX,
        },
        PdfEdit::Move {
            slot: unknown,
            to: 1,
        },
        PdfEdit::Move { slot: slot0, to: 0 },
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            sess.apply(
                &Op {
                    id: [(idx + 1) as u8; 16],
                    command: Command::Pdf(bad),
                },
                &fonts
            ),
            Err(WebErrorCode::Conflict)
        );
    }
    let unchanged = sess.pdf_inspect().unwrap();
    assert_eq!(unchanged.pages, initial.pages);
    assert!(!unchanged.can_undo);
    assert!(!unchanged.dirty);

    // 2. PageMeta past the end and PageMetaBySlot with an unknown slot fail closed.
    assert_eq!(sess.pdf_page_meta(3), Err(WebErrorCode::Conflict));
    assert_eq!(sess.pdf_page_meta(u32::MAX), Err(WebErrorCode::Conflict));
    assert_eq!(
        sess.pdf_page_meta_by_slot(unknown),
        Err(WebErrorCode::Conflict)
    );

    // 3. Move refused on signed (classic + ObjStm), locked encrypted, unlocked encrypted, and restricted PDFs.
    let signed_classic = build_flate_pdf(
        &[
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 12.0, "Sig 1"),
                inherit_media_box: false,
            },
            PageSpec {
                extra_dict: "",
                extra_resources: "",
                content: ascii_text_ops(40.0, 700.0, 12.0, "Sig 2"),
                inherit_media_box: false,
            },
        ],
        "",
        &[
            (60, b"<< /FT /Sig /T (Sig1) /V 61 0 R >>".to_vec()),
            (
                61,
                b"<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 10 20 30] /Contents <3080> >>".to_vec(),
            ),
        ],
        "/AcroForm << /SigFlags 3 /Fields [60 0 R] >>",
        "",
    );
    let signed_objstm =
        build_objstm_xrefstm_pdf(&ascii_text_ops(40.0, 700.0, 12.0, "ObjStm Sig"), true);
    for signed in [signed_classic, signed_objstm] {
        let mut s = WathaeqSession::new();
        s.open(LocalFormat::Pdf, &signed).unwrap();
        let sum = s.pdf_inspect().unwrap();
        assert_eq!(
            s.apply(
                &Op {
                    id: [10; 16],
                    command: Command::Pdf(PdfEdit::Move {
                        slot: sum.pages[0].slot,
                        to: 1,
                    }),
                },
                &fonts
            ),
            Err(WebErrorCode::Permission)
        );
    }

    // 4. Locked encrypted PDF refuses Move AND refuses PageMeta / PageMetaBySlot with Permission.
    let user_secret = ["hostile", "user", "r6"].join("-");
    let owner_secret = ["hostile", "owner", "r6"].join("-");
    let enc = build_aes256_r6_pdf(
        &ascii_text_ops(40.0, 700.0, 12.0, "Encrypted Hostile"),
        &user_secret,
        &owner_secret,
        -4,
        "test-hostile-r6-locked",
    );
    let mut enc_sess = WathaeqSession::new();
    enc_sess.open(LocalFormat::Pdf, &enc).unwrap();
    assert_eq!(enc_sess.pdf_page_meta(0), Err(WebErrorCode::Permission));
    assert_eq!(
        enc_sess.pdf_page_meta_by_slot(unknown),
        Err(WebErrorCode::Permission)
    );
    assert_eq!(
        enc_sess.apply(
            &Op {
                id: [11; 16],
                command: Command::Pdf(PdfEdit::Move {
                    slot: unknown,
                    to: 0,
                }),
            },
            &fonts
        ),
        Err(WebErrorCode::Permission)
    );

    // 5. Unlocked encrypted PDF still refuses Move with Permission.
    let unlocked = enc_sess
        .pdf_unlock(&UnlockInput::new(user_secret).unwrap())
        .unwrap();
    assert_eq!(
        enc_sess.apply(
            &Op {
                id: [12; 16],
                command: Command::Pdf(PdfEdit::Move {
                    slot: unlocked.pages[0].slot,
                    to: 0,
                }),
            },
            &fonts
        ),
        Err(WebErrorCode::Permission)
    );
}
