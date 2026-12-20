//! Shell-realm Wathaeq telemetry test verifying cache hit/evict events and zero leakage.
//!
//! This is the only test in its binary so the scoped subscriber sees every callsite.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::frame::Viewport;
use maktab_protocol::web::pdf::{CropKey, PageSlotId, RegionPx, TileKey, TILE_SIZE_PX};
use maktab_web::wathaeq::{TileCache, TileCacheKey};

const PROBE_TEXT: &str = "SHELL_SENSITIVE_PDF_QUERY_449";

#[test]
fn shell_tile_cache_telemetry_emits_only_allowlisted_pdf_fields() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();

    tracing::subscriber::with_default(subscriber, || {
        let mut cache = TileCache::new(2 * 1024 * 1024, 1024 * 1024);
        let tile_bytes = TILE_SIZE_PX as usize * TILE_SIZE_PX as usize * 4;
        let key = |x: u32| {
            TileCacheKey::new(
                TileKey {
                    slot: PageSlotId([3; 16]),
                    rev: 0,
                    scale_q: Viewport::UNIT_SCALE,
                    rotation: 0,
                    crop: CropKey {
                        x0_q: 0,
                        y0_q: 0,
                        x1_q: 61_200,
                        y1_q: 79_200,
                    },
                    x,
                    y: 0,
                    options: 0,
                    font_epoch: 1,
                },
                RegionPx {
                    left: x * TILE_SIZE_PX,
                    top: 0,
                    width: TILE_SIZE_PX,
                    height: TILE_SIZE_PX,
                    bleed: 1,
                },
            )
        };
        cache.admit(key(0), tile_bytes).unwrap();
        cache.admit(key(1), tile_bytes).unwrap();
        assert!(cache.touch(&key(0)));
        cache.admit(key(2), tile_bytes).unwrap();
        tracing::info!(
            name: "pdf.tile",
            engine = "wathaeq",
            op_kind = "tile",
            cache_outcome = "hit",
            probe_field = PROBE_TEXT,
            "redaction probe"
        );
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let output = std::fs::read_to_string(entry.path()).unwrap();
    assert!(!output.contains(PROBE_TEXT));

    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events
        .iter()
        .any(|e| e["event"] == "pdf.tile" && e["cache_outcome"] == "hit"));
    assert!(events
        .iter()
        .any(|e| e["event"] == "pdf.tile" && e["cache_outcome"] == "evicted"));
    for ev in &events {
        assert!(ev.get("probe_field").is_none());
    }
}
