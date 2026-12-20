//! Watermarked server-side tiles for tiles-only sessions (S06-02).
//!
//! A tiles-only session never receives source bytes, a text layer, a thumbnail or a range.
//! It receives bounded raster tiles, and every tile has a diagonal mark baked into its
//! pixels before encoding: a keyed session pseudonym and the time of rendering. The mark
//! is part of the picture, not a separate layer, so no response carries clean pixels.
//!
//! [`TileService::serve`] consumes a [`Permit`] for [`ShareAction::Tile`]. The caller gets
//! that permit from a fresh primary check for this one tile, so a warm cache entry is never
//! served to a revoked session. The same check reads the item's current version from the
//! primary and carries it in the permit, so the caller never chooses which version is
//! rendered. The cache is private to the region and keyed by tenant, workspace, region,
//! session, link generation, item, version and tile.

use crate::clock::Clock;
use crate::drive::acl::{Denied, Permit};
use crate::drive::DriveError;
use maktab_crypto::share::ShareKeys;
use maktab_crypto::Mac32;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{DriveScope, ItemId, VersionId};
use maktab_protocol::sharing::{LinkId, ShareAction};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Width and height of every tile, in pixels.
pub const TILE_SIZE: usize = 256;
/// Deepest zoom level served.
pub const MAX_TILE_LEVEL: u8 = 12;
/// Highest page index served.
pub const MAX_TILE_PAGE: u32 = 9_999;
/// `Cache-Control` of every tile response: never stored by a shared or browser cache.
pub const TILE_CACHE_CONTROL: &str = "private, no-store";

const CELL: usize = 4;
const CELLS: usize = TILE_SIZE / CELL;
const STRIDE: usize = 8;
const MARK_BITS: usize = 128;
const MARK_ONE: u8 = 0xF0;
const MARK_ZERO: u8 = 0x10;
const MAGIC: &[u8; 4] = b"MKT1";
const TILE_BYTES: usize = TILE_SIZE * TILE_SIZE * 4;

/// Address of one tile: page, zoom level and position.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TileCoord {
    pub page: u32,
    pub level: u8,
    pub x: u32,
    pub y: u32,
}

impl TileCoord {
    /// Whether the address is inside the bounded tile pyramid.
    pub fn is_valid(self) -> bool {
        self.page <= MAX_TILE_PAGE
            && self.level <= MAX_TILE_LEVEL
            && self.x < (1u32 << self.level)
            && self.y < (1u32 << self.level)
    }
}

/// One `TILE_SIZE` x `TILE_SIZE` RGBA raster.
#[derive(Clone, Eq, PartialEq)]
pub struct RgbaTile {
    pixels: Vec<u8>,
}

impl RgbaTile {
    /// Wrap exactly `TILE_SIZE * TILE_SIZE * 4` bytes.
    pub fn new(pixels: Vec<u8>) -> Option<Self> {
        (pixels.len() == TILE_BYTES).then_some(Self { pixels })
    }

    /// A tile of one colour.
    pub fn filled(rgba: [u8; 4]) -> Self {
        Self {
            pixels: rgba.repeat(TILE_SIZE * TILE_SIZE),
        }
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// RGBA of one pixel.
    pub fn pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        if x >= TILE_SIZE || y >= TILE_SIZE {
            return None;
        }
        let at = (y * TILE_SIZE + x) * 4;
        <[u8; 4]>::try_from(&self.pixels[at..at + 4]).ok()
    }
}

impl core::fmt::Debug for RgbaTile {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RgbaTile").finish_non_exhaustive()
    }
}

/// Renders the clean raster of one tile from a stored version. Implementations run in the
/// regional sandbox; their output never leaves this module unmarked.
pub trait TileSource: Send + Sync {
    fn render(
        &self,
        scope: DriveScope,
        item_id: ItemId,
        version: VersionId,
        coord: TileCoord,
    ) -> Result<RgbaTile, DriveError>;
}

