//! Wave 0 S00-03 CRDT Spike: Loro vs Yrs 500k-cell sparse Jadawel workbook benchmark
//! and 1,000-op concurrent convergence harness.
#![forbid(unsafe_code)]

use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Instant;

/// Canonical benchmark report emitted as JSON by the spike CLI.
#[derive(Debug, Clone, Serialize)]
pub struct BenchReport {
    pub engine: &'static str,
    pub target: &'static str,
    pub logical_rows: usize,
    pub logical_cols: usize,
    pub cells_per_row: usize,
    pub density_pct: f64,
    pub total_cells: usize,
    pub build_ms: u64,
    pub snapshot_bytes: usize,
    pub cold_load_ms: u64,
    pub loaded_rows: usize,
    pub loaded_cells: usize,
    pub concurrent_ops: usize,
    pub concurrent_ms: u64,
    pub converged: bool,
    pub converged_rows: usize,
    pub converged_cells: usize,
    pub canonical_hash: String,
    pub peak_rss_kib: Option<u64>,
    pub wasm_linear_memory_kib: Option<u64>,
}

/// Deterministic 64-bit FNV-1a canonical state hash over ordered `rows` and sorted `cells`.
pub fn hash_workbook_state<'a>(
    rows: impl Iterator<Item = &'a str>,
    cells: &BTreeMap<String, String>,
) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let prime: u64 = 0x0000_0100_0000_01b3;

    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(prime);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(prime);
    };

    feed(b"rows");
    for row_id in rows {
        feed(row_id.as_bytes());
    }
    feed(b"cells");
    for (k, v) in cells {
        feed(k.as_bytes());
        feed(v.as_bytes());
    }
    format!("{hash:016x}")
}

/// Deterministic sparse column coordinate for slot `slot` in `row` within `logical_cols`.
/// Uses a coprime stride (`17`) when `logical_cols` is a multiple of 2/5 (e.g., 200) so all
/// `cells_per_row` slots in a row land on distinct sparse columns.
fn sparse_col(row: usize, slot: usize, logical_cols: usize) -> usize {
    let stride = if logical_cols.is_multiple_of(17) {
        13
    } else {
        17
    };
    (row.wrapping_mul(19).wrapping_add(slot.wrapping_mul(stride))) % logical_cols
}

/// Deterministic cell value covering formulas, numbers, Arabic RTL, and English strings.
fn cell_value(row: usize, col: usize) -> String {
    match (row + col) % 4 {
        0 => format!("{}", (row as i64) * 100 + (col as i64)),
        1 => format!("=SUM(R{row}C1:R{row}C{col})"),
        2 => format!("بند الميزانية {row}-{col}"),
        _ => format!("Budget Item {row}-{col}"),
    }
}

