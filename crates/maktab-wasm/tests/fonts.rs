//! Font pack verification inside the worker: digests, bounded decompression, schema,
//! face validation, atomic registration, substitution and the residency guardrails.

mod support;

use maktab_protocol::web::frame::{Command, Op, Reply, Request, TextEdit, Viewport};
use maktab_protocol::web::pack::{
    build_container, is_allowlisted_pack_path, parse_container, parse_sha256, FaceFamily,
    FaceSource, PackId, PackRef, MAX_PACK_COMPRESSED_BYTES, MAX_PACK_FACES, MAX_PACK_RAW_BYTES,
};
use maktab_protocol::web::patch::PatchStatus;
use maktab_protocol::web::{WebEngine, WebErrorCode};
use maktab_wasm::fonts::{decompress_bounded, sha256, EngineFace, FontStore};
use maktab_wasm::slant::slanted;
use support::{
    arabic_font, base_pack, brotli, face, latin_font, pack, seal, symbols_pack, Harness,
};

fn insert(id: u8, text: &str) -> Request {
    Request::Apply(Op {
        id: [id; 16],
        command: Command::Text(TextEdit {
            block: 0,
            start: 0,
            end: 0,
            text: text.into(),
        }),
    })
}

/// The right edge of the page, where a right-to-left line starts.
fn view() -> Request {
    Request::Paint(Viewport {
        x: 752,
        y: 0,
        w: 64,
        h: 48,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 0,
    })
}

#[test]
fn base_pack_installs_both_faces_atomically() {
    let mut fonts = FontStore::new();
    assert_eq!(fonts.epoch(), 0);
    assert!(!fonts.has(PackId::Base));
    assert!(fonts.glyph('A').is_none());

    let base = base_pack();
    let installed = fonts.install(&base.key, &base.compressed).unwrap();
    assert!(installed.fresh);
    assert_eq!(installed.id, PackId::Base);
    assert_eq!(fonts.epoch(), 1);
    assert_eq!(fonts.faces().count(), 2);

    let latin = fonts.glyph('A').unwrap();
    assert_eq!(latin.family, FaceFamily::Carlito);
    assert_eq!(
        (latin.id, latin.advance, latin.units_per_em),
        (34, 500, 1000)
    );
    let arabic = fonts.glyph('ع').unwrap();
    assert_eq!(arabic.family, FaceFamily::NotoNaskhArabic);
    assert_eq!((arabic.id, arabic.advance), (0x3A, 600));
    assert!(fonts.glyph('☀').is_none());

    // Installing the identical pinned pack again changes nothing.
    assert!(!fonts.install(&base.key, &base.compressed).unwrap().fresh);
    assert_eq!(fonts.epoch(), 1);
    assert_eq!(fonts.faces().count(), 2);
}

#[test]
fn corrupt_hashes_and_altered_bytes_fail_closed() {
    let base = base_pack();

    let mut flipped = base.compressed.clone();
    flipped[base.compressed.len() / 2] ^= 0x01;
    let mut wrong_raw = base.key;
    wrong_raw.raw_sha256[0] ^= 1;
    let mut wrong_len = base.key;
    wrong_len.br_len += 1;
    for (key, bytes) in [
        (base.key, flipped.as_slice()),
        (wrong_raw, base.compressed.as_slice()),
        (wrong_len, base.compressed.as_slice()),
        (base.key, &base.compressed[..base.compressed.len() - 1]),
        (base.key, &[][..]),
    ] {
        let mut fonts = FontStore::new();
        assert_eq!(
            fonts.install(&key, bytes),
            Err(WebErrorCode::CorruptPack),
            "pack was accepted"
        );
        assert_eq!(fonts.epoch(), 0);
        assert_eq!(fonts.faces().count(), 0);
    }

    // A valid Brotli stream of the wrong bytes with a matching compressed digest.
    let mut other = base.raw.clone();
    *other.last_mut().unwrap() ^= 0xFF;
    let compressed = brotli(&other);
    let key = PackRef {
        br_len: compressed.len() as u32,
        br_sha256: sha256(&compressed),
        ..base.key
    };
    assert_eq!(
        FontStore::new().install(&key, &compressed),
        Err(WebErrorCode::CorruptPack)
    );
}

#[test]
fn decompression_is_bounded_before_and_while_it_runs() {
    // Just over 16 MiB of zeros compresses to a few bytes.
    let bomb = support::brotli_at(&vec![0u8; (16 << 20) + 4096], 1);
    assert!(bomb.len() < 64 * 1024);
    assert_eq!(decompress_bounded(&bomb, 1024), Err(WebErrorCode::Limit));
    assert_eq!(
        decompress_bounded(&bomb, MAX_PACK_RAW_BYTES as usize),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        decompress_bounded(&bomb, MAX_PACK_RAW_BYTES as usize + 1),
        Err(WebErrorCode::Limit)
    );

    let small = brotli(b"0123456789");
    assert_eq!(decompress_bounded(&small, 10).unwrap(), b"0123456789");
    assert_eq!(decompress_bounded(&small, 9), Err(WebErrorCode::Limit));
    assert_eq!(
        decompress_bounded(&small, 11),
        Err(WebErrorCode::CorruptPack)
    );
    assert!(decompress_bounded(b"not brotli at all", 10).is_err());

    // A reference that understates the decoded length is rejected mid-stream, and one
    // that declares more than the ceiling is rejected before any byte is read.
    let base = base_pack();
    let mut understated = base.key;
    understated.raw_len -= 1;
    assert_eq!(
        FontStore::new().install(&understated, &base.compressed),
        Err(WebErrorCode::Limit)
    );
    for (br_len, raw_len) in [
        (base.key.br_len, MAX_PACK_RAW_BYTES + 1),
        (MAX_PACK_COMPRESSED_BYTES + 1, base.key.raw_len),
    ] {
        let key = PackRef {
            br_len,
            raw_len,
            ..base.key
        };
        assert_eq!(key.validate(), Err(WebErrorCode::Limit));
        assert_eq!(
            FontStore::new().install(&key, &base.compressed),
            Err(WebErrorCode::Limit)
        );
    }
    for key in [
        PackRef {
            br_len: 0,
            ..base.key
        },
        PackRef {
            raw_len: 0,
            ..base.key
        },
        PackRef {
            version: 0,
            ..base.key
        },
    ] {
        assert_eq!(key.validate(), Err(WebErrorCode::CorruptPack));
    }
}