/// What the baked-in mark says: who was looking, pseudonymously, and when.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TileMark {
    pub pseudonym: [u8; 8],
    pub rendered_at: UnixTime,
}

impl TileMark {
    fn payload(self) -> [u8; 16] {
        let mut payload = [0u8; 16];
        payload[..8].copy_from_slice(&self.pseudonym);
        payload[8..].copy_from_slice(&self.rendered_at.secs().to_be_bytes());
        payload
    }

    fn from_payload(payload: [u8; 16]) -> Self {
        let mut pseudonym = [0u8; 8];
        pseudonym.copy_from_slice(&payload[..8]);
        let mut secs = [0u8; 8];
        secs.copy_from_slice(&payload[8..]);
        Self {
            pseudonym,
            rendered_at: UnixTime(u64::from_be_bytes(secs)),
        }
    }
}

/// The payload bit a cell carries, or `None` when the cell is not on a mark diagonal.
/// Diagonals are eight cells apart and together carry every one of the 128 bits.
fn cell_bit(cx: usize, cy: usize) -> Option<usize> {
    let sum = cx + cy;
    sum.is_multiple_of(STRIDE)
        .then(|| (cx + 5 * (sum / STRIDE)) % MARK_BITS)
}

fn payload_bit(payload: &[u8; 16], bit: usize) -> bool {
    payload[bit / 8] & (0x80 >> (bit % 8)) != 0
}

/// Bake `mark` into the pixels of `tile`. Every cell on a mark diagonal is overwritten.
pub fn stamp(tile: &mut RgbaTile, mark: &TileMark) {
    let payload = mark.payload();
    for cy in 0..CELLS {
        for cx in 0..CELLS {
            let Some(bit) = cell_bit(cx, cy) else {
                continue;
            };
            let shade = if payload_bit(&payload, bit) {
                MARK_ONE
            } else {
                MARK_ZERO
            };
            for y in cy * CELL..(cy + 1) * CELL {
                for x in cx * CELL..(cx + 1) * CELL {
                    let at = (y * TILE_SIZE + x) * 4;
                    tile.pixels[at..at + 4].copy_from_slice(&[shade, shade, shade, 0xFF]);
                }
            }
        }
    }
}

/// Read the mark back out of the pixels by majority vote per bit.
pub fn read_mark(tile: &RgbaTile) -> TileMark {
    let mut votes = [0i32; MARK_BITS];
    for cy in 0..CELLS {
        for cx in 0..CELLS {
            let Some(bit) = cell_bit(cx, cy) else {
                continue;
            };
            let at = ((cy * CELL + 1) * TILE_SIZE + cx * CELL + 1) * 4;
            votes[bit] += if tile.pixels[at] >= 0x80 { 1 } else { -1 };
        }
    }
    let mut payload = [0u8; 16];
    for (bit, vote) in votes.iter().enumerate() {
        if *vote > 0 {
            payload[bit / 8] |= 0x80 >> (bit % 8);
        }
    }
    TileMark::from_payload(payload)
}

/// Whether every pixel of every mark cell carries exactly `mark`.
pub fn carries_mark(tile: &RgbaTile, mark: &TileMark) -> bool {
    let payload = mark.payload();
    (0..CELLS).all(|cy| {
        (0..CELLS).all(|cx| {
            let Some(bit) = cell_bit(cx, cy) else {
                return true;
            };
            let shade = if payload_bit(&payload, bit) {
                MARK_ONE
            } else {
                MARK_ZERO
            };
            (cy * CELL..(cy + 1) * CELL).all(|y| {
                (cx * CELL..(cx + 1) * CELL)
                    .all(|x| tile.pixel(x, y) == Some([shade, shade, shade, 0xFF]))
            })
        })
    })
}

/// Encode a tile for the wire: a four-byte magic and the raw RGBA raster.
pub fn encode_tile(tile: &RgbaTile) -> Vec<u8> {
    let mut out = Vec::with_capacity(MAGIC.len() + TILE_BYTES);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&tile.pixels);
    out
}

