# Connected editor chrome

The default feature set exports no models and has no Slint runtime dependency.
Enable `maktab-slint/cloud` only in the host's connected feature. Keep the local
macro or build root unchanged. Pin both host Slint dependencies to =1.19.1.
In the connected build script use the following configuration with the host's
existing settings (including Jadawel's SLINT_EMIT_DEBUG_INFO).

```rust
let kit = std::path::PathBuf::from(std::env::var_os("DEP_MAKTAB_SLINT_V1_INCLUDE").unwrap());
println!("cargo:rerun-if-changed={}", kit.display());
let config = slint_build::CompilerConfiguration::new()
    .with_edition((1, 19))
    .with_library_paths([("maktab".into(), kit)].into());
slint_build::compile_with_config("ui/connected.slint", config).unwrap();
```

Import from `@maktab/maktab.slint` in that root. Bind CloudTokens to the
host's chrome settings. English and Arabic strings are inline for per-window
switching. The PO catalogs mirror those pairs for review. Mount long panels
in a ScrollView. Only the editor may mount PresenceOverlay. Keep both Audience
surfaces, snapshots, printing and export on the local document tree.

## Controller obligations

* Construct a Bridge per account generation and document instance. Dispose on
  the UI thread before closing or replacing it. The ordered queue is for DTOs,
  never committed edits or presence frames. On Refresh request a snapshot at
  least as recent as the observed gap. Use bridge::rows in the render callback.
* Use authenticated regional read models. Map stable string IDs to controller
  IDs and recheck each action through State::submit. Finish the dirty-document
  prompt before requesting a switch. Edit link options in the host and return
  a typed LinkPolicy. Pass the transient password directly to the authorized
  submission handler. Never capture it in an intent or log it.
* Bind PendingStatus to the authenticated IPC scope and request ID. Only its
  successful count becomes UiPatch::Status. Phase and frozen version eligibility
  come from the SDK. A zero count alone cannot authorize a signature.
* Stop Follow before dispatching local gestures. Tick accepts at the heartbeat
  deadline and before navigation. Preserve the remote origin during navigation.
  Project only resolved anchors. Deleted anchors remain Orphaned until the
  user reattaches them. Use physical page sizes, logical scroll and clip bounds.
* The host owns the platform, one maktab-telemetry subscriber, local storage
  policy and guard. No subscriber or cloud service starts in this crate.

## Release evidence still required

The CI fixtures compile synthetic editor shells on Linux, Windows and macOS.
They cannot establish native host parity. Baseline Maktab revision
`89af5acf3fd8bdef6bba1cae01550d8e3c80868a` precedes the kit.
Before S07-04/05 ships, obtain all five host suites in both configurations,
screen reader, keyboard, IME and visual captures, both Audience buffer checks,
30 matched launches per scenario (median and p95 within 5%), zero signed-out
cloud I/O and multi-file hash/mtime evidence. Retain the eight cross-epic
release gates in S07-03. Slint licensing must pass repository dependency review.
