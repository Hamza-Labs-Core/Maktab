//! Shared fixtures: synthetic fonts, pack builder and a dispatcher harness.
//! Everything here is synthetic. No real font or document is used by the Rust tests.
#![allow(dead_code)]

use maktab_protocol::web::frame::{
    engine_release, release_tag, Envelope, Reply, Request, PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::pack::{build_container, FaceFamily, FaceSource, PackId, PackRef};
use maktab_protocol::web::WebEngine;
use maktab_wasm::adapter::TestAdapter;
use maktab_wasm::dispatch::{Dispatcher, Inbound, Payload};
use maktab_wasm::fonts::sha256;
use std::io::Write;

fn be16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn be32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// Minimal valid TrueType font mapping `first..=last` to consecutive glyphs with one
/// fixed advance. It has `cmap`, `head`, `hhea`, `hmtx` and `maxp` only.
pub fn synthetic_font(first: char, last: char, advance: u16) -> Vec<u8> {
    build_font(first, last, advance, false)
}

/// The same font, in which every character except the space is a solid box. Text set
/// in [`synthetic_font`] leaves no mark on a picture, because its glyphs have no shape.
pub fn drawn_font(first: char, last: char, advance: u16) -> Vec<u8> {
    build_font(first, last, advance, true)
}

/// `loca` and `glyf` for glyphs that are boxes, except `.notdef` and the space.
fn boxes(first: char, glyphs: u16) -> (Vec<u8>, Vec<u8>) {
    let (mut loca, mut glyf) = (Vec::new(), Vec::new());
    be16(&mut loca, 0);
    for glyph in 0..glyphs {
        let ch = (first as u32 + u32::from(glyph)).checked_sub(1);
        if glyph != 0 && ch != Some(' ' as u32) {
            // One contour, its bounds, its last point and no instructions.
            for v in [1i16, 100, 0, 400, 700, 3, 0] {
                glyf.extend_from_slice(&v.to_be_bytes());
            }
            glyf.extend_from_slice(&[1; 4]); // four points on the curve
            for step in [100i16, 300, 0, -300, 0, 0, 700, 0] {
                glyf.extend_from_slice(&step.to_be_bytes());
            }
        }
        be16(&mut loca, (glyf.len() / 2) as u16);
    }
    (loca, glyf)
}

fn build_font(first: char, last: char, advance: u16, drawn: bool) -> Vec<u8> {
    let glyphs = (last as u32 - first as u32 + 2) as u16;

    let mut cmap = Vec::new();
    be16(&mut cmap, 0); // version
    be16(&mut cmap, 1); // one encoding record
    be16(&mut cmap, 0); // platform: Unicode
    be16(&mut cmap, 4); // encoding: full repertoire
    be32(&mut cmap, 12); // subtable offset
    be16(&mut cmap, 12); // format 12
    be16(&mut cmap, 0);
    be32(&mut cmap, 28); // subtable length
    be32(&mut cmap, 0); // language
    be32(&mut cmap, 1); // one group
    be32(&mut cmap, first as u32);
    be32(&mut cmap, last as u32);
    be32(&mut cmap, 1); // first glyph after .notdef

    let mut head = Vec::new();
    be32(&mut head, 0x0001_0000);
    be32(&mut head, 0x0001_0000);
    be32(&mut head, 0);
    be32(&mut head, 0x5F0F_3CF5);
    be16(&mut head, 0);
    be16(&mut head, 1000); // units per em
    head.extend_from_slice(&[0; 16]); // created, modified
    for bound in [0i16, -200, 1000, 800] {
        head.extend_from_slice(&bound.to_be_bytes());
    }
    be16(&mut head, 0); // macStyle
    be16(&mut head, 8); // lowestRecPPEM
    be16(&mut head, 2); // fontDirectionHint
    be16(&mut head, 0); // indexToLocFormat
    be16(&mut head, 0); // glyphDataFormat
    assert_eq!(head.len(), 54);

    let mut hhea = Vec::new();
    be32(&mut hhea, 0x0001_0000);
    hhea.extend_from_slice(&800i16.to_be_bytes());
    hhea.extend_from_slice(&(-200i16).to_be_bytes());
    be16(&mut hhea, 0); // lineGap
    be16(&mut hhea, advance); // advanceWidthMax
    hhea.extend_from_slice(&[0; 6]); // minLSB, minRSB, xMaxExtent
    be16(&mut hhea, 1); // caretSlopeRise
    hhea.extend_from_slice(&[0; 14]); // caretSlopeRun, caretOffset, reserved, format
    be16(&mut hhea, glyphs); // numberOfHMetrics
    assert_eq!(hhea.len(), 36);

    let mut hmtx = Vec::new();
    for _ in 0..glyphs {
        be16(&mut hmtx, advance);
        be16(&mut hmtx, 0);
    }

    let mut maxp = Vec::new();
    be32(&mut maxp, 0x0000_5000);
    be16(&mut maxp, glyphs);

    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"cmap", cmap),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"maxp", maxp),
    ];
    if drawn {
        let (loca, glyf) = boxes(first, glyphs);
        tables.extend([(b"loca", loca), (b"glyf", glyf)]);
        tables.sort_by_key(|(tag, _)| **tag);
    }
    let mut out = Vec::new();
    be32(&mut out, 0x0001_0000);
    be16(&mut out, tables.len() as u16);
    out.extend_from_slice(&[0; 6]);
    let mut offset = 12 + tables.len() * 16;
    for (tag, data) in &tables {
        out.extend_from_slice(*tag);
        be32(&mut out, 0);
        be32(&mut out, offset as u32);
        be32(&mut out, data.len() as u32);
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

pub fn latin_font() -> Vec<u8> {
    synthetic_font(' ', '~', 500)
}

pub fn arabic_font() -> Vec<u8> {
    synthetic_font('\u{0600}', '\u{06FF}', 600)
}

pub fn drawn_latin_font() -> Vec<u8> {
    drawn_font(' ', '~', 500)
}

pub fn drawn_arabic_font() -> Vec<u8> {
    drawn_font('\u{0600}', '\u{06FF}', 600)
}

pub fn symbols_font() -> Vec<u8> {
    synthetic_font('\u{2600}', '\u{26FF}', 1000)
}

pub fn brotli_at(raw: &[u8], quality: u32) -> Vec<u8> {
    let mut writer = brotli::CompressorWriter::new(Vec::new(), 4096, quality, 22);
    writer.write_all(raw).unwrap();
    writer.into_inner()
}

/// Brotli quality 9, as the staged packs are built.
pub fn brotli(raw: &[u8]) -> Vec<u8> {
    brotli_at(raw, 9)
}

#[derive(Clone)]
pub struct BuiltPack {
    pub key: PackRef,
    pub compressed: Vec<u8>,
    pub raw: Vec<u8>,
}

pub struct FaceSpec {
    pub family: FaceFamily,
    pub weight: u16,
    pub italic: bool,
    pub data: Vec<u8>,
}

pub fn face(family: FaceFamily, data: Vec<u8>) -> FaceSpec {
    FaceSpec {
        family,
        weight: 400,
        italic: false,
        data,
    }
}

/// Wrap raw container bytes into a compressed pack with a matching reference.
pub fn seal(id: PackId, version: u32, raw: Vec<u8>) -> BuiltPack {
    let compressed = brotli(&raw);
    BuiltPack {
        key: PackRef {
            schema: 1,
            id,
            version,
            br_len: compressed.len() as u32,
            raw_len: raw.len() as u32,
            br_sha256: sha256(&compressed),
            raw_sha256: sha256(&raw),
        },
        compressed,
        raw,
    }
}

pub fn pack(id: PackId, version: u32, faces: &[FaceSpec]) -> BuiltPack {
    let sources: Vec<FaceSource<'_>> = faces
        .iter()
        .map(|face| FaceSource {
            family: face.family,
            weight: face.weight,
            italic: face.italic,
            index: 0,
            sha256: sha256(&face.data),
            data: &face.data,
        })
        .collect();
    seal(id, version, build_container(id, version, &sources))
}

pub fn base_pack() -> BuiltPack {
    pack(
        PackId::Base,
        1,
        &[
            face(FaceFamily::Carlito, latin_font()),
            face(FaceFamily::NotoNaskhArabic, arabic_font()),
        ],
    )
}

/// The Base pack for tests that look for text in a picture. The engines keep the first
/// face registered in a process, so a test file uses this pack throughout or not at all.
pub fn drawn_base_pack() -> BuiltPack {
    pack(
        PackId::Base,
        1,
        &[
            face(FaceFamily::Carlito, drawn_latin_font()),
            face(FaceFamily::NotoNaskhArabic, drawn_arabic_font()),
        ],
    )
}

pub fn symbols_pack() -> BuiltPack {
    pack(
        PackId::Symbols,
        1,
        &[face(FaceFamily::NotoSansSymbols2, symbols_font())],
    )
}

/// The parts of a ZIP archive, stored or deflated, by its directory.
pub fn unzip(bytes: &[u8]) -> std::collections::BTreeMap<String, Vec<u8>> {
    let short = |at: usize| usize::from(u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()));
    let long = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let end = bytes
        .windows(4)
        .rposition(|window| window == b"PK\x05\x06")
        .unwrap();
    let mut at = long(end + 16);
    (0..short(end + 10))
        .map(|_| {
            assert_eq!(&bytes[at..at + 4], b"PK\x01\x02");
            let (method, size, name_len) = (short(at + 10), long(at + 20), short(at + 28));
            let name = String::from_utf8(bytes[at + 46..at + 46 + name_len].to_vec()).unwrap();
            let local = long(at + 42);
            at += 46 + name_len + short(at + 30) + short(at + 32);
            let from = local + 30 + short(local + 26) + short(local + 28);
            let raw = &bytes[from..from + size];
            let data = match method {
                0 => raw.to_vec(),
                8 => miniz_oxide::inflate::decompress_to_vec(raw).unwrap(),
                other => panic!("method {other}"),
            };
            (name, data)
        })
        .collect()
}