#[test]
fn stale_schema_and_mislabelled_containers_are_rejected() {
    let base = base_pack();
    let stale = PackRef {
        schema: 2,
        ..base.key
    };
    assert_eq!(stale.validate(), Err(WebErrorCode::BadVersion));
    assert_eq!(
        FontStore::new().install(&stale, &base.compressed),
        Err(WebErrorCode::BadVersion)
    );

    // A container whose own schema is newer than this worker understands.
    let mut raw = base.raw.clone();
    raw[4] = 2;
    let newer = seal(PackId::Base, 1, raw);
    assert_eq!(parse_container(&newer.raw), Err(WebErrorCode::BadVersion));
    assert_eq!(
        FontStore::new().install(&newer.key, &newer.compressed),
        Err(WebErrorCode::BadVersion)
    );

    // The manifest names one pack or version and the bytes are another.
    let symbols = symbols_pack();
    let relabelled = PackRef {
        id: PackId::Emoji,
        ..symbols.key
    };
    assert_eq!(
        FontStore::new().install(&relabelled, &symbols.compressed),
        Err(WebErrorCode::CorruptPack)
    );
    let reversioned = PackRef {
        version: 2,
        ..symbols.key
    };
    assert_eq!(
        FontStore::new().install(&reversioned, &symbols.compressed),
        Err(WebErrorCode::CorruptPack)
    );
}

#[test]
fn malformed_containers_never_parse() {
    let base = base_pack();
    assert_eq!(parse_container(&base.raw).unwrap().faces.len(), 2);
    for cut in 0..base.raw.len().min(200) {
        assert!(parse_container(&base.raw[..cut]).is_err());
    }
    let mut trailing = base.raw.clone();
    trailing.push(0);
    assert_eq!(parse_container(&trailing), Err(WebErrorCode::CorruptPack));
    let mut magic = base.raw.clone();
    magic[0] = b'X';
    assert_eq!(parse_container(&magic), Err(WebErrorCode::CorruptPack));
    let mut zero_faces = base.raw.clone();
    zero_faces[11] = 0;
    assert_eq!(parse_container(&zero_faces), Err(WebErrorCode::Limit));
    let mut many_faces = base.raw.clone();
    many_faces[11] = MAX_PACK_FACES as u8 + 1;
    assert_eq!(parse_container(&many_faces), Err(WebErrorCode::Limit));
    // The first face record starts at byte 12. Its offset is at 12 + 8.
    let mut overlap = base.raw.clone();
    overlap[20] ^= 1;
    assert_eq!(parse_container(&overlap), Err(WebErrorCode::CorruptPack));
    let mut family = base.raw.clone();
    family[12] = 99;
    assert_eq!(parse_container(&family), Err(WebErrorCode::CorruptPack));
}