/// Decode a tile produced by [`encode_tile`].
pub fn decode_tile(bytes: &[u8]) -> Option<RgbaTile> {
    let pixels = bytes.strip_prefix(MAGIC.as_slice())?;
    RgbaTile::new(pixels.to_vec())
}

/// The link session a tile is rendered for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TileViewer {
    pub session_mac: Mac32,
    pub link_id: LinkId,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct TileKey {
    scope: DriveScope,
    session_mac: Mac32,
    link_id: Uuid,
    generation: u64,
    item_id: Uuid,
    version: Uuid,
    coord: TileCoord,
}

/// Serves watermarked tiles and nothing else.
pub struct TileService {
    source: Arc<dyn TileSource>,
    keys: ShareKeys,
    clock: Arc<dyn Clock>,
    max_cached: usize,
    cache: Mutex<HashMap<TileKey, Vec<u8>>>,
}

impl TileService {
    pub fn new(
        source: Arc<dyn TileSource>,
        keys: ShareKeys,
        clock: Arc<dyn Clock>,
        max_cached: usize,
    ) -> Self {
        Self {
            source,
            keys,
            clock,
            max_cached,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// The mark this viewer's tiles carry when rendered now.
    pub fn mark_for(&self, viewer: &TileViewer) -> TileMark {
        let digest = self.keys.watermark(&viewer.session_mac, viewer.link_id.0);
        let mut pseudonym = [0u8; 8];
        pseudonym.copy_from_slice(&digest[..8]);
        TileMark {
            pseudonym,
            rendered_at: self.clock.now(),
        }
    }

    /// Serve one tile of exactly the version the client asked for. Only the item's
    /// current version is served: any other version, older ones included, is hidden.
    pub fn serve_version(
        &self,
        permit: Permit,
        scope: DriveScope,
        viewer: &TileViewer,
        requested: VersionId,
        coord: TileCoord,
    ) -> Result<Vec<u8>, Denied> {
        if permit.version() != Some(requested) {
            return Err(Denied::Hidden);
        }
        self.serve(permit, scope, viewer, coord)
    }

    /// Serve one encoded, watermarked tile of the item's current version. The permit must
    /// come from a fresh primary check for this tile and is consumed here. The version is
    /// the one that check read for `permit.item_id()`, never a caller-supplied one.
    pub fn serve(
        &self,
        permit: Permit,
        scope: DriveScope,
        viewer: &TileViewer,
        coord: TileCoord,
    ) -> Result<Vec<u8>, Denied> {
        if permit.action() != ShareAction::Tile {
            return Err(Denied::Forbidden);
        }
        // Tiles are a link-session surface. An account permit carries no generation.
        let Some(generation) = permit.generation() else {
            return Err(Denied::Forbidden);
        };
        if !coord.is_valid() {
            return Err(Denied::Hidden);
        }
        // The permit is good only for the session that passed the check, in its own
        // workspace. A tile is never stamped or cached for another viewer.
        let same_session = permit.session().is_some_and(|session| {
            session.scope == scope
                && session.link_id == viewer.link_id
                && session.session_mac == viewer.session_mac
        });
        if !same_session {
            return Err(Denied::Hidden);
        }
        // An item without content has no tiles.
        let Some(version) = permit.version() else {
            return Err(Denied::Hidden);
        };
        let key = TileKey {
            scope,
            session_mac: viewer.session_mac,
            link_id: viewer.link_id.0,
            generation,
            item_id: permit.item_id().0,
            version: version.0,
            coord,
        };
        if let Some(hit) = self.lock().get(&key) {
            return Ok(hit.clone());
        }
        let mut tile = self
            .source
            .render(scope, permit.item_id(), version, coord)
            .map_err(|_| Denied::Unavailable)?;
        stamp(&mut tile, &self.mark_for(viewer));
        let encoded = encode_tile(&tile);
        let mut cache = self.lock();
        if cache.len() >= self.max_cached {
            cache.clear();
        }
        if self.max_cached > 0 {
            cache.insert(key, encoded.clone());
        }
        Ok(encoded)
    }

    /// Drop every cached tile of a link (revocation, rotation or policy change).
    pub fn purge_link(&self, link_id: LinkId) {
        self.lock().retain(|key, _| key.link_id != link_id.0);
    }

    /// Cached tiles right now.
    pub fn cached(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<TileKey, Vec<u8>>> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark() -> TileMark {
        TileMark {
            pseudonym: [0xA5, 0x3C, 0x00, 0xFF, 0x12, 0x34, 0x56, 0x78],
            rendered_at: UnixTime(1_800_000_123),
        }
    }

    #[test]
    fn every_mark_bit_is_carried_by_a_cell() {
        let mut carriers = [0u32; MARK_BITS];
        for cy in 0..CELLS {
            for cx in 0..CELLS {
                if let Some(bit) = cell_bit(cx, cy) {
                    carriers[bit] += 1;
                }
            }
        }
        assert!(carriers.iter().all(|count| *count >= 1), "{carriers:?}");
    }

    #[test]
    fn stamped_pixels_carry_the_pseudonym_and_time_on_any_background() {
        for background in [[0, 0, 0, 255], [255, 255, 255, 255], [90, 140, 200, 255]] {
            let clean = RgbaTile::filled(background);
            let mut tile = clean.clone();
            stamp(&mut tile, &mark());
            assert_ne!(tile, clean);
            assert_eq!(read_mark(&tile), mark());
            assert!(carries_mark(&tile, &mark()));
            assert!(!carries_mark(&clean, &mark()));
            // Pixels off the diagonals are untouched.
            assert_eq!(tile.pixel(5, 0), Some(background));
            // The mark runs diagonally: the first cell of rows 0 and 8 is marked.
            for (x, y) in [(0, 0), (0, 8 * CELL), (8 * CELL, 0)] {
                let [r, g, b, a] = tile.pixel(x, y).expect("pixel");
                assert!(r == g && g == b && a == 0xFF && (r == MARK_ONE || r == MARK_ZERO));
            }
        }
    }

    #[test]
    fn a_different_session_or_time_is_a_different_mark() {
        let mut tile = RgbaTile::filled([40, 40, 40, 255]);
        stamp(&mut tile, &mark());
        let other = TileMark {
            pseudonym: [1; 8],
            ..mark()
        };
        assert!(!carries_mark(&tile, &other));
        let later = TileMark {
            rendered_at: UnixTime(mark().rendered_at.secs() + 1),
            ..mark()
        };
        assert!(!carries_mark(&tile, &later));
    }

    #[test]
    fn encoding_round_trips_and_rejects_other_bytes() {
        let mut tile = RgbaTile::filled([7, 8, 9, 255]);
        stamp(&mut tile, &mark());
        let encoded = encode_tile(&tile);
        assert_eq!(decode_tile(&encoded), Some(tile));
        assert_eq!(decode_tile(&encoded[..encoded.len() - 1]), None);
        assert_eq!(decode_tile(b"MKT0"), None);
        assert!(RgbaTile::new(vec![0; 16]).is_none());
    }

    #[test]
    fn tile_addresses_are_bounded() {
        let ok = TileCoord {
            page: 0,
            level: 3,
            x: 7,
            y: 7,
        };
        assert!(ok.is_valid());
        assert!(!TileCoord { x: 8, ..ok }.is_valid());
        assert!(!TileCoord { y: 8, ..ok }.is_valid());
        assert!(!TileCoord {
            level: MAX_TILE_LEVEL + 1,
            ..ok
        }
        .is_valid());
        assert!(!TileCoord {
            page: MAX_TILE_PAGE + 1,
            ..ok
        }
        .is_valid());
    }
}
