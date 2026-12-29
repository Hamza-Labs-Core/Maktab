//! A host in Rust: it does what the Swift and Kotlin hosts do, through the same doors.

#![allow(dead_code)]

use maktab_mobile::pixels::{mk_acquire_v1, mk_release_v1, MkPixelsV1, MK_OK};
use maktab_mobile::session::{DocumentInfo, MobileEvent, PlannedTile, Viewport};
use maktab_mobile::tiles::TileKey;
use maktab_mobile::{
    DocumentSource, EngineKind, MobileError, MobileRuntime, MobileSession, RuntimeConfig,
};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const KEY: [u8; 32] = [7; 32];

pub struct Host {
    low_memory: bool,
    pub folder: tempfile::TempDir,
    pub runtime: Arc<MobileRuntime>,
}

pub fn config(folder: &Path, low_memory: bool) -> RuntimeConfig {
    let path = |name: &str| folder.join(name).to_str().unwrap().to_owned();
    RuntimeConfig {
        staging_dir: path("staging"),
        state_dir: path("state"),
        device_key: Some(KEY.to_vec()),
        low_memory,
        region: "me-ksa".into(),
        account_id: None,
        trust_list_key: None,
    }
}

impl Host {
    pub fn new(low_memory: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let runtime = MobileRuntime::new(config(folder.path(), low_memory)).unwrap();
        Self {
            low_memory,
            folder,
            runtime,
        }
    }

    /// The app was ended and starts again with the same files.
    pub fn restart(self) -> Self {
        let Self {
            low_memory,
            folder,
            runtime,
        } = self;
        runtime.close();
        drop(runtime);
        let runtime = MobileRuntime::new(config(folder.path(), low_memory)).unwrap();
        Self {
            low_memory,
            folder,
            runtime,
        }
    }

    pub fn sample(&self, engine: EngineKind, arabic: bool) -> Arc<MobileSession> {
        self.runtime
            .open_document(DocumentSource::Sample { engine, arabic }, None)
            .unwrap()
    }

    /// Put a file where the host puts a picked one.
    pub fn stage(&self, bytes: &[u8]) -> String {
        let id = self.runtime.new_staged_name().unwrap();
        let staging = self.folder.path().join("staging");
        let part = staging.join(format!("{id}.part"));
        std::fs::write(&part, bytes).unwrap();
        std::fs::rename(&part, staging.join(&id)).unwrap();
        id
    }

    pub fn staged(&self, id: &str) -> Vec<u8> {
        std::fs::read(self.folder.path().join("staging").join(id)).unwrap()
    }

    pub fn open_staged(&self, id: &str) -> Result<Arc<MobileSession>, MobileError> {
        self.runtime
            .open_document(DocumentSource::Staged { id: id.into() }, None)
    }
}

/// Wait until every page is laid out.
pub fn settled(session: &MobileSession) -> DocumentInfo {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let info = session.info();
        if info.complete {
            // The change that came with the last page.
            let _seen = session.poll_events(1, 0).unwrap();
            return info;
        }
        assert!(Instant::now() < until, "layout takes too long");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A picture made of tiles.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let at = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba[at..at + 4].try_into().unwrap()
    }

    /// How many pixels are not the colour of the first one.
    pub fn ink(&self) -> usize {
        let paper = self.pixel(0, 0);
        self.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| **pixel != paper)
            .count()
    }
}

/// Exchange a ticket for a copy of its pixels, as Core Graphics does without the copy.
#[allow(unsafe_code)]
pub fn take(session: u64, ticket: u64) -> Picture {
    let mut pixels = MkPixelsV1::empty();
    // SAFETY: `pixels` is a live, writable descriptor that nothing else uses.
    assert_eq!(
        unsafe { mk_acquire_v1(session, ticket, &mut pixels) },
        MK_OK
    );
    assert_eq!(
        pixels.byte_len,
        u64::from(pixels.stride_bytes) * u64::from(pixels.height)
    );
    assert_eq!(pixels.stride_bytes, pixels.width * 4);
    // SAFETY: the lease was acquired above and is released below, so the core keeps
    // `byte_len` readable bytes at `data` that nobody writes.
    let bytes = unsafe { std::slice::from_raw_parts(pixels.data, pixels.byte_len as usize) };
    let rgba = bytes.to_vec();
    assert_eq!(mk_release_v1(pixels.lease_id), MK_OK);
    Picture {
        width: pixels.width,
        height: pixels.height,
        rgba,
    }
}

/// Draw a part of a surface tile by tile, the way a screen does.
pub fn draw(
    session: &MobileSession,
    surface: u32,
    zoom_milli: u32,
    view: (u32, u32, u32, u32),
    generation: u64,
) -> Picture {
    let mut held: Vec<TileKey> = Vec::new();
    let mut picture = None;
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        let plan = session
            .request_viewport(Viewport {
                surface,
                zoom_milli,
                x: view.0,
                y: view.1,
                width: view.2,
                height: view.3,
                generation,
                prefetch: false,
                held: held.clone(),
            })
            .unwrap();
        let picture = picture.get_or_insert_with(|| {
            let width = view.2.min(plan.surface_width - view.0);
            let height = view.3.min(plan.surface_height - view.1);
            Picture {
                width,
                height,
                rgba: vec![0; width as usize * height as usize * 4],
            }
        });
        if held.len() == plan.tiles.len() {
            break;
        }
        assert!(Instant::now() < until, "tiles take too long");
        for event in session.poll_events(16, 1_000).unwrap() {
            match event {
                MobileEvent::TileReady {
                    tile,
                    ticket,
                    generation: of,
                    ..
                } => {
                    assert_eq!(of, generation);
                    let place = plan.tiles.iter().find(|planned| planned.tile == tile);
                    let tile_picture = take(session.id(), ticket);
                    paste(picture, view, place.unwrap(), &tile_picture);
                    held.push(tile);
                }
                MobileEvent::TileFailed { error, tile, .. } => panic!("{tile:?} {error:?}"),
                MobileEvent::DocumentChanged { redraw, .. } => {
                    if redraw {
                        held.clear();
                    }
                }
            }
        }
    }
    picture.unwrap()
}

fn paste(into: &mut Picture, view: (u32, u32, u32, u32), place: &PlannedTile, tile: &Picture) {
    assert_eq!((place.width, place.height), (tile.width, tile.height));
    for row in 0..tile.height {
        for col in 0..tile.width {
            let (x, y) = (place.x + col, place.y + row);
            if x < view.0 || y < view.1 || x - view.0 >= into.width || y - view.1 >= into.height {
                continue;
            }
            let to = ((y - view.1) as usize * into.width as usize + (x - view.0) as usize) * 4;
            into.rgba[to..to + 4].copy_from_slice(&tile.pixel(col, row));
        }
    }
}