#[test]
fn a_pack_with_one_bad_face_registers_nothing() {
    let garbage = vec![0xEE; 4096];
    let bad_digest = {
        let latin = latin_font();
        let arabic = arabic_font();
        let sources = [
            FaceSource {
                family: FaceFamily::Carlito,
                weight: 400,
                italic: false,
                index: 0,
                sha256: sha256(&latin),
                data: &latin,
            },
            FaceSource {
                family: FaceFamily::NotoNaskhArabic,
                weight: 400,
                italic: false,
                index: 0,
                sha256: [0; 32],
                data: &arabic,
            },
        ];
        seal(PackId::Base, 1, build_container(PackId::Base, 1, &sources))
    };
    let packs = [
        // Valid first face, unparseable second face.
        pack(
            PackId::Base,
            1,
            &[
                face(FaceFamily::Carlito, latin_font()),
                face(FaceFamily::NotoNaskhArabic, garbage),
            ],
        ),
        bad_digest,
        // Base without an Arabic face, and Base whose "Arabic" face has no Arabic.
        pack(PackId::Base, 1, &[face(FaceFamily::Carlito, latin_font())]),
        pack(
            PackId::Base,
            1,
            &[
                face(FaceFamily::Carlito, latin_font()),
                face(FaceFamily::NotoNaskhArabic, latin_font()),
            ],
        ),
    ];
    for built in &packs {
        let mut fonts = FontStore::new();
        assert_eq!(
            fonts.install(&built.key, &built.compressed),
            Err(WebErrorCode::CorruptPack)
        );
        assert_eq!(fonts.epoch(), 0);
        assert_eq!(fonts.faces().count(), 0);
        assert!(fonts.glyph('A').is_none());
    }

    // A different version of an installed pack would swap outlines under live geometry.
    let mut fonts = FontStore::new();
    let base = base_pack();
    fonts.install(&base.key, &base.compressed).unwrap();
    let next = pack(
        PackId::Base,
        2,
        &[
            face(FaceFamily::Carlito, latin_font()),
            face(FaceFamily::NotoNaskhArabic, arabic_font()),
        ],
    );
    assert_eq!(
        fonts.install(&next.key, &next.compressed),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(fonts.epoch(), 1);
}

#[test]
fn a_missing_base_pack_blocks_layout_and_keeps_input_intact() {
    let mut worker = Harness::new(WebEngine::Nosos);
    assert!(matches!(
        worker.hello(WebEngine::Nosos, false),
        Reply::Ready(_)
    ));
    assert_eq!(
        worker.send(Request::New { rtl: true }, None),
        Reply::NeedPack(PackId::Base)
    );
    // An optional pack alone does not unblock layout.
    assert_eq!(
        worker.install(&symbols_pack()),
        Reply::Installed(PackId::Symbols)
    );
    assert_eq!(
        worker.send(Request::New { rtl: true }, None),
        Reply::NeedPack(PackId::Base)
    );
    // A rejected pack is reported with a typed code and still leaves Base missing.
    let base = base_pack();
    let mut corrupt = base.compressed.clone();
    corrupt[10] ^= 0x40;
    assert_eq!(
        worker.send(Request::Install(base.key), Some(&corrupt)),
        Reply::Failed {
            code: WebErrorCode::CorruptPack,
            retryable: false
        }
    );
    assert_eq!(
        worker.send(Request::New { rtl: true }, None),
        Reply::NeedPack(PackId::Base)
    );
    assert_eq!(worker.install(&base), Reply::Installed(PackId::Base));
    assert!(matches!(
        worker.send(Request::New { rtl: true }, None),
        Reply::Opened(_)
    ));
}

#[test]
fn a_late_optional_pack_ends_substitution_and_bumps_the_font_epoch() {
    let mut worker = Harness::ready(WebEngine::Nosos);
    assert_eq!(worker.dispatcher.fonts().epoch(), 1);

    // Mixed Arabic, Latin and Arabic-Indic digits are all covered by Base.
    let Reply::Applied { patch, .. } = worker.send(insert(1, "العَرَبِيَّة A12 ٣٤"), None)
    else {
        panic!("not applied");
    };
    assert_eq!(patch.status, PatchStatus::Complete);
    assert!(patch.upserts[0].rtl);

    // A symbol has no face until the Symbols pack arrives: substitution is disclosed.
    let Reply::Applied { patch, .. } = worker.send(insert(2, "☀ "), None) else {
        panic!("not applied");
    };
    assert_eq!(patch.status, PatchStatus::Substituted);
    let (Reply::Frame(_), before) = worker.try_send(view(), None).unwrap() else {
        panic!("no frame");
    };
    assert_eq!(worker.try_send(Request::Release(1), None), None);

    // The pack arrives while the logical text is unchanged.
    let logical = worker.fingerprint();
    assert_eq!(
        worker.install(&symbols_pack()),
        Reply::Installed(PackId::Symbols)
    );
    assert_eq!(worker.dispatcher.fonts().epoch(), 2);
    assert_eq!(worker.fingerprint(), logical);
    assert_eq!(worker.dispatcher.rev(), 2);

    let Reply::Semantics(patch) = worker.send(
        Request::Describe(maktab_protocol::web::frame::Window { start: 0, len: 8 }),
        None,
    ) else {
        panic!("no semantics");
    };
    assert_eq!(patch.status, PatchStatus::Complete);
    assert_eq!(patch.upserts[0].text, "☀ العَرَبِيَّة A12 ٣٤");
    // Geometry from the old epoch is obsolete: the relayout differs.
    let (Reply::Frame(_), after) = worker.try_send(view(), None).unwrap() else {
        panic!("no frame");
    };
    assert_ne!(before, after);
}

#[test]
fn only_pinned_content_addressed_pack_paths_are_fetchable() {
    let key = base_pack().key;
    let digest = maktab_protocol::web::pack::hex(&key.br_sha256);
    let good = format!("/assets/pack-base.{}.bin", &digest[..12]);
    assert!(is_allowlisted_pack_path(&good, &key));
    assert_eq!(parse_sha256(&digest), Some(key.br_sha256));
    assert_eq!(key.cache_key(), format!("1/base/1/{digest}"));

    let wrong_digest = "/assets/pack-base.000000000000.bin".to_owned();
    let wrong_pack = format!("/assets/pack-emoji.{}.bin", &digest[..12]);
    for path in [
        wrong_digest.as_str(),
        wrong_pack.as_str(),
        &format!("https://evil.example{good}"),
        &format!("//evil.example{good}"),
        &format!("{good}?font=Secret%20Family"),
        &format!("{good}#x"),
        &format!("/assets/../{}", &good[1..]),
        &format!("/assets/pack-base.{}.bin", &digest[..11]),
        &format!("/assets/pack-base.{}.bin", &digest[..13]),
        &format!("/assets/pack-base.{}.woff2", &digest[..12]),
        "/assets/pack-base.bin",
        "",
    ] {
        assert!(!is_allowlisted_pack_path(path, &key), "{path}");
    }
    for bad in [
        "",
        "abc",
        &digest[..63],
        &digest.to_uppercase(),
        &format!("{digest}0"),
    ] {
        assert_eq!(parse_sha256(bad), None);
    }
    for id in PackId::ALL {
        assert_eq!(PackId::parse(id.as_str()), Some(id));
        assert_eq!(PackId::from_wire(id.wire()), Ok(id));
    }
    assert_eq!(PackId::parse("Calibri"), None);
    assert!(PackId::Base.required());
    assert!(!PackId::Emoji.required());
}

/// The worker links no embedded font, system font source, native log writer, thread
/// pool or shared memory, and no engine other than the pinned Nosos and Wathaeq ones.
/// Every job that uses the document fonts gets them through the script, which reads the
/// commit from the pins of the Nosos crates. No other place may name one.
fn font_source(manifest: &str, workflow: &str, script: &str) -> Result<(), String> {
    const FETCH: &str = "python3 -B scripts/ci/nosos_fonts.py target/nosos-fonts";
    let is_commit = |word: &str| word.len() == 40 && word.bytes().all(|b| b.is_ascii_hexdigit());
    let has_commit = |text: &str| {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .any(is_commit)
    };

    let pins: Vec<&str> = manifest
        .lines()
        .filter(|line| line.starts_with("nosos-"))
        .map(|line| {
            let rev = line.split("rev = \"").nth(1).unwrap_or_default();
            rev.split('"').next().unwrap_or_default()
        })
        .collect();
    if pins.len() != 3 || !is_commit(pins[0]) || pins.iter().any(|pin| *pin != pins[0]) {
        return Err(format!(
            "not one full commit for the Nosos crates: {pins:?}"
        ));
    }

    if !script.contains("NOSOS = \"https://github.com/Hamza-Labs-Core/Nosos\"")
        || !script.contains("fetch(NOSOS, pinned(MANIFEST.read_text(")
        || has_commit(script)
    {
        return Err("the script does not fetch Nosos at the pinned commit".into());
    }

    for line in workflow.lines().map(str::trim) {
        // Actions are pinned by commit too.
        let is_action = line.trim_start_matches("- ").starts_with("uses: ");
        if !is_action && has_commit(line) {
            return Err(format!("a commit in the workflow: {line}"));
        }
        if line.contains("Hamza-Labs-Core/Nosos") {
            return Err(format!("another way to Nosos: {line}"));
        }
    }
    let mut jobs = 0;
    // A job starts at a name that is indented by two spaces.
    let mut fetched = false;
    for line in workflow.lines() {
        if line.starts_with("  ") && !line.starts_with("   ") && !line.trim().starts_with('#') {
            fetched = false;
        }
        if line.trim() == FETCH {
            fetched = true;
            jobs += 1;
        } else if line.contains("nosos-fonts") && !fetched {
            return Err(format!("fonts that were not fetched: {line}"));
        }
    }
    if jobs == 0 {
        return Err("no job fetches the fonts".into());
    }
    Ok(())
}

#[test]
fn fonts_from_any_other_commit_are_refused() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |path: &str| {
        let text = std::fs::read_to_string(repo.join(path)).unwrap();
        text.replace("\r\n", "\n")
    };
    let manifest = read("crates/maktab-wasm/Cargo.toml");
    let workflow = read(".github/workflows/web.yml");
    let script = read("scripts/ci/nosos_fonts.py");
    font_source(&manifest, &workflow, &script).unwrap();

    let line = manifest.lines().find(|l| l.starts_with("nosos-text"));
    let line = line.unwrap();
    let pin = line.split("rev = \"").nth(1).unwrap()[..40].to_owned();
    let other = "0123456789abcdef0123456789abcdef01234567";
    for (why, bad) in [
        (
            "one crate at another commit",
            manifest.replace(line, &line.replace(&pin, other)),
        ),
        ("short", manifest.replace(&pin, &pin[..12])),
        (
            "missing",
            manifest.replace(&format!("rev = \"{pin}\", "), ""),
        ),
        ("a crate is missing", manifest.replace(line, "")),
    ] {
        assert_ne!(bad, manifest, "{why}");
        assert!(font_source(&bad, &workflow, &script).is_err(), "{why}");
    }

    let fetch = "          python3 -B scripts/ci/nosos_fonts.py target/nosos-fonts\n";
    let checkout = |commit: &str| {
        format!("          repository: Hamza-Labs-Core/Nosos\n          ref: {commit}\n")
    };
    for (why, bad) in [
        ("no fetch", workflow.replace(fetch, "")),
        ("one job without", workflow.replacen(fetch, "", 1)),
        ("another commit", workflow.replace(fetch, &checkout(other))),
        ("a second copy", workflow.replace(fetch, &checkout(&pin))),
        (
            "a commit beside the script",
            workflow.replace(fetch, &format!("{fetch}          git checkout {other}\n")),
        ),
        (
            "a commit for the script",
            workflow.replace(fetch, &format!("{} {other}\n", fetch.trim_end())),
        ),
    ] {
        assert_ne!(bad, workflow, "{why}");
        assert!(font_source(&manifest, &bad, &script).is_err(), "{why}");
    }

    for (why, bad) in [
        ("another repository", script.replace("Labs-Core", "Labs")),
        (
            "a commit in the script",
            script.replace(
                "pinned(MANIFEST",
                &format!("\"{other}\" or pinned(MANIFEST"),
            ),
        ),
    ] {
        assert_ne!(bad, script, "{why}");
        assert!(font_source(&manifest, &workflow, &bad).is_err(), "{why}");
    }
}

