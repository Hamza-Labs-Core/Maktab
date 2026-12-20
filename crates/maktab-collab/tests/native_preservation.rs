//! S05-01 TDD golden, chaos, and fuzz tests for the 4-part preservation manifest.

use maktab_collab::preservation::fuzz_entry;
use maktab_collab::preservation::inventory::{inventory_source, SandboxBudgets};
use maktab_collab::preservation::manifest::{manifest_digest, validate_manifest};
use maktab_collab::preservation::projection::{
    build_export, export_derivative, plan_export, ProjectionRequest,
};
use maktab_collab::preservation::verify::{verify_export, VerifiedExport};
use maktab_collab::preservation::zip_sandbox::{build_zip_archive, read_zip_archive};
use maktab_collab::semantic::{SemanticDoc, SemanticNode};
use maktab_protocol::collab::{
    BlobId, BlockReasonCode, Codec, CollabError, Digest, ExportPlan, NativeKind, NativeRef,
    PartPolicy, SourceSpan,
};
use maktab_protocol::native::Locale;
use maktab_protocol::DocumentId;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

fn sha256(bytes: &[u8]) -> Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    Digest(h.finalize().into())
}

fn docx_fixture() -> Vec<u8> {
    build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension="xml" ContentType="application/xml"/></Types>"#.as_slice(),
        ),
        (
            "_rels/.rels",
            br#"<Relationships><Relationship Id="rId1" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            br#"<Relationships><Relationship Id="rId2" Target="customXml/item1.xml"/></Relationships>"#,
        ),
        (
            "word/document.xml",
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Contract clause</w:t></w:r><w:ins w:id="1" w:author="Omar"><w:r><w:t> reviewed</w:t></w:r></w:ins></w:p></w:body></w:document>"#,
        ),
        (
            "word/customXml/item1.xml",
            br#"<custom:meta xmlns:custom="urn:example:opaque">DO-NOT-TOUCH</custom:meta>"#,
        ),
    ])
    .expect("build docx fixture")
}

