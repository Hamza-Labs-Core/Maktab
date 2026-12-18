# S00-01 — Cross-Repo Dependency Pin Convergence & Font Externalization

- **Epic:** Epic 0 — Wave 0 Foundations & Feasibility Gates
- **Wave:** Wave 0 (Blocking Prerequisite for Web, Mobile & Desktop)
- **Priority:** P0
- **Estimated Effort:** 4–6 engineering days
- **Dependencies:** None (all 5 repos clean on `main`)

## 1. Story Goal & User Value
Eliminate cross-repo revision drift (`nosos-text` pinned at `7d67890` vs `c478dc8`; `rosoom-render` pinned at `9327730` vs `85cd614`) and externalize the 10.44 MiB (4.33 MiB Brotli-9) embedded TTF font bundle out of static `include_bytes!` so Web WASM doesn't duplicate 4.13 MiB across 4 engines and Mobile stays under its ≤45 MiB binary / ≤80 MiB download budget.

## 2. Affected Repos & Files
- `F:\Code\Repos\Nosos\nosos-text\src\lib.rs`, `registry.rs`, `Cargo.toml`
- `F:\Code\Repos\Jadawel\Cargo.toml`, `crates\jadawel-render\Cargo.toml`
- `F:\Code\Repos\Shara2e7\Cargo.toml`, `core\Cargo.toml`, `render\Cargo.toml`
- `F:\Code\Repos\Rosoom\Cargo.toml`, `rosoom-core\Cargo.toml`, `rosoom-render\Cargo.toml`

## 3. Technical Design
1. **Feature-gated bundled fonts in `nosos-text`:**
   - Add Cargo feature `bundled-fonts` (default ON for native desktop builds; OFF for `wasm32` / shared-pack mobile builds).
   - Decouple `FontId` resolution from static `FACES` `include_bytes!` indices so runtime-registered font packs (`FontPackManifest` with SHA-256 content hashes) resolve identically across desktop, WASM, and mobile.
   - Define two versioned font packs:
     - **Base Pack (~374 KiB Brotli-9):** Carlito Regular + Noto Naskh Arabic Regular (preserves office metrics & Arabic shaping/harakat).
     - **Extended Packs (on-demand):** Bold/Italic, Caladea Serif, Liberation Mono, Noto Sans Symbols 2, Noto Emoji.
2. **Pin Convergence:**
   - Update `Jadawel`, `Shara2e7`, and `Rosoom` to reference the exact converged `nosos-text` revision and align `Shara2e7` to `Rosoom` (`85cd614+`, gaining `viewport_report` partial-render support).
3. **Target-Gate Native-Only Deps for WASM:**
   - Gate `tracing-appender` (`symlink 0.1.0`) behind `#[cfg(not(target_arch = "wasm32"))]` in `Wathaeq` and `Jadawel`.
   - Disable `usvg` `system-fonts` + `memmap-fonts` defaults on `wasm32` in `Rosoom`.

## 4. TDD Test Plan (Write First)
- **Unit (`nosos-text`):** Test `FontRegistry` with `--no-default-features` registering Base Pack bytes at runtime and verifying identical Arabic shaping + Latin glyph metrics against `bundled-fonts` golden metrics.
- **Regression (`Shara2e7`/`Jadawel`/`Rosoom`):** Verify existing golden render tests remain pixel-identical after pin convergence.
- **CI Gate:** Add `cargo check --target wasm32-unknown-unknown --no-default-features` job on all 5 `*-core` + `*-render` crates in GitHub Actions (zero local `cargo` runs).

## 5. Tracing & Logging
- Emit structured `tracing::info!` when font packs load (`pack_id`, `sha256`, `byte_len`, `source = embedded|cache|network`) and `tracing::warn!` on fallback/missing glyph faces.

## 6. Acceptance Criteria
- [ ] All 4 office repos pin identical `nosos-text` and `rosoom` revisions; CI 100% green on all 5 repos.
- [ ] `nosos-text` compiles cleanly with `--no-default-features` and zero embedded TTF bytes.
- [ ] Base Pack Brotli-9 transfer size verified ≤450 KiB with full Arabic harakat + GSUB/GPOS coverage.