/// The shared kit, for the caret rules of the desktop apps.
const KIT: &str = "https://github.com/Hamza-Labs-Core/Maktab-Kit";
const KIT_TAG: &str = "v0.9.45";
const KIT_COMMIT: &str = "5a54ed95b7a400417afc76cfae5c6f2e6564bac0";

/// A tag can be moved. The lock file says which commit it stands for.
#[test]
fn the_kit_is_one_source_and_its_tag_the_commit_it_was() {
    let lock = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let Ok(lock) = std::fs::read_to_string(lock) else {
        return;
    };
    let kits: Vec<&str> = lock
        .split("[[package]]")
        .filter(|package| package.lines().any(|line| line == "name = \"maktab-kit\""))
        .filter_map(|package| package.lines().find(|line| line.starts_with("source = ")))
        .collect();
    assert_eq!(
        kits,
        [format!("source = \"git+{KIT}?tag={KIT_TAG}#{KIT_COMMIT}\"")]
    );
}

/// The crate nosos-text finds the direction of a paragraph with.
const BIDI_VERSION: &str = "0.3.18";

/// The Nosos worker finds it with the very same copy, which the pinned engine brings in anyway.
#[test]
fn the_direction_rules_are_the_copy_the_pinned_engine_has() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let Ok(lock) = std::fs::read_to_string(root.join("../../Cargo.lock")) else {
        return;
    };
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let engine = manifest
        .lines()
        .find(|line| line.starts_with("nosos-text = "))
        .and_then(|line| line.split("rev = \"").nth(1)?.split('"').next())
        .unwrap();
    let packages = |name: &str| -> Vec<&str> {
        let name = format!("name = \"{name}\"");
        lock.split("[[package]]")
            .filter(|package| package.lines().any(|line| line == name))
            .collect()
    };
    let copies = packages("unicode-bidi");
    assert_eq!(copies.len(), 1, "{copies:?}");
    let version = format!("version = \"{BIDI_VERSION}\"");
    assert!(copies[0].lines().any(|line| line == version), "{copies:?}");
    let pinned: Vec<&str> = packages("nosos-text")
        .into_iter()
        .filter(|package| package.contains(&format!("#{engine}\"")))
        .collect();
    assert_eq!(pinned.len(), 1, "{pinned:?}");
    assert!(
        pinned[0].lines().any(|line| line == " \"unicode-bidi\","),
        "{pinned:?}"
    );
}

