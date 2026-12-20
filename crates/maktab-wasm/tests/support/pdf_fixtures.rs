//! Real ISO 32000 PDF generators for Wathaeq integration and unit tests:
//! Flate-compressed content streams, Object Streams (`/ObjStm`) + XRef Streams (`/XRef`),
//! real AES-256 R6 (ISO 32000-2 Algorithm 2.A / 2.B) encryption with `/P` permission bits,
//! real `/PageLabels`, `/Info`, `/ID`, signatures and Arabic presentation forms.
#![allow(dead_code)]

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use miniz_oxide::deflate::compress_to_vec_zlib;
use sha2::{Digest, Sha256, Sha384, Sha512};

/// Real PDF page definition for test fixture generation.
pub struct PageSpec<'a> {
    /// Additional entries merged into the `/Page` dictionary (e.g. `/Rotate 90 /CropBox [...]`).
    pub extra_dict: &'a str,
    /// Optional additional `/Resources` entries besides `/Font << /F1 3 0 R >>`.
    pub extra_resources: &'a str,
    /// Raw PDF content stream operators (compressed with `/Filter /FlateDecode`).
    pub content: String,
    /// If `true`, omit `/MediaBox` on this page so it inherits from `/Pages`.
    pub inherit_media_box: bool,
}

/// Encode text as a PDF UTF-16BE hex string with BOM (`<FEFF...>`).
pub fn utf16be_hex(text: &str) -> String {
    let mut out = String::from("<FEFF");
    for unit in text.encode_utf16() {
        out.push_str(&format!("{unit:04X}"));
    }
    out.push('>');
    out
}

/// Format bytes as uppercase hex without angle brackets.
pub fn hex_upper(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02X}"));
    }
    out
}

/// Escape ASCII text for a PDF literal string `(...)`.
pub fn pdf_escape_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            _ => out.push(ch),
        }
    }
    out
}

/// Emit PDF content operators that paint and expose Unicode/Arabic text via `/ActualText`
/// using standard Helvetica `/F1` so `hayro-interpret` extracts exact Unicode (including
/// Arabic presentation forms, `ة`/`ه`, `ؤ`/`ئ`, tashkeel and tatweel) with real glyph boxes.
pub fn unicode_text_ops(x: f32, y: f32, size: f32, text: &str) -> String {
    let hex = utf16be_hex(text);
    let placeholder_len = text.chars().count().clamp(1, 24);
    let placeholder: String = "M".repeat(placeholder_len);
    format!(
        "/Span << /ActualText {hex} >> BDC BT /F1 {size} Tf {x} {y} Td ({placeholder}) Tj ET EMC"
    )
}

/// Emit PDF content operators for plain ASCII text using `/F1`.
pub fn ascii_text_ops(x: f32, y: f32, size: f32, text: &str) -> String {
    let escaped = pdf_escape_ascii(text);
    format!("BT /F1 {size} Tf {x} {y} Td ({escaped}) Tj ET")
}

