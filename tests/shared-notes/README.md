# Two local Nosos writers

This fixture opens one plain text note in two separate browser contexts. The
loopback host creates two disposable identities and starts one in-memory room.
Both the host and the room require `MAKTAB_LOCAL_SHARED=1`. The production shell
has no route to this fixture. Only a shared note starts the worker, loads the
replica and installs the offline cache.

Each worker runs the SDK sync client. The browser journal encrypts a single saved
state containing the committed checkpoint, pending operations and writer clocks
before the worker sends a frame or reports a local save. The per-tab test key
survives a reload. Closing the tab discards the key. Restarting the host discards
the room. Use disposable content only.

## Reproduce

Use a Rust toolchain with the wasm32-unknown-unknown target, the wasm-bindgen CLI
matching Cargo's resolution, Node 22, Playwright 1.56.1 with Chromium, Firefox
and WebKit, ws 8 and pngjs 7. From the repository root run the build commands
through the usual build wrapper.

```sh
RUSTFLAGS='--cfg erase_components' cargo build -p maktab-web --target wasm32-unknown-unknown --profile wasm-release
wasm-bindgen --target web --out-dir target/shared-notes --out-name shell target/wasm32-unknown-unknown/wasm-release/maktab-web.wasm
cargo build -p maktab-sdk --example shared_room
RUSTFLAGS='--cfg getrandom_backend="wasm_js"' cargo build -p maktab-sdk --example shared_replica --target wasm32-unknown-unknown --profile wasm-release
wasm-bindgen --target web --out-dir target/shared-notes --out-name replica target/wasm32-unknown-unknown/wasm-release/examples/shared_replica.wasm
MAKTAB_LOCAL_SHARED=1 node --test tests/shared-notes/live.spec.mjs
```

The test compares the complete Arabic and English text after concurrent edits,
local undo, offline reload and reconnect. It checks the normal Save download and
writes paired 2× screenshots under `target/shared-notes`.

## Scope

The first writer initializes the note. Both writers edit newline-separated
paragraphs in a single text node. Edits target stable character identities and retain concurrent insertions.
Reconnect retries continue even when the browser misses the online event. Undo history is local to the current worker. Remote cursors use ephemeral presence frames. Richer
documents, durable account keys, snapshot transfer and public access are out of
scope for this local test. Track [room, connection and rate limits](https://github.com/Hamza-Labs-Core/Maktab/issues/69)
and [recovery tracking across restarts](https://github.com/Hamza-Labs-Core/Maktab/issues/70)
before wider use.