#[test]
fn worker_sources_respect_the_platform_guardrails() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // Each linked engine is an optional dependency behind its own feature, without
    // bundled fonts or native defaults. Those manifest lines are validated here and
    // excluded from the forbidden-pattern scan below.
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let mut rest = String::new();
    let mut engine_crates = Vec::new();
    let mut revs = Vec::new();
    let mut wathaeq_crates = 0;
    let mut jadawel_crates = 0;
    let mut rosoom_crates = 0;
    let mut shara2e7_crates = 0;
    let mut kit_crates = 0;
    let mut bidi_crates = 0;
    for line in manifest.lines() {
        if line.starts_with("nosos-") {
            engine_crates.push(line.split([' ', '=']).next().unwrap_or_default());
            for needle in [
                "git = \"https://github.com/Hamza-Labs-Core/Nosos\"",
                "default-features = false",
                "optional = true",
            ] {
                assert!(line.contains(needle), "{line}");
            }
            let rev = line
                .split("rev = \"")
                .nth(1)
                .and_then(|tail| tail.split('"').next());
            assert!(
                rev.is_some_and(|rev| rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit())),
                "{line}"
            );
            revs.extend(rev);
        } else if line.starts_with("nosos = [") {
            // The two Unicode crates are ones nosos-text already depends on, at the same
            // versions, so the engine's dependency tree is unchanged. Nothing else may join.
            assert_eq!(
                line,
                "nosos = [\"dep:nosos-core\", \"dep:nosos-render\", \"dep:nosos-text\", \"dep:maktab-kit\", \"dep:unicode-segmentation\", \"dep:unicode-bidi\"]"
            );
        } else if line.starts_with("unicode-bidi") {
            bidi_crates += 1;
            assert_eq!(
                line,
                format!("unicode-bidi = {{ version = \"={BIDI_VERSION}\", default-features = false, features = [\"hardcoded-data\"], optional = true }}")
            );
        } else if line.starts_with("maktab-kit") {
            // The desktop apps' own rules for the caret, which need no toolkit and no
            // other feature. By the tag that the pinned Nosos and Shara2e7 name.
            kit_crates += 1;
            let version = KIT_TAG.trim_start_matches('v');
            assert_eq!(
                line,
                format!("maktab-kit = {{ version = \"={version}\", git = \"{KIT}\", tag = \"{KIT_TAG}\", default-features = false, features = [\"caret\"], optional = true }}")
            );
        } else if line.starts_with("wathaeq-") {
            wathaeq_crates += 1;
            for needle in [
                "git = \"https://github.com/Hamza-Labs-Core/Wathaeq\"",
                "default-features = false",
                "optional = true",
            ] {
                assert!(line.contains(needle), "{line}");
            }
            let rev = line
                .split("rev = \"")
                .nth(1)
                .and_then(|tail| tail.split('"').next());
            assert!(
                rev.is_some_and(|rev| rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit())),
                "{line}"
            );
        } else if line.starts_with("wathaeq = [") {
            assert_eq!(
                line,
                "wathaeq = [\"dep:wathaeq-core\", \"dep:wathaeq-render\"]"
            );
        } else if line.starts_with("jadawel-") {
            jadawel_crates += 1;
            for needle in [
                "git = \"https://github.com/Hamza-Labs-Core/Jadawel\"",
                "default-features = false",
                "optional = true",
            ] {
                assert!(line.contains(needle), "{line}");
            }
            let rev = line
                .split("rev = \"")
                .nth(1)
                .and_then(|tail| tail.split('"').next());
            assert!(
                rev.is_some_and(|rev| rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit())),
                "{line}"
            );
        } else if line.starts_with("jadawel = [") {
            assert_eq!(
                line,
                "jadawel = [\"dep:jadawel-core\", \"dep:jadawel-render\"]"
            );
        } else if line.starts_with("rosoom-") {
            rosoom_crates += 1;
            for needle in [
                "git = \"https://github.com/Hamza-Labs-Core/Rosoom\"",
                "default-features = false",
                "optional = true",
            ] {
                assert!(line.contains(needle), "{line}");
            }
            let rev = line
                .split("rev = \"")
                .nth(1)
                .and_then(|tail| tail.split('"').next());
            assert!(
                rev.is_some_and(|rev| rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit())),
                "{line}"
            );
        } else if line.starts_with("rosoom = [") {
            // The reader that shows what fits of a diagram too large to read whole
            // names five crates rosoom-core already depends on, at the same versions,
            // so the engine's dependency tree is unchanged. Nothing else may join.
            assert_eq!(
                line,
                "rosoom = [\"dep:rosoom-core\", \"dep:rosoom-render\", \"dep:roxmltree\", \"dep:flate2\", \"dep:base64\", \"dep:percent-encoding\", \"dep:anyhow\"]"
            );
        } else if line.starts_with("shara2e7-") {
            shara2e7_crates += 1;
            for needle in [
                "git = \"https://github.com/Hamza-Labs-Core/Shara2e7\"",
                "default-features = false",
                "optional = true",
            ] {
                assert!(line.contains(needle), "{line}");
            }
            let rev = line
                .split("rev = \"")
                .nth(1)
                .and_then(|tail| tail.split('"').next());
            assert!(
                rev.is_some_and(|rev| rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit())),
                "{line}"
            );
        } else if line.starts_with("shara2e7 = [") {
            assert_eq!(
                line,
                "shara2e7 = [\"dep:shara2e7-core\", \"dep:shara2e7-render\"]"
            );
        } else {
            rest.push_str(line);
            rest.push('\n');
        }
    }
    // Exactly the three engine crates, all from one commit.
    assert_eq!(engine_crates, ["nosos-core", "nosos-render", "nosos-text"]);
    assert_eq!(revs.len(), 3);
    assert!(revs.iter().all(|rev| *rev == revs[0]), "{revs:?}");
    // The document fonts the browser tests fetch come from that same commit.
    let repo = root.join("../..");
    let workflow = std::fs::read_to_string(repo.join(".github/workflows/web.yml")).unwrap();
    let script = std::fs::read_to_string(repo.join("scripts/ci/nosos_fonts.py")).unwrap();
    font_source(&manifest, &workflow, &script).unwrap();
    assert_eq!(wathaeq_crates, 2);
    // Only explicit PDF writing may bring the shaper into the viewer.
    assert!(manifest
        .lines()
        .any(|line| line == r#"pdf-export = ["wathaeq", "dep:maktab-pdf"]"#));
    assert!(manifest
        .lines()
        .any(|line| line == r#"maktab-pdf = { path = "../maktab-pdf", optional = true }"#));
    assert_eq!(jadawel_crates, 2);
    assert_eq!(rosoom_crates, 2);
    assert_eq!(shara2e7_crates, 2);
    assert_eq!(kit_crates, 1);
    assert_eq!(bidi_crates, 1);
    // The feature of the Nosos worker is the only one that brings it in.
    assert!(!rest.contains("unicode-bidi"), "{rest}");

    let mut source_files = Vec::new();
    let mut stack = vec![root.join("src"), root.join("js")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                source_files.push((path.clone(), std::fs::read_to_string(path).unwrap()));
            }
        }
    }
    let always_forbidden = [
        "include_bytes!",
        "include_str!",
        ".ttf",
        ".otf",
        "fontdb",
        "load_system_fonts",
        "tracing-appender",
        "tracing_appender",
        "rayon",
        "std::thread",
        "std::fs",
        "std::net",
        "SharedArrayBuffer",
        "Atomics",
        "importScripts",
        "eval(",
        "nosos-text",
        "jadawel-core",
        "rosoom-core",
        "slint",
        "http://",
        "https://",
    ];
    for needle in always_forbidden {
        assert!(
            !rest.contains(needle),
            "worker Cargo.toml contains {needle}"
        );
    }
    assert!(
        !rest.contains("wathaeq-core"),
        "worker Cargo.toml contains extra wathaeq-core reference"
    );
    let wathaeq_dir = root.join("src").join("wathaeq");
    let jadawel_dir = root.join("src").join("jadawel");
    // The Nosos worker's sources: the session, and everything in `src/nosos/`.
    let nosos_dir = root.join("src").join("nosos");
    let nosos_file = root.join("src").join("nosos.rs");
    let is_nosos_file =
        |path: &std::path::Path| *path == nosos_file || path.starts_with(&nosos_dir);
    // The Rosoom worker's sources: `src/rosoom.rs` and every `src/rosoom_*.rs`. They build
    // only with the rosoom feature.
    let modules = std::fs::read_to_string(root.join("src").join("lib.rs")).unwrap();
    let modules = modules.replace('\r', "");
    for engine in ["nosos", "wathaeq", "jadawel", "shara2e7"] {
        assert!(
            modules.contains(&format!(
                "#[cfg(feature = \"{engine}\")]\npub mod {engine};\n"
            )),
            "{engine} builds without its feature"
        );
    }
    let is_rosoom_file = |path: &std::path::Path| {
        let name = path.file_stem().and_then(|name| name.to_str());
        let Some(name) = name.filter(|name| *name == "rosoom" || name.starts_with("rosoom_"))
        else {
            return false;
        };
        let is_source = *path == root.join("src").join(format!("{name}.rs"));
        let gated = ["", "pub "].iter().any(|public| {
            modules.contains(&format!(
                "#[cfg(feature = \"rosoom\")]\n{public}mod {name};\n"
            ))
        });
        assert!(!is_source || gated, "{name} builds without its feature");
        is_source
    };
    let shara2e7_dir = root.join("src").join("shara2e7");
    for (path, text) in &source_files {
        for needle in always_forbidden {
            if needle == "jadawel-core" && path.starts_with(&jadawel_dir) {
                continue;
            }
            assert!(
                !text.contains(needle),
                "worker source {} contains {needle}",
                path.display()
            );
        }
        if !path.starts_with(&wathaeq_dir) {
            for engine_crate in [
                "wathaeq-core",
                "wathaeq_core",
                "wathaeq-render",
                "wathaeq_render",
            ] {
                assert!(
                    !text.contains(engine_crate),
                    "non-wathaeq worker source {} contains {engine_crate}",
                    path.display()
                );
            }
        }
        if !path.starts_with(&jadawel_dir) {
            for engine_crate in [
                "jadawel-core",
                "jadawel_core",
                "jadawel-render",
                "jadawel_render",
            ] {
                assert!(
                    !text.contains(engine_crate),
                    "non-jadawel worker source {} contains {engine_crate}",
                    path.display()
                );
            }
        }
        if !is_nosos_file(path) {
            for shared in ["maktab-kit", "maktab_kit", "unicode-bidi", "unicode_bidi"] {
                assert!(
                    !text.contains(shared),
                    "non-nosos worker source {} contains {shared}",
                    path.display()
                );
            }
        }
        if !is_nosos_file(path) && !path.starts_with(&jadawel_dir) {
            for engine_crate in [
                "nosos-core",
                "nosos_core",
                "nosos-render",
                "nosos_render",
                "nosos-text",
                "nosos_text",
            ] {
                assert!(
                    !text.contains(engine_crate),
                    "non-nosos worker source {} contains {engine_crate}",
                    path.display()
                );
            }
        }
        if path.starts_with(&jadawel_dir) {
            for engine_crate in ["nosos-core", "nosos_core", "nosos-render", "nosos_render"] {
                assert!(
                    !text.contains(engine_crate),
                    "jadawel worker source {} contains {engine_crate}",
                    path.display()
                );
            }
        }
        if !is_rosoom_file(path) {
            for engine_crate in [
                "rosoom-core",
                "rosoom_core",
                "rosoom-render",
                "rosoom_render",
            ] {
                assert!(
                    !text.contains(engine_crate),
                    "non-rosoom worker source {} contains {engine_crate}",
                    path.display()
                );
            }
        }
        if !path.starts_with(&shara2e7_dir) {
            for engine_crate in [
                "shara2e7-core",
                "shara2e7_core",
                "shara2e7-render",
                "shara2e7_render",
            ] {
                assert!(
                    !text.contains(engine_crate),
                    "non-shara2e7 worker source {} contains {engine_crate}",
                    path.display()
                );
            }
        }
    }

    // Each entry module imports the shared bootstrap and its own build only.
    let engines = ["nosos", "wathaeq", "jadawel", "rosoom", "shara2e7"];
    for engine in engines {
        let entry = std::fs::read_to_string(root.join("js").join(format!("{engine}.mjs"))).unwrap();
        assert!(entry.contains(&format!("./maktab-wasm-{engine}.js")));
        assert!(entry.contains(&format!("./maktab-wasm-{engine}_bg.wasm")));
        assert_eq!(entry.matches("import ").count(), 2, "{engine}");
        for sibling in engines.iter().filter(|other| **other != engine) {
            assert!(
                !entry.contains(&format!("maktab-wasm-{sibling}")),
                "{engine} entry loads {sibling}"
            );
        }
    }
}

/// The letters lean, and everything else of the font is as it was.
#[test]
fn italic_letters_are_made_from_the_upright_ones() {
    let be16 = |data: &[u8], at: usize| u16::from_be_bytes([data[at], data[at + 1]]);
    let be32 = |data: &[u8], at: usize| {
        u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize
    };
    let table = |font: &[u8], tag: &[u8; 4]| {
        let record = (0..usize::from(be16(font, 4)))
            .map(|i| 12 + i * 16)
            .find(|at| &font[*at..at + 4] == tag)
            .expect("the table");
        let start = be32(font, record + 8);
        font[start..start + be32(font, record + 12)].to_vec()
    };
    let upright = support::drawn_latin_font();
    let italic = slanted(&upright).expect("an italic font");
    assert_eq!(table(&italic, b"cmap"), table(&upright, b"cmap"));
    let glyphs = usize::from(be16(&table(&upright, b"maxp"), 4));
    assert_eq!(usize::from(be16(&table(&italic, b"maxp"), 4)), glyphs * 2);
    let widths = table(&upright, b"hmtx");
    assert_eq!(table(&italic, b"hmtx")[..widths.len()], widths);

    let (loca, glyf) = (table(&italic, b"loca"), table(&italic, b"glyf"));
    assert_eq!(loca.len(), (glyphs * 2 + 1) * 4);
    assert_eq!(be32(&loca, glyphs * 2 * 4), glyf.len());
    let letter = |glyph: usize| &glyf[be32(&loca, glyph * 4)..be32(&loca, glyph * 4 + 4)];
    // Glyph 1 is the space, glyph 2 the first box: 100 to 400 wide and 700 high.
    assert!(letter(1).is_empty());
    let numbers: Vec<_> = letter(2)
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_be_bytes(*pair))
        .collect();
    let part = glyphs as i16 + 2;
    let lean = 3483;
    assert_eq!(
        numbers,
        [
            -1,
            100,
            0,
            549,
            700,
            0x82,
            part,
            0,
            1 << 14,
            0,
            lean,
            1 << 14
        ]
    );
    let old = (table(&upright, b"loca"), table(&upright, b"glyf"));
    let old = &old.1[usize::from(be16(&old.0, 4)) * 2..usize::from(be16(&old.0, 6)) * 2];
    assert_eq!(letter(glyphs + 2), old);

    // A letter made of others is made of the upright ones, which moved.
    let twice = slanted(&italic).expect("the composites again");
    let (loca, glyf) = (table(&twice, b"loca"), table(&twice, b"glyf"));
    let start = be32(&loca, (glyphs * 2 + 2) * 4);
    assert_eq!(usize::from(be16(&glyf, start + 12)), glyphs * 3 + 2);

    // Without outlines, or cut short, there is none.
    assert!(slanted(&latin_font()).is_none());
    for len in 0..upright.len() {
        slanted(&upright[..len]);
    }

    let mut store = FontStore::new();
    let base = support::drawn_base_pack();
    store.install(&base.key, &base.compressed).unwrap();
    let faces = store.engine_faces();
    for family in [FaceFamily::Carlito, FaceFamily::LiberationSans] {
        let made: Vec<_> = faces.iter().filter(|face| face.family == family).collect();
        assert_eq!(made.len(), 2, "{family:?}");
        assert_eq!(made[0].data, upright);
        assert!(made[1].italic && made[1].data == italic);
    }
    let leans = |face: &&EngineFace<'_>| face.italic && face.family == FaceFamily::NotoNaskhArabic;
    assert_eq!(faces.iter().filter(leans).count(), 0);
}