fn xlsx_fixture() -> Vec<u8> {
    build_zip_archive(&[
        ("[Content_Types].xml", br#"<Types/>"#.as_slice()),
        (
            "_rels/.rels",
            br#"<Relationships><Relationship Id="rId1" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<workbook><sheets><sheet name="Budget" sheetId="1"/></sheets><extLst><ext uri="{opaque-ext}"/></extLst></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<worksheet><sheetData><row r="1"><c r="A1"><v>100</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "xl/metadata.xml",
            br#"<metadata><futureMetadata name="XLDAPR"/></metadata>"#,
        ),
    ])
    .expect("build xlsx fixture")
}

fn pptx_fixture() -> Vec<u8> {
    build_zip_archive(&[
        ("[Content_Types].xml", br#"<Types/>"#.as_slice()),
        (
            "ppt/presentation.xml",
            br#"<p:presentation><p:sldIdLst/></p:presentation>"#.as_slice(),
        ),
        (
            "ppt/slides/slide1.xml",
            br#"<p:sld><p:cSld><p:spTree><p:sp><a:t>Editable Title</a:t></p:sp></p:spTree></p:cSld></p:sld>"#,
        ),
        (
            "ppt/slides/slide2.xml",
            br#"<p:sld maktab:rasterFallback="true"><p:cSld><p:pic/></p:cSld></p:sld>"#,
        ),
        ("ppt/media/image1.png", b"\x89PNG\r\n\x1a\nFAKEPNG"),
    ])
    .expect("build pptx fixture")
}

fn diagram_xml_fixture() -> Vec<u8> {
    build_zip_archive(&[
        (
            "diagram/pages.xml",
            br#"<mxfile><diagram id="p1"><mxGraphModel><root><mxCell id="1" value="Gateway"/></root></mxGraphModel></diagram></mxfile>"#.as_slice(),
        ),
        (
            "diagram/extensions/vendor.xml",
            br#"<ext:custom xmlns:ext="urn:vendor:ext">opaque-diagram-ext</ext:custom>"#,
        ),
    ])
    .expect("build diagram fixture")
}

fn signed_pdf_fixture() -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.7\n");
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Count 1 >>\nendobj\n");
    pdf.extend_from_slice(b"xref\n0 3\n0000000000 65535 f \ntrailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n9\n%%EOF\n");
    pdf.extend_from_slice(
        b"3 0 obj\n<< /Type /Sig /Filter /Adobe.PPKLite /ByteRange [0 100 200 50] /DocMDP << /P 2 >> >>\nendobj\n",
    );
    pdf.extend_from_slice(b"startxref\n180\n%%EOF\n");
    pdf
}

fn baseline_doc_from_manifest(
    manifest: &maktab_protocol::collab::Manifest,
    entries: &BTreeMap<String, Vec<u8>>,
) -> SemanticDoc {
    let mut doc = SemanticDoc::default();
    for part in &manifest.parts {
        if let Some(id) = manifest.native_ids.get_entity(&part.key) {
            let mut attrs = BTreeMap::new();
            attrs.insert(String::from("policy"), format!("{:?}", part.policy));
            doc.nodes.insert(
                id,
                SemanticNode {
                    id,
                    parent: None,
                    order: doc.nodes.len() as u32,
                    node_kind: String::from("native_part"),
                    attrs,
                },
            );
            if part.policy == PartPolicy::Editable {
                if let Some(raw) = entries.get(part.key.as_str()) {
                    if let Ok(s) = std::str::from_utf8(raw) {
                        doc.set_plain_text(id, s);
                    }
                }
            }
        }
    }
    doc
}

#[test]
fn all_five_clean_file_families_export_byte_identically() {
    let fixtures: [(NativeKind, Vec<u8>); 5] = [
        (NativeKind::Docx, docx_fixture()),
        (NativeKind::Xlsx, xlsx_fixture()),
        (NativeKind::Pptx, pptx_fixture()),
        (NativeKind::DiagramXml, diagram_xml_fixture()),
        (NativeKind::Pdf, signed_pdf_fixture()),
    ];

    for (idx, (kind, bytes)) in fixtures.into_iter().enumerate() {
        let doc_id = DocumentId(Uuid::from_u128(0x5500 + idx as u128));
        let blob_id = BlobId(Uuid::from_u128(0xBB00 + idx as u128));
        let inv = inventory_source(doc_id, blob_id, kind, &bytes, SandboxBudgets::default())
            .expect("inventory clean fixture");
        validate_manifest(&inv.manifest, bytes.len() as u64).expect("valid manifest");
        assert_eq!(inv.manifest.source.sha256, sha256(&bytes));

        let baseline = inv.baseline_doc.clone();
        let mut edited_then_undone = baseline.clone();
        // Edit and undo back to exact baseline semantics (with ignored private metadata).
        edited_then_undone
            .private_views
            .insert(String::from("zoom"), String::from("125%"));

        let req = ProjectionRequest {
            source_bytes: &bytes,
            manifest: &inv.manifest,
            baseline_doc: &baseline,
            current_doc: &edited_then_undone,
            codec: Codec::LoroV1,
            schema: 1,
            epoch: 1,
        };
        let plan = plan_export(&req).expect("plan clean export");
        assert_eq!(
            plan,
            ExportPlan::Original(blob_id),
            "{kind:?} clean/undo-to-clean must route to Original"
        );
        let output = build_export(&req, &plan).expect("build original export");
        assert_eq!(
            output, bytes,
            "{kind:?} clean export must be byte-identical"
        );
        let verified = verify_export(&req, &plan, &output).expect("verify clean export");
        assert_eq!(
            verified,
            VerifiedExport::Original {
                bytes: bytes.len() as u64
            }
        );
    }
}

#[test]
fn safe_part_patch_preserves_untouched_digests_and_reopens_cleanly() {
    let bytes = pptx_fixture();
    let doc_id = DocumentId(Uuid::from_u128(0x5601));
    let blob_id = BlobId(Uuid::from_u128(0xBB01));
    let inv = inventory_source(
        doc_id,
        blob_id,
        NativeKind::Pptx,
        &bytes,
        SandboxBudgets::default(),
    )
    .unwrap();

    // Mutate ONLY editable slide1.xml; slide2.xml (raster fallback) & image1.png stay untouched.
    let slide1_ref = NativeRef::new("ppt/slides/slide1.xml");
    let slide1_id = inv.manifest.native_ids.get_entity(&slide1_ref).unwrap();
    let mut current = inv.baseline_doc.clone();
    current.set_plain_text(
        slide1_id,
        r#"<p:sld><p:cSld><p:spTree><p:sp><a:t>Updated Title عربي</a:t></p:sp></p:spTree></p:cSld></p:sld>"#,
    );

    let req = ProjectionRequest {
        source_bytes: &bytes,
        manifest: &inv.manifest,
        baseline_doc: &inv.baseline_doc,
        current_doc: &current,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    let plan = plan_export(&req).expect("plan patch");
    assert_eq!(plan, ExportPlan::Patch(vec![slide1_ref.clone()]));
    let patched = build_export(&req, &plan).expect("build patch");
    assert_ne!(patched, bytes);

    // Independent reopen verification checks untouched digests & intended semantics.
    let verified = verify_export(&req, &plan, &patched).expect("verify patched pptx");
    assert_eq!(verified, VerifiedExport::Patched { changed_parts: 1 });

    // Explicitly verify untouched protected slide2 and image1 PNG are byte-for-byte identical.
    let orig_entries = read_zip_archive(&bytes, SandboxBudgets::default()).unwrap();
    let new_entries = read_zip_archive(&patched, SandboxBudgets::default()).unwrap();
    assert_eq!(
        sha256(&orig_entries["ppt/slides/slide2.xml"]),
        sha256(&new_entries["ppt/slides/slide2.xml"])
    );
    assert_eq!(
        sha256(&orig_entries["ppt/media/image1.png"]),
        sha256(&new_entries["ppt/media/image1.png"])
    );
}

#[test]
fn modifying_protected_raster_or_signed_pdf_or_opaque_dep_is_blocked_with_bilingual_reason() {
    // 1. PPTX rasterized fallback slide is protected.
    let pptx = pptx_fixture();
    let inv_pptx = inventory_source(
        DocumentId(Uuid::from_u128(0x5701)),
        BlobId(Uuid::from_u128(0xBC01)),
        NativeKind::Pptx,
        &pptx,
        SandboxBudgets::default(),
    )
    .unwrap();
    let slide2_id = inv_pptx
        .manifest
        .native_ids
        .get_entity(&NativeRef::new("ppt/slides/slide2.xml"))
        .unwrap();
    let mut bad_pptx = inv_pptx.baseline_doc.clone();
    bad_pptx.set_plain_text(slide2_id, "<p:sld>flattened</p:sld>");

    let req = ProjectionRequest {
        source_bytes: &pptx,
        manifest: &inv_pptx.manifest,
        baseline_doc: &inv_pptx.baseline_doc,
        current_doc: &bad_pptx,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    let plan = plan_export(&req).unwrap();
    let ExportPlan::Blocked(reasons) = &plan else {
        panic!("modifying raster fallback must be blocked, got {plan:?}");
    };
    assert!(reasons
        .iter()
        .any(|r| r.code == BlockReasonCode::RasterFallbackProtected));
    assert!(reasons[0].label(Locale::En).is_ascii());
    assert!(reasons[0]
        .label(Locale::Ar)
        .chars()
        .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)));
    assert!(matches!(
        build_export(&req, &plan),
        Err(CollabError::UnsafeProjection { .. })
    ));

    // Caller may explicitly request a separate derivative with a bilingual loss report.
    let deriv = export_derivative(&req, reasons).expect("explicit derivative");
    assert!(!deriv.loss_report_en.is_empty());
    assert!(deriv
        .loss_report_ar
        .chars()
        .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)));
    assert_ne!(deriv.derivative_blob_id, inv_pptx.manifest.source.blob);

    // 2. Signed PDF modification is blocked.
    let pdf = signed_pdf_fixture();
    let inv_pdf = inventory_source(
        DocumentId(Uuid::from_u128(0x5702)),
        BlobId(Uuid::from_u128(0xBC02)),
        NativeKind::Pdf,
        &pdf,
        SandboxBudgets::default(),
    )
    .unwrap();
    let pdf_root = *inv_pdf.manifest.native_ids.entries.values().next().unwrap();
    let mut bad_pdf = inv_pdf.baseline_doc.clone();
    bad_pdf.set_plain_text(pdf_root, "tampered");
    let pdf_req = ProjectionRequest {
        source_bytes: &pdf,
        manifest: &inv_pdf.manifest,
        baseline_doc: &inv_pdf.baseline_doc,
        current_doc: &bad_pdf,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    let ExportPlan::Blocked(pdf_reasons) = plan_export(&pdf_req).unwrap() else {
        panic!("signed PDF edit must be blocked");
    };
    assert!(pdf_reasons
        .iter()
        .any(|r| r.code == BlockReasonCode::SignedPdfModificationBlocked));

    // 3. DOCX opaque dependency (word/customXml/item1.xml) blocked when touched.
    let docx = docx_fixture();
    let inv_docx = inventory_source(
        DocumentId(Uuid::from_u128(0x5703)),
        BlobId(Uuid::from_u128(0xBC03)),
        NativeKind::Docx,
        &docx,
        SandboxBudgets::default(),
    )
    .unwrap();
    let custom_id = inv_docx
        .manifest
        .native_ids
        .get_entity(&NativeRef::new("word/customXml/item1.xml"))
        .unwrap();
    let mut bad_docx = inv_docx.baseline_doc.clone();
    bad_docx.set_plain_text(custom_id, "<custom:meta>altered</custom:meta>");
    let docx_req = ProjectionRequest {
        source_bytes: &docx,
        manifest: &inv_docx.manifest,
        baseline_doc: &inv_docx.baseline_doc,
        current_doc: &bad_docx,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    assert!(matches!(
        plan_export(&docx_req).unwrap(),
        ExportPlan::Blocked(_)
    ));
}

#[test]
fn invalid_manifest_spans_cycles_missing_source_and_fuzz_inputs_fail_closed() {
    let docx = docx_fixture();
    let inv = inventory_source(
        DocumentId(Uuid::from_u128(0x5801)),
        BlobId(Uuid::from_u128(0xBD01)),
        NativeKind::Docx,
        &docx,
        SandboxBudgets::default(),
    )
    .unwrap();
    let _ = manifest_digest(&inv.manifest);

    // 1. Out-of-bounds span rejected.
    let mut bad_span = inv.manifest.clone();
    bad_span.parts[0].spans.push(SourceSpan {
        offset: (docx.len() as u64) + 100,
        len: 10,
    });
    assert!(validate_manifest(&bad_span, docx.len() as u64).is_err());

    // 2. Overlapping ambiguous spans rejected.
    let mut overlap = inv.manifest.clone();
    overlap.parts[0].spans = vec![
        SourceSpan { offset: 0, len: 10 },
        SourceSpan { offset: 5, len: 10 },
    ];
    assert!(validate_manifest(&overlap, docx.len() as u64).is_err());

    // 3. Cyclic dependency graph rejected.
    let mut cyclic = inv.manifest.clone();
    let k0 = cyclic.parts[0].key.clone();
    let k1 = cyclic.parts[1].key.clone();
    cyclic.parts[0].deps.push(k1.clone());
    cyclic.parts[1].deps.push(k0.clone());
    assert!(validate_manifest(&cyclic, docx.len() as u64).is_err());

    // 4. Missing/corrupt source bytes rejected cleanly.
    let req_corrupt = ProjectionRequest {
        source_bytes: b"wrong bytes",
        manifest: &inv.manifest,
        baseline_doc: &inv.baseline_doc,
        current_doc: &inv.baseline_doc,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    assert!(matches!(
        plan_export(&req_corrupt),
        Err(CollabError::UnsafeProjection { .. })
    ));

    // 5. Empty source bytes treated as MissingSource.
    let req_missing = ProjectionRequest {
        source_bytes: &[],
        manifest: &inv.manifest,
        baseline_doc: &inv.baseline_doc,
        current_doc: &inv.baseline_doc,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    assert_eq!(plan_export(&req_missing), Err(CollabError::MissingSource));

    // 6. Zip expansion budget overrun rejected.
    let big_payload = vec![b'A'; 64 * 1024];
    let zip = build_zip_archive(&[("word/document.xml", big_payload.as_slice())]).unwrap();
    let tight = SandboxBudgets {
        max_uncompressed_bytes: 1024,
        ..SandboxBudgets::default()
    };
    assert_eq!(
        read_zip_archive(&zip, tight),
        Err(CollabError::BudgetExceeded)
    );

    // 7. Deterministic fuzz corpus never panics or allocates unboundedly.
    let mut state = 0x5051_u64;
    for len in [0usize, 1, 4, 16, 36, 64, 256, 1024] {
        let mut buf = vec![0u8; len];
        for byte in &mut buf {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            *byte = (state >> 56) as u8;
        }
        fuzz_entry(&buf);
    }
    // Also exercise helper so baseline_doc_from_manifest stays clean.
    let entries = read_zip_archive(&docx, SandboxBudgets::default()).unwrap();
    let _ = baseline_doc_from_manifest(&inv.manifest, &entries);
}
