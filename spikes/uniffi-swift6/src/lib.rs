//! Wave 0 S00-03 Mobile FFI Spike:
//! - Validates UniFFI generated Swift bindings under Swift 6 strict concurrency.
//! - Validates `aarch64-linux-android` 16 KiB ELF `LOAD` page alignment.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

uniffi::setup_scaffolding!();

/// Maximum tile pixel count permitted per mobile render lease (4 MP = 16 MiB RGBA).
pub const MAX_MOBILE_TILE_PIXELS: u64 = 2_048 * 2_048;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TileRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TileLease {
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub byte_len: u64,
    pub region_tag: String,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MobileSpikeError {
    #[error("document handle has been closed")]
    Closed,
    #[error("invalid page index {page} (page count {page_count})")]
    InvalidPage { page: u32, page_count: u32 },
    #[error("tile pixel budget exceeded ({pixels} > {limit})")]
    TileBudgetExceeded { pixels: u64, limit: u64 },
    #[error("empty tile dimensions")]
    EmptyTile,
}

#[uniffi::export(with_foreign)]
pub trait ProgressObserver: Send + Sync {
    fn on_progress(&self, completed: u32, total: u32);
}

#[derive(uniffi::Object)]
pub struct MobileDocumentHandle {
    region_tag: String,
    pages: u32,
    closed: AtomicBool,
}

#[uniffi::export]
impl MobileDocumentHandle {
    #[uniffi::constructor]
    pub fn open(region_tag: String, pages: u32) -> Result<Arc<Self>, MobileSpikeError> {
        if pages == 0 {
            return Err(MobileSpikeError::InvalidPage {
                page: 0,
                page_count: 0,
            });
        }
        Ok(Arc::new(Self {
            region_tag,
            pages,
            closed: AtomicBool::new(false),
        }))
    }

    pub fn page_count(&self) -> u32 {
        self.pages
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub fn lease_tile(
        &self,
        page: u32,
        rect: TileRect,
        observer: Option<Arc<dyn ProgressObserver>>,
    ) -> Result<TileLease, MobileSpikeError> {
        self.validate_request(page, &rect)?;
        if let Some(obs) = observer {
            obs.on_progress(1, 2);
            obs.on_progress(2, 2);
        }
        let stride_bytes =
            rect.width
                .checked_mul(4)
                .ok_or(MobileSpikeError::TileBudgetExceeded {
                    pixels: u64::MAX,
                    limit: MAX_MOBILE_TILE_PIXELS,
                })?;
        let byte_len = u64::from(stride_bytes) * u64::from(rect.height);
        Ok(TileLease {
            width: rect.width,
            height: rect.height,
            stride_bytes,
            byte_len,
            region_tag: self.region_tag.clone(),
        })
    }

    pub async fn render_tile_async(
        &self,
        page: u32,
        rect: TileRect,
    ) -> Result<Vec<u8>, MobileSpikeError> {
        self.validate_request(page, &rect)?;
        let len = (rect.width as usize)
            .saturating_mul(rect.height as usize)
            .saturating_mul(4);
        // Deterministic synthetic RGBA tile payload capped to a compact preview buffer in spike.
        Ok(vec![0xFF; len.min(4_096)])
    }
}

impl MobileDocumentHandle {
    fn validate_request(&self, page: u32, rect: &TileRect) -> Result<(), MobileSpikeError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(MobileSpikeError::Closed);
        }
        if page >= self.pages {
            return Err(MobileSpikeError::InvalidPage {
                page,
                page_count: self.pages,
            });
        }
        if rect.width == 0 || rect.height == 0 {
            return Err(MobileSpikeError::EmptyTile);
        }
        let pixels = u64::from(rect.width) * u64::from(rect.height);
        if pixels > MAX_MOBILE_TILE_PIXELS {
            return Err(MobileSpikeError::TileBudgetExceeded {
                pixels,
                limit: MAX_MOBILE_TILE_PIXELS,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    struct CountingObserver(AtomicU32);
    impl ProgressObserver for CountingObserver {
        fn on_progress(&self, completed: u32, _total: u32) {
            self.0.store(completed, Ordering::SeqCst);
        }
    }

    #[test]
    fn enforces_tile_budget_and_close_semantics() {
        let doc = MobileDocumentHandle::open("me-ksa".to_string(), 3).unwrap();
        assert_eq!(doc.page_count(), 3);

        let obs = Arc::new(CountingObserver(AtomicU32::new(0)));
        let lease = doc
            .lease_tile(
                0,
                TileRect {
                    x: 0,
                    y: 0,
                    width: 512,
                    height: 512,
                },
                Some(obs.clone()),
            )
            .unwrap();
        assert_eq!(lease.byte_len, 512 * 512 * 4);
        assert_eq!(lease.region_tag, "me-ksa");
        assert_eq!(obs.0.load(Ordering::SeqCst), 2);

        let over = doc.lease_tile(
            0,
            TileRect {
                x: 0,
                y: 0,
                width: 4096,
                height: 4096,
            },
            None,
        );
        assert!(matches!(
            over,
            Err(MobileSpikeError::TileBudgetExceeded { .. })
        ));

        doc.close();
        let closed = doc.lease_tile(
            0,
            TileRect {
                x: 0,
                y: 0,
                width: 64,
                height: 64,
            },
            None,
        );
        assert!(matches!(closed, Err(MobileSpikeError::Closed)));
    }
}
