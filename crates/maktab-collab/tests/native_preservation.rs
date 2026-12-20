//! S05-01 TDD golden, chaos, and fuzz tests for the 4-part preservation manifest.

use maktab_collab::preservation::fuzz_entry;
use maktab_collab::preservation::inventory::{inventory_source, SandboxBudgets};
use maktab_collab::preservation::manifest::{manifest_digest, validate_manifest};
use maktab_collab::preservation::projection::{
    build_export, export_derivative, plan_export, ProjectionRequest,
};
use maktab_collab::preservation::verify::{verify_export, VerifiedExport};
use maktab_collab::preservation::zip_sandbox::{build_zip_archive, read_zip_archive};
use maktab_protocol::collab::{
    BlobId, BlockReasonCode, Codec, CollabError, Digest, ExportPlan, NativeKind, NativeRef,
    SourceSpan,
};
use maktab_protocol::native::Locale;
use maktab_protocol::DocumentId;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

const FULL_CONTENT_TYPES: &[u8] = br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="png" ContentType="image/png"/></Types>"#;

fn sha256(bytes: &[u8]) -> Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    Digest(h.finalize().into())
}

fn docx_fixture() -> Vec<u8> {
    build_zip_archive(&[
        ("[Content_Types].xml", FULL_CONTENT_TYPES),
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
        ("[Content_Types].xml", FULL_CONTENT_TYPES),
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
        ("[Content_Types].xml", FULL_CONTENT_TYPES),
        (
            "_rels/.rels",
            br#"<Relationships><Relationship Id="rId1" Target="ppt/presentation.xml"/></Relationships>"#,
        ),
        (
            "ppt/presentation.xml",
            br#"<p:presentation><p:sldIdLst/></p:presentation>"#,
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
        edited_then_undone
            .private_views
            .insert(String::from("zoom"), String::from("125%"));

        let req = ProjectionRequest {
            doc_id,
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
fn safe_part_patch_re_inventories_validates_xml_rels_content_types_and_preserves_digests() {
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

    let slide1_ref = NativeRef::new("ppt/slides/slide1.xml");
    let slide1_id = inv.manifest.native_ids.get_entity(&slide1_ref).unwrap();
    let mut current = inv.baseline_doc.clone();
    current.set_plain_text(
        slide1_id,
        r#"<p:sld><p:cSld><p:spTree><p:sp><a:t>Updated Title عربي</a:t></p:sp></p:spTree></p:cSld></p:sld>"#,
    );

    let req = ProjectionRequest {
        doc_id,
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

    // Independent re-inventory + XML + .rels + [Content_Types].xml verification passes.
    let verified = verify_export(&req, &plan, &patched).expect("verify patched pptx");
    assert_eq!(verified, VerifiedExport::Patched { changed_parts: 1 });

    // Untouched protected slide2 and image1 PNG are byte-for-byte identical.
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

    // Malformed XML in a patched part MUST be rejected by verify_export!
    let mut malformed = inv.baseline_doc.clone();
    malformed.set_plain_text(slide1_id, "<p:sld><unclosed></p:sld>");
    let bad_xml_req = ProjectionRequest {
        doc_id,
        source_bytes: &bytes,
        manifest: &inv.manifest,
        baseline_doc: &inv.baseline_doc,
        current_doc: &malformed,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    let bad_plan = plan_export(&bad_xml_req).unwrap();
    let bad_bytes = build_export(&bad_xml_req, &bad_plan).unwrap();
    assert!(
        matches!(
            verify_export(&bad_xml_req, &bad_plan, &bad_bytes),
            Err(CollabError::UnsafeProjection { .. })
        ),
        "malformed XML in patched part must be blocked by independent verification"
    );
}

#[test]
fn verify_blocks_dangling_rels_and_undeclared_content_types() {
    let doc_id = DocumentId(Uuid::from_u128(0x5650));
    let blob_id = BlobId(Uuid::from_u128(0xBB50));

    // 1. Archive with a dangling `.rels` Target fails verification on patch.
    let broken_rels = build_zip_archive(&[
        ("[Content_Types].xml", FULL_CONTENT_TYPES),
        (
            "_rels/.rels",
            br#"<Relationships><Relationship Id="rId1" Target="word/missing.xml"/></Relationships>"#,
        ),
        ("word/document.xml", br#"<w:document><w:body/></w:document>"#),
    ])
    .unwrap();
    let inv = inventory_source(
        doc_id,
        blob_id,
        NativeKind::Docx,
        &broken_rels,
        SandboxBudgets::default(),
    )
    .unwrap();
    let doc_entity = inv
        .manifest
        .native_ids
        .get_entity(&NativeRef::new("word/document.xml"))
        .unwrap();
    let mut current = inv.baseline_doc.clone();
    current.set_plain_text(
        doc_entity,
        "<w:document><w:body><w:p/></w:body></w:document>",
    );
    let req = ProjectionRequest {
        doc_id,
        source_bytes: &broken_rels,
        manifest: &inv.manifest,
        baseline_doc: &inv.baseline_doc,
        current_doc: &current,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    let plan = plan_export(&req).unwrap();
    let patched = build_export(&req, &plan).unwrap();
    assert!(matches!(
        verify_export(&req, &plan, &patched),
        Err(CollabError::UnsafeProjection { .. })
    ));

    // 2. Archive with a part undeclared in `[Content_Types].xml` fails verification on patch.
    let missing_ct = build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension="rels" ContentType="application/xml"/></Types>"#
                .as_slice(),
        ),
        (
            "word/document.xml",
            br#"<w:document><w:body/></w:document>"#,
        ),
    ])
    .unwrap();
    let inv2 = inventory_source(
        doc_id,
        blob_id,
        NativeKind::Docx,
        &missing_ct,
        SandboxBudgets::default(),
    )
    .unwrap();
    let doc_entity2 = inv2
        .manifest
        .native_ids
        .get_entity(&NativeRef::new("word/document.xml"))
        .unwrap();
    let mut current2 = inv2.baseline_doc.clone();
    current2.set_plain_text(
        doc_entity2,
        "<w:document><w:body><w:p/></w:body></w:document>",
    );
    let req2 = ProjectionRequest {
        doc_id,
        source_bytes: &missing_ct,
        manifest: &inv2.manifest,
        baseline_doc: &inv2.baseline_doc,
        current_doc: &current2,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    let plan2 = plan_export(&req2).unwrap();
    let patched2 = build_export(&req2, &plan2).unwrap();
    assert!(matches!(
        verify_export(&req2, &plan2, &patched2),
        Err(CollabError::UnsafeProjection { .. })
    ));
}

#[test]
fn modifying_protected_raster_or_signed_pdf_or_opaque_dep_is_blocked_with_bilingual_reason() {
    let doc_id_pptx = DocumentId(Uuid::from_u128(0x5701));
    let pptx = pptx_fixture();
    let inv_pptx = inventory_source(
        doc_id_pptx,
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
        doc_id: doc_id_pptx,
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

    let deriv = export_derivative(&req, reasons).expect("explicit derivative");
    assert!(!deriv.loss_report_en.is_empty());
    assert!(deriv
        .loss_report_ar
        .chars()
        .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)));
    assert_ne!(deriv.derivative_blob_id, inv_pptx.manifest.source.blob);

    let doc_id_pdf = DocumentId(Uuid::from_u128(0x5702));
    let pdf = signed_pdf_fixture();
    let inv_pdf = inventory_source(
        doc_id_pdf,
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
        doc_id: doc_id_pdf,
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

    let doc_id_docx = DocumentId(Uuid::from_u128(0x5703));
    let docx = docx_fixture();
    let inv_docx = inventory_source(
        doc_id_docx,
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
        doc_id: doc_id_docx,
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
fn invalid_manifest_spans_cycles_pdf_cap_zip_name_mismatch_and_fuzz_fail_closed() {
    let doc_id = DocumentId(Uuid::from_u128(0x5801));
    let docx = docx_fixture();
    let inv = inventory_source(
        doc_id,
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
    cyclic.parts[0].deps.push(k1);
    cyclic.parts[1].deps.push(k0);
    assert!(validate_manifest(&cyclic, docx.len() as u64).is_err());

    // 4. Corrupt source bytes rejected cleanly.
    let req_corrupt = ProjectionRequest {
        doc_id,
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
        doc_id,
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

    // 7. ZIP local vs central header filename mismatch rejected.
    let mut tampered_zip = build_zip_archive(&[("word/a.xml", b"<a/>".as_slice())]).unwrap();
    // Flip local header filename 'a' -> 'b' (local filename starts at byte 30).
    assert_eq!(&tampered_zip[30..40], b"word/a.xml");
    tampered_zip[35] = b'b';
    assert!(read_zip_archive(&tampered_zip, SandboxBudgets::default()).is_err());

    // 8. PDF `%%EOF` revision count cap returns BudgetExceeded.
    let mut many_revs = Vec::from(b"%PDF-1.7\n".as_slice());
    for _ in 0..10 {
        many_revs.extend_from_slice(b"%%EOF\n");
    }
    let pdf_cap = SandboxBudgets {
        max_pdf_revisions: 5,
        ..SandboxBudgets::default()
    };
    assert_eq!(
        inventory_source(
            doc_id,
            BlobId(Uuid::from_u128(0xBD02)),
            NativeKind::Pdf,
            &many_revs,
            pdf_cap,
        )
        .err(),
        Some(CollabError::BudgetExceeded)
    );

    // 9. Deterministic fuzz corpus never panics or allocates unboundedly.
    let mut state = 0x5051_u64;
    for len in [0usize, 1, 4, 16, 36, 64, 256, 1024] {
        let mut buf = vec![0u8; len];
        for byte in &mut buf {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            *byte = (state >> 56) as u8;
        }
        fuzz_entry(&buf);
    }
}

#[test]
fn xml_well_formedness_and_opc_part_normalization_handle_entities_quotes_and_percent_encoding() {
    use maktab_collab::preservation::verify::validate_xml_well_formed;
    use maktab_protocol::collab::NativeRef;

    let part = NativeRef::new("word/document.xml");

    // 1. Literal `>` in character data is valid XML 1.0, while `]]>` in text is illegal.
    assert!(validate_xml_well_formed(b"<root>a > b &amp; &#65; &#x20;</root>", &part).is_ok());
    assert!(validate_xml_well_formed(b"<root>bad ]]> text</root>", &part).is_err());

    // 2. Entity validation: bare `&`, unknown entity, and NUL char ref rejected in text & attrs.
    assert!(validate_xml_well_formed(b"<root>a & b</root>", &part).is_err());
    assert!(validate_xml_well_formed(b"<root>&custom;</root>", &part).is_err());
    assert!(validate_xml_well_formed(b"<root>&#0;</root>", &part).is_err());
    assert!(validate_xml_well_formed(b"<root attr='a &amp; b'/>", &part).is_ok());
    assert!(validate_xml_well_formed(b"<root attr='a & b'/>", &part).is_err());

    // 3. Single-quoted TargetMode='External', mixed case, and percent-encoded OPC part names
    //    must all pass `verify_export` cleanly on a patched export.
    let zip = build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension='rels' ContentType='application/vnd.openxmlformats-package.relationships+xml'/><Override PartName='/WORD/document.xml' ContentType='application/xml'/><Override PartName='/word/My%20Notes.xml' ContentType='application/xml'/></Types>"#
                .as_slice(),
        ),
        (
            "_rels/.rels",
            br#"<Relationships><Relationship Id='r1' Target='WORD/Document.xml'/><Relationship Id='r2' Target='word/my%20notes.xml'/><Relationship Id='r3' Target='https://example.invalid/doc' TargetMode='External'/></Relationships>"#
                .as_slice(),
        ),
        (
            "word/document.xml",
            b"<w:document><w:body><w:p><w:t>Hello &amp; 2 > 1</w:t></w:p></w:body></w:document>",
        ),
        (
            "word/My Notes.xml",
            b"<notes><p>untouched</p></notes>",
        ),
    ])
    .unwrap();

    let doc_id = DocumentId(Uuid::from_u128(0x5901));
    let inv = inventory_source(
        doc_id,
        BlobId(Uuid::from_u128(0xBE01)),
        NativeKind::Docx,
        &zip,
        SandboxBudgets::default(),
    )
    .unwrap();

    // Edit word/document.xml to trigger a Patch export + full XML/rels/Content_Types verify.
    let mut edited = inv.baseline_doc.clone();
    let doc_xml_id = inv
        .manifest
        .native_ids
        .get_entity(&NativeRef::new("word/document.xml"))
        .expect("word/document.xml logical entity id");
    edited.texts.get_mut(&doc_xml_id).unwrap()[0].text = String::from(
        "<w:document><w:body><w:p><w:t>Updated &amp; 2 > 1</w:t></w:p></w:body></w:document>",
    );

    let req = ProjectionRequest {
        doc_id,
        source_bytes: &zip,
        manifest: &inv.manifest,
        baseline_doc: &inv.baseline_doc,
        current_doc: &edited,
        codec: Codec::LoroV1,
        schema: 1,
        epoch: 1,
    };
    let plan = plan_export(&req).unwrap();
    assert!(matches!(plan, ExportPlan::Patch(_)));
    let exported = build_export(&req, &plan).unwrap();
    verify_export(&req, &plan, &exported).expect("single-quoted external rel and OPC norm pass");
}

#[test]
fn fuzz_oom_reproducer_and_oversized_length_prefixes_fail_closed_without_allocation() {
    use maktab_protocol::collab::decode_offer_cbor;

    // 1. Exact libFuzzer OOM artifact (`oom-d9927d2fdc50d35a6aa649b7912c0ccb74cf804c`):
    //    4-byte lib0 varuint `[0x8e, 0x99, 0x8d, 0x34]` decodes to 109,268,110 clients and
    //    previously triggered a 5.5 GB `malloc(5502926864)` inside `yrs::Update::decode_v1`.
    let oom_artifact: &[u8] = &[0x8e, 0x99, 0x8d, 0x34];
    fuzz_entry(oom_artifact);

    // 2. Additional hostile varuint / length-prefix payloads targeting Yrs block counts,
    //    Yrs delete sets, CBOR maps, and ZIP central directory entry counts.
    let hostile_payloads: &[&[u8]] = &[
        &[0xff, 0xff, 0xff, 0xff, 0x0f],       // 4 GiB client count
        &[0x01, 0xff, 0xff, 0xff, 0xff, 0x07], // 1 client, 2 GiB block count
        &[0x00, 0xff, 0xff, 0xff, 0xff, 0x07], // 0 clients, 2 GiB delete-set client count
        &[0x00, 0x01, 0x01, 0xff, 0xff, 0xff, 0xff, 0x07], // 1 DS client, 2 GiB range count
        &[0xba, 0xff, 0xff, 0xff, 0xff],       // CBOR map with u32::MAX entries
        &[0xb8, 0x40],                         // CBOR map claiming 64 entries in 0 remaining bytes
    ];
    for payload in hostile_payloads {
        fuzz_entry(payload);
    }

    // CBOR map claiming more entries than remaining bytes must fail closed.
    assert!(decode_offer_cbor(&[0xb8, 0x40]).is_err());
    assert!(decode_offer_cbor(&[0xba, 0xff, 0xff, 0xff, 0xff]).is_err());

    // ZIP EOCD claiming 100 entries inside a 0-byte central directory must fail closed.
    let mut bogus_eocd = vec![0u8; 22];
    bogus_eocd[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    bogus_eocd[10..12].copy_from_slice(&100u16.to_le_bytes());
    bogus_eocd[12..16].copy_from_slice(&0u32.to_le_bytes());
    bogus_eocd[16..20].copy_from_slice(&0u32.to_le_bytes());
    assert!(read_zip_archive(&bogus_eocd, SandboxBudgets::default()).is_err());
}