/// Build a real Flate-compressed PDF with standard Type1 `/Helvetica` font, `/Info`, `/ID`,
/// optional `/PageLabels` or `/AcroForm` in `extra_catalog`, and optional `extra_objs`.
/// Object IDs 1 (`/Catalog`), 2 (`/Pages`), 3 (`/Font /Helvetica`), 4 (`/Info`) are reserved;
/// pages occupy consecutive pairs starting at 5. Pass `extra_objs` with IDs >= 60.
pub fn build_flate_pdf(
    pages: &[PageSpec<'_>],
    pages_dict_extra: &str,
    extra_objs: &[(u32, Vec<u8>)],
    extra_catalog: &str,
    extra_trailer: &str,
) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<(u32, usize)> = Vec::new();

    let mut kids = Vec::new();
    let mut next_obj = 5u32;
    let mut page_entries = Vec::new();
    for page in pages {
        let p_obj = next_obj;
        let c_obj = next_obj + 1;
        next_obj += 2;
        kids.push(format!("{p_obj} 0 R"));
        page_entries.push((p_obj, c_obj, page));
    }

    offsets.push((1, raw.len()));
    raw.extend_from_slice(
        format!("1 0 obj\n<< /Type /Catalog /Pages 2 0 R {extra_catalog} >>\nendobj\n").as_bytes(),
    );
    offsets.push((2, raw.len()));
    raw.extend_from_slice(
        format!(
            "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} {pages_dict_extra} >>\nendobj\n",
            kids.join(" "),
            pages.len()
        )
        .as_bytes(),
    );
    offsets.push((3, raw.len()));
    raw.extend_from_slice(
        b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    );
    offsets.push((4, raw.len()));
    raw.extend_from_slice(b"4 0 obj\n<< /Producer (Maktab Test Fixture) >>\nendobj\n");

    for (p_obj, c_obj, page) in page_entries {
        let media = if page.inherit_media_box {
            ""
        } else {
            "/MediaBox [0 0 612 792]"
        };
        offsets.push((p_obj, raw.len()));
        raw.extend_from_slice(
            format!(
                "{p_obj} 0 obj\n<< /Type /Page /Parent 2 0 R {media} /Resources << /Font << /F1 3 0 R >> {} >> /Contents {c_obj} 0 R {} >>\nendobj\n",
                page.extra_resources, page.extra_dict
            )
            .as_bytes(),
        );
        let compressed = compress_to_vec_zlib(page.content.as_bytes(), 6);
        offsets.push((c_obj, raw.len()));
        raw.extend_from_slice(
            format!(
                "{c_obj} 0 obj\n<< /Filter /FlateDecode /Length {} >>\nstream\n",
                compressed.len()
            )
            .as_bytes(),
        );
        raw.extend_from_slice(&compressed);
        raw.extend_from_slice(b"\nendstream\nendobj\n");
    }

    for (obj_num, body) in extra_objs {
        offsets.push((*obj_num, raw.len()));
        raw.extend_from_slice(format!("{obj_num} 0 obj\n").as_bytes());
        raw.extend_from_slice(body);
        raw.extend_from_slice(b"\nendobj\n");
    }

    offsets.sort_by_key(|(n, _)| *n);
    let max_obj = offsets.last().map_or(5, |(n, _)| *n + 1);
    let doc_id = hex_upper(&Sha256::digest(&raw)[..16]);
    let xref_off = raw.len();
    raw.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \n");
    for (n, off) in &offsets {
        raw.extend_from_slice(format!("{n} 1\n{off:010} 00000 n \n").as_bytes());
    }
    raw.extend_from_slice(
        format!(
            "trailer\n<< /Size {max_obj} /Root 1 0 R /Info 4 0 R /ID [<{doc_id}> <{doc_id}>] {extra_trailer} >>\nstartxref\n{xref_off}\n%%EOF\n"
        )
        .as_bytes(),
    );
    raw
}