/// Read peak native RSS in KiB on Linux via `/proc/self/status` (`VmHWM`).
pub fn current_peak_rss_kib() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                return Some(kib);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Read current WASM linear memory in KiB (64 KiB per WebAssembly memory page).
pub fn current_wasm_memory_kib() -> Option<u64> {
    #[cfg(target_arch = "wasm32")]
    {
        let pages = core::arch::wasm32::memory_size::<0>() as u64;
        Some(pages.saturating_mul(64))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

pub fn current_target_name() -> &'static str {
    if cfg!(target_arch = "wasm32") {
        "wasm32"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "other"
    }
}

fn validate_sparse_shape(
    logical_rows: usize,
    logical_cols: usize,
    cells_per_row: usize,
) -> Result<f64, String> {
    if logical_rows == 0 || logical_cols == 0 || cells_per_row == 0 {
        return Err("logical_rows, logical_cols, and cells_per_row must be > 0".to_string());
    }
    if cells_per_row > logical_cols {
        return Err(format!(
            "cells_per_row ({cells_per_row}) cannot exceed logical_cols ({logical_cols})"
        ));
    }
    let density = (cells_per_row as f64 / logical_cols as f64) * 100.0;
    Ok(density)
}

#[cfg(feature = "loro-engine")]
pub mod loro_bench {
    use super::*;
    use loro::{ExportMode, LoroDoc, LoroValue};

    fn canonical_state(doc: &LoroDoc) -> (Vec<String>, BTreeMap<String, String>) {
        let mut rows = Vec::new();
        let mut cells = BTreeMap::new();
        if let LoroValue::Map(root) = doc.get_deep_value() {
            if let Some(LoroValue::List(row_list)) = root.get("rows") {
                rows.reserve(row_list.len());
                for item in row_list.iter() {
                    if let LoroValue::String(s) = item {
                        rows.push(s.as_ref().to_string());
                    }
                }
            }
            if let Some(LoroValue::Map(cell_map)) = root.get("cells") {
                for (k, v) in cell_map.iter() {
                    if let LoroValue::String(s) = v {
                        cells.insert(k.clone(), s.as_ref().to_string());
                    }
                }
            }
        }
        (rows, cells)
    }

    pub fn canonical_hash(doc: &LoroDoc) -> (usize, usize, String) {
        let (rows, cells) = canonical_state(doc);
        let h = hash_workbook_state(rows.iter().map(String::as_str), &cells);
        (rows.len(), cells.len(), h)
    }

    pub fn run_concurrent_convergence(
        ops_per_peer: usize,
    ) -> Result<(bool, usize, usize, String), String> {
        let base = LoroDoc::new();
        base.set_peer_id(1).map_err(|e| format!("{e:?}"))?;
        let base_rows = base.get_list("rows");
        let base_cells = base.get_map("cells");
        for r in 0..50 {
            base_rows
                .insert(r, format!("r_init_{r:04}").as_str())
                .map_err(|e| format!("{e:?}"))?;
            base_cells
                .insert(
                    &format!("r_init_{r:04}:c0"),
                    format!("تقرير الميزانية {r}").as_str(),
                )
                .map_err(|e| format!("{e:?}"))?;
        }
        base.commit();
        let snapshot = base
            .export(ExportMode::Snapshot)
            .map_err(|e| format!("{e:?}"))?;

        let peer_a = LoroDoc::new();
        peer_a.set_peer_id(101).map_err(|e| format!("{e:?}"))?;
        peer_a.import(&snapshot).map_err(|e| format!("{e:?}"))?;

        let peer_b = LoroDoc::new();
        peer_b.set_peer_id(202).map_err(|e| format!("{e:?}"))?;
        peer_b.import(&snapshot).map_err(|e| format!("{e:?}"))?;

        let base_vv = peer_a.oplog_vv();
        let half = ops_per_peer / 2;

        // Peer A: half row inserts + half cell edits (including overlapping keys).
        {
            let rows = peer_a.get_list("rows");
            let cells = peer_a.get_map("cells");
            for i in 0..half {
                let idx = (i * 7) % (rows.len() + 1);
                let row_id = format!("r_a_{i:04}");
                rows.insert(idx, row_id.as_str())
                    .map_err(|e| format!("{e:?}"))?;
                cells
                    .insert(&format!("{row_id}:c0"), format!("A-{i}").as_str())
                    .map_err(|e| format!("{e:?}"))?;
            }
            for i in 0..(ops_per_peer - half) {
                let target_row = format!("r_init_{:04}", i % 50);
                cells
                    .insert(
                        &format!("{target_row}:c{}", (i % 5) + 1),
                        format!("=SUM(A1:A{})", i + 1).as_str(),
                    )
                    .map_err(|e| format!("{e:?}"))?;
            }
            peer_a.commit();
        }

        // Peer B: half row inserts + half cell edits (overlapping keys with Peer A).
        {
            let rows = peer_b.get_list("rows");
            let cells = peer_b.get_map("cells");
            for i in 0..half {
                let idx = (i * 11) % (rows.len() + 1);
                let row_id = format!("r_b_{i:04}");
                rows.insert(idx, row_id.as_str())
                    .map_err(|e| format!("{e:?}"))?;
                cells
                    .insert(&format!("{row_id}:c0"), format!("ب-{i}").as_str())
                    .map_err(|e| format!("{e:?}"))?;
            }
            for i in 0..(ops_per_peer - half) {
                let target_row = format!("r_init_{:04}", i % 50);
                cells
                    .insert(
                        &format!("{target_row}:c{}", (i % 5) + 1),
                        format!("=AVERAGE(B1:B{})", i + 1).as_str(),
                    )
                    .map_err(|e| format!("{e:?}"))?;
            }
            peer_b.commit();
        }

        let delta_a = peer_a
            .export(ExportMode::updates(&base_vv))
            .map_err(|e| format!("{e:?}"))?;
        let delta_b = peer_b
            .export(ExportMode::updates(&base_vv))
            .map_err(|e| format!("{e:?}"))?;

        peer_a.import(&delta_b).map_err(|e| format!("{e:?}"))?;
        peer_b.import(&delta_a).map_err(|e| format!("{e:?}"))?;

        let (rows_a, cells_a, hash_a) = canonical_hash(&peer_a);
        let (rows_b, cells_b, hash_b) = canonical_hash(&peer_b);
        let converged = rows_a == rows_b && cells_a == cells_b && hash_a == hash_b;
        Ok((converged, rows_a, cells_a, hash_a))
    }

    pub fn run_benchmark(
        logical_rows: usize,
        logical_cols: usize,
        cells_per_row: usize,
        concurrent_ops: usize,
    ) -> Result<BenchReport, String> {
        let density_pct = validate_sparse_shape(logical_rows, logical_cols, cells_per_row)?;
        let total_cells = logical_rows * cells_per_row;
        let t_build = Instant::now();
        let doc = LoroDoc::new();
        doc.set_peer_id(1).map_err(|e| format!("{e:?}"))?;
        let rows = doc.get_list("rows");
        let cells = doc.get_map("cells");
        for r in 0..logical_rows {
            let row_id = format!("r{r:06}");
            rows.insert(r, row_id.as_str())
                .map_err(|e| format!("{e:?}"))?;
            for slot in 0..cells_per_row {
                let c = sparse_col(r, slot, logical_cols);
                let key = format!("{row_id}:c{c:03}");
                let val = cell_value(r, c);
                cells
                    .insert(&key, val.as_str())
                    .map_err(|e| format!("{e:?}"))?;
            }
        }
        doc.commit();
        let snapshot = doc
            .export(ExportMode::Snapshot)
            .map_err(|e| format!("{e:?}"))?;
        let build_ms = t_build.elapsed().as_millis() as u64;
        let snapshot_bytes = snapshot.len();
        drop(doc);

        let t_load = Instant::now();
        let cold = LoroDoc::new();
        cold.import(&snapshot).map_err(|e| format!("{e:?}"))?;
        let loaded_rows = cold.get_list("rows").len();
        let loaded_cells = cold.get_map("cells").len();
        let cold_load_ms = t_load.elapsed().as_millis() as u64;
        drop(cold);

        let t_conc = Instant::now();
        let (converged, converged_rows, converged_cells, canonical_hash) =
            run_concurrent_convergence(concurrent_ops / 2)?;
        let concurrent_ms = t_conc.elapsed().as_millis() as u64;

        Ok(BenchReport {
            engine: "loro",
            target: current_target_name(),
            logical_rows,
            logical_cols,
            cells_per_row,
            density_pct,
            total_cells,
            build_ms,
            snapshot_bytes,
            cold_load_ms,
            loaded_rows,
            loaded_cells,
            concurrent_ops,
            concurrent_ms,
            converged,
            converged_rows,
            converged_cells,
            canonical_hash,
            peak_rss_kib: current_peak_rss_kib(),
            wasm_linear_memory_kib: current_wasm_memory_kib(),
        })
    }
}

#[cfg(feature = "yrs-engine")]
pub mod yrs_bench {
    use super::*;
    use yrs::updates::decoder::Decode;
    use yrs::{Any, Array, Doc, Map, Out, ReadTxn, StateVector, Transact, Update};

    fn canonical_state(doc: &Doc) -> (Vec<String>, BTreeMap<String, String>) {
        let rows_ref = doc.get_or_insert_array("rows");
        let cells_ref = doc.get_or_insert_map("cells");
        let txn = doc.transact();
        let mut rows = Vec::with_capacity(rows_ref.len(&txn) as usize);
        for item in rows_ref.iter(&txn) {
            if let Out::Any(Any::String(s)) = item {
                rows.push(s.to_string());
            }
        }
        let mut cells = BTreeMap::new();
        for (k, v) in cells_ref.iter(&txn) {
            if let Out::Any(Any::String(s)) = v {
                cells.insert(k.to_string(), s.to_string());
            }
        }
        (rows, cells)
    }

    pub fn canonical_hash(doc: &Doc) -> (usize, usize, String) {
        let (rows, cells) = canonical_state(doc);
        let h = hash_workbook_state(rows.iter().map(String::as_str), &cells);
        (rows.len(), cells.len(), h)
    }

    pub fn run_concurrent_convergence(
        ops_per_peer: usize,
    ) -> Result<(bool, usize, usize, String), String> {
        let base = Doc::with_client_id(1);
        let base_rows = base.get_or_insert_array("rows");
        let base_cells = base.get_or_insert_map("cells");
        {
            let mut txn = base.transact_mut();
            for r in 0..50 {
                base_rows.insert(&mut txn, r as u32, format!("r_init_{r:04}"));
                base_cells.insert(
                    &mut txn,
                    format!("r_init_{r:04}:c0"),
                    format!("تقرير الميزانية {r}"),
                );
            }
        }
        let snapshot = base
            .transact()
            .encode_state_as_update_v1(&StateVector::default());

        let peer_a = Doc::with_client_id(101);
        {
            let update = Update::decode_v1(&snapshot).map_err(|e| format!("{e:?}"))?;
            peer_a
                .transact_mut()
                .apply_update(update)
                .map_err(|e| format!("{e:?}"))?;
        }
        let peer_b = Doc::with_client_id(202);
        {
            let update = Update::decode_v1(&snapshot).map_err(|e| format!("{e:?}"))?;
            peer_b
                .transact_mut()
                .apply_update(update)
                .map_err(|e| format!("{e:?}"))?;
        }

        let base_sv = peer_a.transact().state_vector();
        let half = ops_per_peer / 2;

        {
            let rows = peer_a.get_or_insert_array("rows");
            let cells = peer_a.get_or_insert_map("cells");
            let mut txn = peer_a.transact_mut();
            for i in 0..half {
                let len = rows.len(&txn) as usize;
                let idx = (i * 7) % (len + 1);
                let row_id = format!("r_a_{i:04}");
                rows.insert(&mut txn, idx as u32, row_id.clone());
                cells.insert(&mut txn, format!("{row_id}:c0"), format!("A-{i}"));
            }
            for i in 0..(ops_per_peer - half) {
                let target_row = format!("r_init_{:04}", i % 50);
                cells.insert(
                    &mut txn,
                    format!("{target_row}:c{}", (i % 5) + 1),
                    format!("=SUM(A1:A{})", i + 1),
                );
            }
        }

        {
            let rows = peer_b.get_or_insert_array("rows");
            let cells = peer_b.get_or_insert_map("cells");
            let mut txn = peer_b.transact_mut();
            for i in 0..half {
                let len = rows.len(&txn) as usize;
                let idx = (i * 11) % (len + 1);
                let row_id = format!("r_b_{i:04}");
                rows.insert(&mut txn, idx as u32, row_id.clone());
                cells.insert(&mut txn, format!("{row_id}:c0"), format!("ب-{i}"));
            }
            for i in 0..(ops_per_peer - half) {
                let target_row = format!("r_init_{:04}", i % 50);
                cells.insert(
                    &mut txn,
                    format!("{target_row}:c{}", (i % 5) + 1),
                    format!("=AVERAGE(B1:B{})", i + 1),
                );
            }
        }

        let delta_a = peer_a.transact().encode_state_as_update_v1(&base_sv);
        let delta_b = peer_b.transact().encode_state_as_update_v1(&base_sv);

        {
            let u_b = Update::decode_v1(&delta_b).map_err(|e| format!("{e:?}"))?;
            peer_a
                .transact_mut()
                .apply_update(u_b)
                .map_err(|e| format!("{e:?}"))?;
        }
        {
            let u_a = Update::decode_v1(&delta_a).map_err(|e| format!("{e:?}"))?;
            peer_b
                .transact_mut()
                .apply_update(u_a)
                .map_err(|e| format!("{e:?}"))?;
        }

        let (rows_a, cells_a, hash_a) = canonical_hash(&peer_a);
        let (rows_b, cells_b, hash_b) = canonical_hash(&peer_b);
        let converged = rows_a == rows_b && cells_a == cells_b && hash_a == hash_b;
        Ok((converged, rows_a, cells_a, hash_a))
    }

    pub fn run_benchmark(
        logical_rows: usize,
        logical_cols: usize,
        cells_per_row: usize,
        concurrent_ops: usize,
    ) -> Result<BenchReport, String> {
        let density_pct = validate_sparse_shape(logical_rows, logical_cols, cells_per_row)?;
        let total_cells = logical_rows * cells_per_row;
        let t_build = Instant::now();
        let doc = Doc::with_client_id(1);
        let rows = doc.get_or_insert_array("rows");
        let cells = doc.get_or_insert_map("cells");
        {
            let mut txn = doc.transact_mut();
            for r in 0..logical_rows {
                let row_id = format!("r{r:06}");
                rows.insert(&mut txn, r as u32, row_id.clone());
                for slot in 0..cells_per_row {
                    let c = sparse_col(r, slot, logical_cols);
                    let key = format!("{row_id}:c{c:03}");
                    let val = cell_value(r, c);
                    cells.insert(&mut txn, key, val);
                }
            }
        }
        let snapshot = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let build_ms = t_build.elapsed().as_millis() as u64;
        let snapshot_bytes = snapshot.len();
        drop(doc);

        let t_load = Instant::now();
        let cold = Doc::with_client_id(2);
        let rows_ref = cold.get_or_insert_array("rows");
        let cells_ref = cold.get_or_insert_map("cells");
        {
            let update = Update::decode_v1(&snapshot).map_err(|e| format!("{e:?}"))?;
            cold.transact_mut()
                .apply_update(update)
                .map_err(|e| format!("{e:?}"))?;
        }
        let (loaded_rows, loaded_cells) = {
            let txn = cold.transact();
            (rows_ref.len(&txn) as usize, cells_ref.len(&txn) as usize)
        };
        let cold_load_ms = t_load.elapsed().as_millis() as u64;
        drop(cold);

        let t_conc = Instant::now();
        let (converged, converged_rows, converged_cells, canonical_hash) =
            run_concurrent_convergence(concurrent_ops / 2)?;
        let concurrent_ms = t_conc.elapsed().as_millis() as u64;

        Ok(BenchReport {
            engine: "yrs",
            target: current_target_name(),
            logical_rows,
            logical_cols,
            cells_per_row,
            density_pct,
            total_cells,
            build_ms,
            snapshot_bytes,
            cold_load_ms,
            loaded_rows,
            loaded_cells,
            concurrent_ops,
            concurrent_ms,
            converged,
            converged_rows,
            converged_cells,
            canonical_hash,
            peak_rss_kib: current_peak_rss_kib(),
            wasm_linear_memory_kib: current_wasm_memory_kib(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_coordinate_generator_produces_distinct_sparse_columns() {
        let mut cols = std::collections::HashSet::new();
        for slot in 0..10 {
            cols.insert(sparse_col(42, slot, 200));
        }
        assert_eq!(cols.len(), 10);
        assert!(cols.iter().all(|&c| c < 200));
    }

    #[cfg(feature = "loro-engine")]
    #[test]
    fn loro_concurrent_1000_ops_converge() {
        let (converged, rows, cells, hash) =
            loro_bench::run_concurrent_convergence(500).expect("loro convergence run");
        assert!(
            converged,
            "Loro replicas diverged after 1,000 concurrent ops"
        );
        assert_eq!(rows, 550);
        assert_eq!(cells, 600);
        assert_eq!(hash.len(), 16);
    }

    #[cfg(feature = "yrs-engine")]
    #[test]
    fn yrs_concurrent_1000_ops_converge() {
        let (converged, rows, cells, hash) =
            yrs_bench::run_concurrent_convergence(500).expect("yrs convergence run");
        assert!(
            converged,
            "Yrs replicas diverged after 1,000 concurrent ops"
        );
        assert_eq!(rows, 550);
        assert_eq!(cells, 600);
        assert_eq!(hash.len(), 16);
    }

    #[cfg(all(feature = "loro-engine", feature = "yrs-engine"))]
    #[test]
    fn loro_and_yrs_concurrent_1000_ops_match_canonical_hash() {
        let (l_conv, l_rows, l_cells, l_hash) =
            loro_bench::run_concurrent_convergence(500).expect("loro convergence run");
        let (y_conv, y_rows, y_cells, y_hash) =
            yrs_bench::run_concurrent_convergence(500).expect("yrs convergence run");
        assert!(l_conv && y_conv);
        assert_eq!((l_rows, l_cells), (550, 600));
        assert_eq!(
            (l_rows, l_cells, l_hash),
            (y_rows, y_cells, y_hash),
            "Loro and Yrs must converge to the exact same canonical state on the 1,000-op fixture"
        );
    }

    #[cfg(all(feature = "loro-engine", feature = "yrs-engine"))]
    #[test]
    fn loro_and_yrs_sparse_single_replica_state_hashes_match() {
        use loro::LoroDoc;
        use yrs::{Array, Doc, Map, Transact};

        let ldoc = LoroDoc::new();
        ldoc.set_peer_id(7).unwrap();
        let lrows = ldoc.get_list("rows");
        let lcells = ldoc.get_map("cells");

        let ydoc = Doc::with_client_id(7);
        let yrows = ydoc.get_or_insert_array("rows");
        let ycells = ydoc.get_or_insert_map("cells");
        let mut txn = ydoc.transact_mut();

        for r in 0..50 {
            let rid = format!("r{r:06}");
            lrows.insert(r, rid.as_str()).unwrap();
            yrows.insert(&mut txn, r as u32, rid.clone());
            for slot in 0..10 {
                let c = sparse_col(r, slot, 200);
                let k = format!("{rid}:c{c:03}");
                let v = cell_value(r, c);
                lcells.insert(&k, v.as_str()).unwrap();
                ycells.insert(&mut txn, k, v);
            }
        }
        ldoc.commit();
        drop(txn);

        let (lr, lc, lh) = loro_bench::canonical_hash(&ldoc);
        let (yr, yc, yh) = yrs_bench::canonical_hash(&ydoc);
        assert_eq!((lr, lc), (50, 500));
        assert_eq!((lr, lc, lh), (yr, yc, yh));
    }
}