/// Drives one dispatcher the way the shell does, with correct routing by default.
pub struct Harness {
    pub dispatcher: Dispatcher<TestAdapter>,
    pub session: [u8; 16],
    pub generation: u32,
    pub request: u32,
    pub rev: u32,
    pub view: u32,
}

impl Harness {
    pub fn new(engine: WebEngine) -> Self {
        Self {
            dispatcher: Dispatcher::new(engine, release_tag(WEB_RELEASE), TestAdapter::new(engine)),
            session: [7; 16],
            generation: 1,
            request: 0,
            rev: 0,
            view: 0,
        }
    }

    pub fn envelope(&mut self, body: Request) -> Envelope<Request> {
        self.request += 1;
        Envelope {
            v: PROTOCOL_VERSION,
            session: self.session,
            generation: self.generation,
            request: self.request,
            rev: self.rev,
            view: self.view,
            body,
        }
    }

    pub fn raw(
        &mut self,
        header: &[u8],
        attachment: Option<&[u8]>,
    ) -> Option<(Envelope<Reply>, Payload)> {
        let inbound = attachment.map_or(Inbound::None, Inbound::Bytes);
        let out = self.dispatcher.handle(header, inbound)?;
        let reply = Envelope::<Reply>::decode(&out.header).expect("replies always decode");
        if let Reply::Applied { next, .. } = &reply.body {
            self.rev = *next;
        }
        Some((reply, out.payload))
    }