/// Build a real PDF 1.5+ document storing Catalog, Pages, Page (and optional Signature field/dict)
/// inside a Flate-compressed `/Type /ObjStm` indexed by a Flate-compressed `/Type /XRef` stream.
pub fn build_objstm_xrefstm_pdf(page_content: &str, include_signature: bool) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");

    // Object 4: Flate-compressed page content stream (uncompressed in xref, type 1).
    let content_compressed = compress_to_vec_zlib(page_content.as_bytes(), 6);
    let off_4 = raw.len() as u32;
    raw.extend_from_slice(
        format!(
            "4 0 obj\n<< /Filter /FlateDecode /Length {} >>\nstream\n",
            content_compressed.len()
        )
        .as_bytes(),
    );
    raw.extend_from_slice(&content_compressed);
    raw.extend_from_slice(b"\nendstream\nendobj\n");

    // Object 5: Standard Helvetica font (type 1).
    let off_5 = raw.len() as u32;
    raw.extend_from_slice(
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    );

    // Compressed objects inside Object Stream 6:
    // 1: Catalog, 2: Pages, 3: Page, and optionally 7: Sig field, 8: Sig value.
    let mut compressed_objs: Vec<(u32, String)> = vec![
        (
            1,
            if include_signature {
                "<< /Type /Catalog /Pages 2 0 R /AcroForm << /SigFlags 3 /Fields [7 0 R] >> >>"
                    .to_owned()
            } else {
                "<< /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [0 << /S /D /P (S-) /St 1 >>] >> >>"
                    .to_owned()
            },
        ),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_owned(),
        ),
    ];
    if include_signature {
        compressed_objs.push((7, "<< /FT /Sig /T (ObjStmSig) /V 8 0 R >>".to_owned()));
        compressed_objs.push((
            8,
            "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 10 20 30] /Contents <3080> >>".to_owned(),
        ));
    }

    let mut header = String::new();
    let mut body = String::new();
    for (obj_id, obj_body) in &compressed_objs {
        header.push_str(&format!("{obj_id} {} ", body.len()));
        body.push_str(obj_body);
        body.push(' ');
    }
    let first = header.len();
    let mut objstm_plain = header.into_bytes();
    objstm_plain.extend_from_slice(body.as_bytes());
    let objstm_compressed = compress_to_vec_zlib(&objstm_plain, 6);

    let off_6 = raw.len() as u32;
    raw.extend_from_slice(
        format!(
            "6 0 obj\n<< /Type /ObjStm /N {} /First {first} /Filter /FlateDecode /Length {} >>\nstream\n",
            compressed_objs.len(),
            objstm_compressed.len()
        )
        .as_bytes(),
    );
    raw.extend_from_slice(&objstm_compressed);
    raw.extend_from_slice(b"\nendstream\nendobj\n");

    // Object 9: XRef stream (/W [1 4 2]).
    let xref_id: u32 = if include_signature { 9 } else { 7 };
    let size = xref_id + 1;
    let off_xref = raw.len() as u32;

    let mut xref_rows: Vec<(u8, u32, u16)> = vec![(0, 0, 65535); size as usize];
    xref_rows[1] = (2, 6, 0);
    xref_rows[2] = (2, 6, 1);
    xref_rows[3] = (2, 6, 2);
    xref_rows[4] = (1, off_4, 0);
    xref_rows[5] = (1, off_5, 0);
    xref_rows[6] = (1, off_6, 0);
    if include_signature {
        xref_rows[7] = (2, 6, 3);
        xref_rows[8] = (2, 6, 4);
    }
    xref_rows[xref_id as usize] = (1, off_xref, 0);

    let mut xref_plain = Vec::with_capacity(size as usize * 7);
    for (t, f2, f3) in xref_rows {
        xref_plain.push(t);
        xref_plain.extend_from_slice(&f2.to_be_bytes());
        xref_plain.extend_from_slice(&f3.to_be_bytes());
    }
    let xref_compressed = compress_to_vec_zlib(&xref_plain, 6);
    let doc_id = hex_upper(&Sha256::digest(&raw)[..16]);
    raw.extend_from_slice(
        format!(
            "{xref_id} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 2] /Root 1 0 R /ID [<{doc_id}> <{doc_id}>] /Filter /FlateDecode /Length {} >>\nstream\n",
            xref_compressed.len()
        )
        .as_bytes(),
    );
    raw.extend_from_slice(&xref_compressed);
    raw.extend_from_slice(
        format!("\nendstream\nendobj\nstartxref\n{off_xref}\n%%EOF\n").as_bytes(),
    );
    raw
}

fn derive_bytes(seed: &str, domain: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(domain.as_bytes());
    h.update(b":");
    h.update(seed.as_bytes());
    h.finalize().into()
}

fn aes128_cbc_nopad(key: &[u8], iv: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new_from_slice(key).expect("valid 16-byte AES-128 key");
    let mut out = Vec::with_capacity(plaintext.len());
    let mut prev: [u8; 16] = std::array::from_fn(|i| iv[i]);
    for chunk in plaintext.as_chunks::<16>().0 {
        let block: [u8; 16] = std::array::from_fn(|i| chunk[i] ^ prev[i]);
        let mut ga = GenericArray::clone_from_slice(&block);
        cipher.encrypt_block(&mut ga);
        prev.copy_from_slice(&ga);
        out.extend_from_slice(&ga);
    }
    out
}