/// The Arabic font has every weight in one file, so bold Arabic costs no download. A pack
/// with a bold Arabic font of its own would be used instead.
#[test]
fn the_engines_get_bold_arabic_from_the_variable_font() {
    let faces = |store: &FontStore| {
        store
            .engine_faces()
            .into_iter()
            .map(|face| (face.family, face.weight))
            .collect::<Vec<_>>()
    };
    let (latin, arabic) = (FaceFamily::Carlito, FaceFamily::NotoNaskhArabic);
    let mut store = FontStore::new();
    assert!(faces(&store).is_empty());
    let base = support::base_pack();
    store.install(&base.key, &base.compressed).unwrap();
    assert_eq!(faces(&store), [(latin, 400), (arabic, 400), (arabic, 700)]);
    let bold = |family, data| support::FaceSpec {
        weight: 700,
        ..support::face(family, data)
    };
    let families = [
        FaceFamily::LiberationSans,
        FaceFamily::LiberationSerif,
        FaceFamily::LiberationMono,
    ];
    let weights = support::pack(
        PackId::Weights,
        1,
        &[
            bold(latin, support::latin_font()),
            bold(arabic, support::arabic_font()),
            // A family that is here is not stood in for.
            bold(FaceFamily::Caladea, support::latin_font()),
        ],
    );
    store.install(&weights.key, &weights.compressed).unwrap();
    let mut all = vec![
        (latin, 400),
        (arabic, 400),
        (latin, 700),
        (arabic, 700),
        (FaceFamily::Caladea, 700),
    ];
    // Text in Arial, Times New Roman or Courier New is drawn with Carlito, and in bold too.
    all.extend(
        families
            .map(|family| [(family, 400), (family, 700)])
            .concat(),
    );
    assert_eq!(faces(&store), all);
}