    pub fn try_send(
        &mut self,
        body: Request,
        attachment: Option<&[u8]>,
    ) -> Option<(Reply, Payload)> {
        let header = self.envelope(body).encode().unwrap();
        self.raw(&header, attachment)
            .map(|(envelope, payload)| (envelope.body, payload))
    }

    pub fn send(&mut self, body: Request, attachment: Option<&[u8]>) -> Reply {
        self.try_send(body, attachment).expect("a reply").0
    }

    pub fn hello(&mut self, engine: WebEngine, bitmap: bool) -> Reply {
        self.send(
            Request::Hello {
                engine,
                release: engine_release(engine, release_tag(WEB_RELEASE)),
                bitmap,
            },
            None,
        )
    }

    pub fn install(&mut self, pack: &BuiltPack) -> Reply {
        self.send(Request::Install(pack.key), Some(&pack.compressed))
    }

    /// Handshake, install the Base pack and create a blank document.
    pub fn ready(engine: WebEngine) -> Self {
        let mut harness = Self::new(engine);
        assert!(matches!(harness.hello(engine, false), Reply::Ready(_)));
        assert_eq!(
            harness.install(&base_pack()),
            Reply::Installed(PackId::Base)
        );
        assert!(matches!(
            harness.send(Request::New { rtl: true }, None),
            Reply::Opened(_)
        ));
        harness
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.dispatcher
            .document()
            .fingerprint()
            .expect("an open document")
    }
}