fn aes256_cbc_nopad(key: &[u8], iv: Option<&[u8]>, plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes256::new_from_slice(key).expect("valid 32-byte AES-256 key");
    let mut out = Vec::with_capacity(plaintext.len());
    // deterministic test fixture, not a secret (ISO 32000-2 §7.6.4.4.7 mandates zero IV when None)
    let mut prev: [u8; 16] = std::array::from_fn(|i| iv.map_or(0, |s| s[i]));
    for chunk in plaintext.as_chunks::<16>().0 {
        let block: [u8; 16] = std::array::from_fn(|i| chunk[i] ^ prev[i]);
        let mut ga = GenericArray::clone_from_slice(&block);
        cipher.encrypt_block(&mut ga);
        prev.copy_from_slice(&ga);
        out.extend_from_slice(&ga);
    }
    out
}

fn aes256_ecb_block(key: &[u8], block: &[u8; 16]) -> [u8; 16] {
    let cipher = Aes256::new_from_slice(key).expect("valid 32-byte AES-256 key");
    let mut ga = GenericArray::clone_from_slice(block);
    cipher.encrypt_block(&mut ga);
    std::array::from_fn(|i| ga[i])
}

fn aes256_cbc_pkcs7_with_iv(key: &[u8], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let pad_len = 16 - (plaintext.len() % 16);
    let mut padded = Vec::with_capacity(plaintext.len() + pad_len);
    padded.extend_from_slice(plaintext);
    padded.resize(plaintext.len() + pad_len, pad_len as u8);
    let mut out = Vec::with_capacity(16 + padded.len());
    out.extend_from_slice(iv);
    out.extend_from_slice(&aes256_cbc_nopad(key, Some(iv), &padded));
    out
}

