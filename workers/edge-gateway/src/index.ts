/**
 * Backwards-compatible entrypoint re-exporting the canonical anonymous static shell worker
 * (`./shell.ts`) so S01-01 tests, staging scripts, and Playwright suites share one source.
 */
export * from "./shell.ts";
export { default } from "./shell.ts";