/// ISO 32000-2 §7.6.4.3.3 Algorithm 2.B iterative hash for R=6 (AES-256).
fn algorithm_2b(input: &[u8], salt: &[u8; 8], u_data: &[u8]) -> [u8; 32] {
    let truncated = &input[..input.len().min(127)];
    let mut initial = Sha256::new();
    initial.update(truncated);
    initial.update(salt);
    initial.update(u_data);
    let mut k: Vec<u8> = initial.finalize().to_vec();

    let mut round: u32 = 0;
    loop {
        round += 1;
        let unit_len = truncated.len() + k.len() + u_data.len();
        let mut k1 = Vec::with_capacity(unit_len * 64);
        for _ in 0..64 {
            k1.extend_from_slice(truncated);
            k1.extend_from_slice(&k);
            k1.extend_from_slice(u_data);
        }
        let e = aes128_cbc_nopad(&k[..16], &k[16..32], &k1);
        // 256 ≡ 1 (mod 3), so big-endian u128(e[..16]) % 3 == sum(e[..16]) % 3.
        let rem = e[..16].iter().fold(0u32, |acc, &b| acc + u32::from(b)) % 3;
        k = match rem {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        if round >= 64 && u32::from(*e.last().unwrap_or(&0)) <= round - 32 {
            break;
        }
    }

    // deterministic test fixture, not a secret
    std::array::from_fn(|i| k[i])
}

/// Build a real ISO 32000-2 AES-256 R6 (`V=5, R=6, CFM=/AESV3`) encrypted PDF with
/// Flate-compressed encrypted content streams and real `/P` permission bits.
///
/// Supports both non-empty user inputs (opens locked) and empty user input `""` with
/// a non-empty owner input + restricted `/P` bits (opens without prompt, read-only).
pub fn build_aes256_r6_pdf(
    page_content: &str,
    user_input: &str,
    owner_input: &str,
    perms_p: i32,
    seed: &str,
) -> Vec<u8> {
    let file_key = derive_bytes(seed, "file-key");
    let u_salts = derive_bytes(seed, "u-salts");
    let o_salts = derive_bytes(seed, "o-salts");
    let stream_iv_full = derive_bytes(seed, "stream-iv");
    let perms_pad = derive_bytes(seed, "perms-pad");

    // deterministic test fixture, not a secret
    let u_val_salt: [u8; 8] = std::array::from_fn(|i| u_salts[i]);
    // deterministic test fixture, not a secret
    let u_key_salt: [u8; 8] = std::array::from_fn(|i| u_salts[8 + i]);

    // deterministic test fixture, not a secret
    let o_val_salt: [u8; 8] = std::array::from_fn(|i| o_salts[i]);
    // deterministic test fixture, not a secret
    let o_key_salt: [u8; 8] = std::array::from_fn(|i| o_salts[8 + i]);

    let u_hash = algorithm_2b(user_input.as_bytes(), &u_val_salt, &[]);
    let mut u_val = Vec::with_capacity(48);
    u_val.extend_from_slice(&u_hash);
    u_val.extend_from_slice(&u_val_salt);
    u_val.extend_from_slice(&u_key_salt);

    let ue_key = algorithm_2b(user_input.as_bytes(), &u_key_salt, &[]);
    // deterministic test fixture, not a secret (ISO 32000-2 §7.6.4.4.7 mandates zero IV for /UE and /OE)
    let ue_val = aes256_cbc_nopad(&ue_key, None, &file_key);

    let o_hash = algorithm_2b(owner_input.as_bytes(), &o_val_salt, &u_val);
    let mut o_val = Vec::with_capacity(48);
    o_val.extend_from_slice(&o_hash);
    o_val.extend_from_slice(&o_val_salt);
    o_val.extend_from_slice(&o_key_salt);

    let oe_key = algorithm_2b(owner_input.as_bytes(), &o_key_salt, &u_val);
    let oe_val = aes256_cbc_nopad(&oe_key, None, &file_key);

    let mut perms_plain = [0u8; 16];
    perms_plain[0..4].copy_from_slice(&(perms_p as u32).to_le_bytes());
    perms_plain[4..8].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    perms_plain[8] = b'T';
    perms_plain[9..12].copy_from_slice(b"adb");
    perms_plain[12..16].copy_from_slice(&perms_pad[..4]);
    let perms_enc = aes256_ecb_block(&file_key, &perms_plain);

    // deterministic test fixture, not a secret
    let stream_iv: [u8; 16] = std::array::from_fn(|i| stream_iv_full[i]);
    let flate_stream = compress_to_vec_zlib(page_content.as_bytes(), 6);
    let enc_stream = aes256_cbc_pkcs7_with_iv(&file_key, &stream_iv, &flate_stream);

    let mut raw = Vec::new();
    raw.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<(u32, usize)> = Vec::new();

    offsets.push((1, raw.len()));
    raw.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    offsets.push((2, raw.len()));
    raw.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [4 0 R] /Count 1 >>\nendobj\n");
    offsets.push((3, raw.len()));
    raw.extend_from_slice(
        b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    );
    offsets.push((4, raw.len()));
    raw.extend_from_slice(
        b"4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>\nendobj\n",
    );
    offsets.push((5, raw.len()));
    raw.extend_from_slice(
        format!(
            "5 0 obj\n<< /Filter /FlateDecode /Length {} >>\nstream\n",
            enc_stream.len()
        )
        .as_bytes(),
    );
    raw.extend_from_slice(&enc_stream);
    raw.extend_from_slice(b"\nendstream\nendobj\n");

    offsets.push((6, raw.len()));
    raw.extend_from_slice(
        format!(
            "6 0 obj\n<< /Filter /Standard /V 5 /R 6 /Length 256 /P {perms_p} /CF << /StdCF << /AuthEvent /DocOpen /CFM /AESV3 /Length 32 >> >> /StmF /StdCF /StrF /StdCF /U <{}> /UE <{}> /O <{}> /OE <{}> /Perms <{}> >>\nendobj\n",
            hex_upper(&u_val),
            hex_upper(&ue_val),
            hex_upper(&o_val),
            hex_upper(&oe_val),
            hex_upper(&perms_enc),
        )
        .as_bytes(),
    );

    let doc_id = hex_upper(&derive_bytes(seed, "doc-id")[..16]);
    let xref_off = raw.len();
    raw.extend_from_slice(b"xref\n0 7\n0000000000 65535 f \n");
    for (_, off) in &offsets {
        raw.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    raw.extend_from_slice(
        format!(
            "trailer\n<< /Size 7 /Root 1 0 R /Encrypt 6 0 R /ID [<{doc_id}> <{doc_id}>] >>\nstartxref\n{xref_off}\n%%EOF\n"
        )
        .as_bytes(),
    );
    raw
}
