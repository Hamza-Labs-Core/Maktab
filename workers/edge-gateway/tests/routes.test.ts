/**
 * S03-01 Route Inventory, Wrangler Deployment Isolation, Bilingual Picker Golden, & CORS Tests.
 */

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { CANONICAL_HOST, STRICT_CSP, handleRequest } from "../src/shell.ts";
import {
  BLOB_GRANT_HEADER,
  BLOB_PROOF_HEADER,
  handleBlobRequest,
  type AuthorizeBlobRequest,
  type AuthorizeBlobResponse,
  type CommitBlobRequest,
  type CommitBlobResponse,
  type ConfirmDeleteBlobRequest,
  type ConfirmDeleteBlobResponse,
  type GcSweepRequest,
  type GcSweepResponse,
} from "../src/blob.ts";
import {
  isBlobRegion,
  validateByteInterval,
  type BlobGrantClaims,
  type BlobProofClaims,
  type GcTicketClaims,
} from "../src/grant.ts";
import { createTestGateway } from "./helpers.ts";

function readRepoFile(relPath: string): string {
  return readFileSync(new URL(`../../../${relPath}`, import.meta.url), "utf8");
}

describe("S03-01 Wrangler deployment inventory & KSA residency guardrails", () => {
  it("defines exactly three isolated Wrangler TOML configs with zero ME/AE/wildcard/cross-region bindings", () => {
    const wranglerFiles = readdirSync(new URL("..", import.meta.url))
      .filter((name) => /^wrangler\./i.test(name))
      .sort();
    assert.deepEqual(wranglerFiles, [
      "wrangler.eu.toml",
      "wrangler.shell.toml",
      "wrangler.us.toml",
    ]);

    const shellToml = readRepoFile("workers/edge-gateway/wrangler.shell.toml");
    const euToml = readRepoFile("workers/edge-gateway/wrangler.eu.toml");
    const usToml = readRepoFile("workers/edge-gateway/wrangler.us.toml");

    // All three disable workers.dev, preview URLs, and observability/request logging.
    for (const [name, content] of [
      ["shell", shellToml],
      ["eu", euToml],
      ["us", usToml],
    ] as const) {
      const activeConfig = content
        .split(/\r?\n/)
        .filter((line) => !line.trimStart().startsWith("#"))
        .join("\n");
      assert.match(activeConfig, /^workers_dev = false$/m, name);
      assert.match(activeConfig, /^preview_urls = false$/m, name);
      assert.match(activeConfig, /^compatibility_date = "2026-01-01"$/m, name);
      assert.match(activeConfig, /\[observability\]\r?\nenabled = false/m, name);
      // Never wildcard, never ME or AE custom domains or buckets.
      assert.doesNotMatch(activeConfig, /pattern\s*=\s*"[^"]*\*/, name);
      assert.doesNotMatch(
        activeConfig,
        /me\.maktab\.hamzalabs\.dev|me-ksa|maktab-me|ae\.maktab\.hamzalabs\.dev/i,
        name,
      );
      assert.doesNotMatch(activeConfig, /r2\.dev/i, name);
      // No committed secret values.
      assert.doesNotMatch(content, /BEGIN PRIVATE KEY|"d"\s*:/, name);
    }

    // Shell binds ONLY ASSETS with run_worker_first and exact canonical host.
    assert.match(shellToml, /^name = "maktab-shell"$/m);
    assert.match(shellToml, /^main = "src\/shell\.ts"$/m);
    assert.match(shellToml, /^routes = \[\{ pattern = "app\.maktab\.hamzalabs\.dev", custom_domain = true \}\]$/m);
    assert.equal(CANONICAL_HOST, "app.maktab.hamzalabs.dev");
    // The bare address belongs to the website. The preview must never take it.
    assert.equal(shellToml.match(/pattern\s*=/g)?.length, 1);
    assert.match(readRepoFile("website/wrangler.jsonc"), /"pattern": "maktab\.hamzalabs\.dev"/);
    assert.match(shellToml, /binding = "ASSETS"/);
    assert.match(shellToml, /run_worker_first = true/);
    assert.doesNotMatch(shellToml, /r2_buckets|kv_namespaces|d1_databases|\[vars\]/);

    // EU binds ONLY EU R2 bucket with EU jurisdiction and EU auth origin.
    assert.match(euToml, /^name = "maktab-blobs-eu"$/m);
    assert.match(euToml, /^main = "src\/blob\.ts"$/m);
    assert.match(euToml, /pattern = "blobs\.eu\.maktab\.hamzalabs\.dev", custom_domain = true/);
    assert.match(euToml, /^REGION = "eu"$/m);
    assert.match(euToml, /^AUTH_ORIGIN = "https:\/\/eu\.maktab\.hamzalabs\.dev"$/m);
    assert.match(euToml, /^WEB_ORIGIN = "https:\/\/eu\.maktab\.hamzalabs\.dev"$/m);
    assert.match(euToml, /^bucket_name = "maktab-eu-private"$/m);
    assert.match(euToml, /^jurisdiction = "eu"$/m);
    assert.match(euToml, /\[limits\]\r?\ncpu_ms = 60000/m);
    assert.match(euToml, /\[triggers\]\r?\ncrons = \["\*\/15 \* \* \* \*"\]/m);
    assert.doesNotMatch(euToml, /maktab-us-private|blobs\.us\.|us\.maktab\.hamzalabs\.dev/);

    // US binds ONLY US R2 bucket with US jurisdiction and US auth origin (independent from EU).
    assert.match(usToml, /^name = "maktab-blobs-us"$/m);
    assert.match(usToml, /^main = "src\/blob\.ts"$/m);
    assert.match(usToml, /pattern = "blobs\.us\.maktab\.hamzalabs\.dev", custom_domain = true/);
    assert.match(usToml, /^REGION = "us"$/m);
    assert.match(usToml, /^AUTH_ORIGIN = "https:\/\/us\.maktab\.hamzalabs\.dev"$/m);
    assert.match(usToml, /^WEB_ORIGIN = "https:\/\/us\.maktab\.hamzalabs\.dev"$/m);
    assert.match(usToml, /^bucket_name = "maktab-us-private"$/m);
    assert.match(usToml, /^jurisdiction = "us"$/m);
    assert.match(usToml, /\[limits\]\r?\ncpu_ms = 60000/m);
    assert.match(usToml, /\[triggers\]\r?\ncrons = \["\*\/15 \* \* \* \*"\]/m);
    assert.doesNotMatch(usToml, /maktab-eu-private|blobs\.eu\.|eu\.maktab\.hamzalabs\.dev/);
  });

  it("matches shared Rust/TS golden JSON wire contract (AuthorizeBlob, CommitBlob, GrantClaims, ProofClaims)", () => {
    const golden = JSON.parse(
      readRepoFile("workers/edge-gateway/tests/fixtures/authorize-contract.json"),
    ) as {
      authorize_requests: AuthorizeBlobRequest[];
      authorize_responses: AuthorizeBlobResponse[];
      commit_requests: CommitBlobRequest[];
      commit_responses: CommitBlobResponse[];
      gc_sweep_requests: GcSweepRequest[];
      gc_sweep_responses: GcSweepResponse[];
      gc_ticket_claims: GcTicketClaims;
      confirm_delete_requests: ConfirmDeleteBlobRequest[];
      confirm_delete_responses: ConfirmDeleteBlobResponse[];
      grant_claims: BlobGrantClaims;
      proof_claims: BlobProofClaims;
    };

    const allowedAuthReqKeys = new Set([
      "decision_id",
      "region",
      "grant_token",
      "proof_token",
      "http_method",
      "range",
      "content_length",
      "content_sha256",
      "staged_parts",
    ]);
    for (const req of golden.authorize_requests) {
      assert.ok(isBlobRegion(req.region));
      for (const k of Object.keys(req)) {
        assert.ok(allowedAuthReqKeys.has(k), `unexpected AuthorizeBlobRequest key: ${k}`);
      }
      if (req.range) {
        assert.ok(validateByteInterval(req.range) !== null);
      }
    }

    const allowedAuthRespKeys = new Set([
      "decision_id",
      "allowed",
      "reason",
      "storage_key",
      "staged_storage_keys",
      "total_bytes",
      "expected_sha256",
      "chunk_sha256",
      "max_bytes",
      "finalize_expires_at",
    ]);
    for (const resp of golden.authorize_responses) {
      for (const k of Object.keys(resp)) {
        assert.ok(allowedAuthRespKeys.has(k), `unexpected AuthorizeBlobResponse key: ${k}`);
      }
    }

    const allowedCommitReqKeys = new Set([
      "decision_id",
      "region",
      "storage_key",
      "total_bytes",
      "manifest_sha256",
    ]);
    for (const req of golden.commit_requests) {
      assert.ok(isBlobRegion(req.region));
      assert.deepEqual(Object.keys(req).sort(), [...allowedCommitReqKeys].sort());
    }

    const allowedCommitRespKeys = new Set([
      "decision_id",
      "committed",
      "reason",
      "object_version",
      "total_bytes",
    ]);
    for (const resp of golden.commit_responses) {
      for (const k of Object.keys(resp)) {
        assert.ok(allowedCommitRespKeys.has(k), `unexpected CommitBlobResponse key: ${k}`);
      }
    }

    const allowedGcSweepReqKeys = new Set([
      "decision_id",
      "region",
      "tenant_id",
      "workspace_id",
      "limit",
    ]);
    for (const req of golden.gc_sweep_requests) {
      assert.ok(isBlobRegion(req.region));
      for (const k of Object.keys(req)) {
        assert.ok(allowedGcSweepReqKeys.has(k), `unexpected GcSweepRequest key: ${k}`);
      }
    }
    const allowedTicketKeys = new Set(["ticket_token"]);
    for (const resp of golden.gc_sweep_responses) {
      assert.deepEqual(Object.keys(resp).sort(), ["decision_id", "tickets"]);
      for (const ticket of resp.tickets) {
        assert.deepEqual(Object.keys(ticket).sort(), [...allowedTicketKeys].sort());
        assert.equal(typeof ticket.ticket_token, "string");
        assert.ok(ticket.ticket_token.length > 0);
      }
    }

    const allowedGcTicketClaimKeys = new Set([
      "iss",
      "aud",
      "region",
      "tenant_id",
      "workspace_id",
      "storage_key",
      "pending_delete_at",
      "iat",
      "exp",
    ]);
    assert.ok(isBlobRegion(golden.gc_ticket_claims.region));
    assert.deepEqual(
      Object.keys(golden.gc_ticket_claims).sort(),
      [...allowedGcTicketClaimKeys].sort(),
    );
    assert.ok(golden.gc_ticket_claims.exp > golden.gc_ticket_claims.iat);
    assert.ok(golden.gc_ticket_claims.aud.endsWith("/gc"));
    assert.notEqual(golden.gc_ticket_claims.aud, golden.grant_claims.aud);

    const allowedConfirmDeleteReqKeys = new Set(["decision_id", "region", "ticket_token"]);
    for (const req of golden.confirm_delete_requests) {
      assert.ok(isBlobRegion(req.region));
      assert.deepEqual(Object.keys(req).sort(), [...allowedConfirmDeleteReqKeys].sort());
    }

    const allowedConfirmDeleteRespKeys = new Set(["decision_id", "confirmed", "reason"]);
    for (const resp of golden.confirm_delete_responses) {
      assert.deepEqual(Object.keys(resp).sort(), [...allowedConfirmDeleteRespKeys].sort());
    }

    assert.equal(typeof golden.grant_claims.subject_id, "string");
    assert.ok(golden.grant_claims.subject_id.length > 0);
    assert.ok(validateByteInterval(golden.grant_claims.range) !== null);
    assert.equal(typeof golden.proof_claims.grant_hash, "string");
  });

  it("matches bilingual AR/EN region picker golden with direct fixed regional links and disabled AE", () => {
    const ar = JSON.parse(readRepoFile("crates/maktab-web/locales/ar.json"));
    const en = JSON.parse(readRepoFile("crates/maktab-web/locales/en.json"));
    const regionsRs = readRepoFile("crates/maktab-web/src/regions.rs");
    const pickerRs = readRepoFile("crates/maktab-web/src/region_picker.rs");

    assert.equal(ar.regionSA, "السعودية");
    assert.equal(ar.regionEU, "أوروبا");
    assert.equal(ar.regionUS, "الولايات المتحدة");
    assert.equal(ar.regionAE, "الإمارات");
    assert.equal(ar.comingSoon, "قريبًا");

    assert.equal(en.regionSA, "Saudi Arabia");
    assert.equal(en.regionEU, "Europe");
    assert.equal(en.regionUS, "United States");
    assert.equal(en.regionAE, "UAE");
    assert.equal(en.comingSoon, "Coming soon");

    const originUrls = [...regionsRs.matchAll(/origin_url:\s*"([^"]+)"/g)].map((m) => m[1]);
    assert.deepEqual(originUrls, [
      "https://me.maktab.hamzalabs.dev",
      "https://eu.maktab.hamzalabs.dev",
      "https://us.maktab.hamzalabs.dev",
      "https://ae.maktab.hamzalabs.dev",
    ]);
    assert.ok(pickerRs.includes('PICKER_REFERRER_POLICY: &str = "no-referrer"'));
    assert.ok(pickerRs.includes('PICKER_LINK_REL: &str = "noopener noreferrer"'));
  });

  it("shell worker strips Set-Cookie, blocks queries/credentials/callbacks, and applies strict CSP", async () => {
    const res = await handleRequest(new Request(`https://${CANONICAL_HOST}/`), {
      ASSETS: {
        async fetch() {
          return new Response("<!doctype html><html lang='ar' dir='rtl'></html>", {
            status: 200,
            headers: {
              "Content-Type": "text/html; charset=utf-8",
              "Set-Cookie": "SHOULD_NEVER_SURVIVE=1",
            },
          });
        },
      },
    });
    assert.equal(res.status, 200);
    assert.equal(res.headers.get("Set-Cookie"), null);
    assert.equal(res.headers.get("Content-Security-Policy"), STRICT_CSP);
    assert.equal(res.headers.get("Referrer-Policy"), "no-referrer");
    assert.equal(res.headers.get("X-Content-Type-Options"), "nosniff");
    assert.equal(res.headers.get("X-Robots-Tag"), "noindex");
    assert.equal(res.headers.get("Cache-Control"), "public, no-cache, no-transform");

    // Share, sign, auth, and internal endpoints are rejected with zero reflection.
    for (const bad of [
      "/s/share-secret-token",
      "/sign/env-secret-id",
      "/auth/callback",
      "/internal/blob/authorize",
      "/?region=me&secret=CANARY",
    ]) {
      const blocked = await handleRequest(new Request(`https://${CANONICAL_HOST}${bad}`), {
        ASSETS: {
          async fetch() {
            throw new Error("ASSETS must not be called");
          },
        },
      });
      assert.ok(blocked.status === 400 || blocked.status === 404);
      assert.equal(blocked.headers.get("Set-Cookie"), null);
      assert.doesNotMatch(await blocked.text(), /CANARY|share-secret|env-secret/);
    }
  });
});

describe("S03-01 Blob gateway host, residency, CORS, and native proof routing", () => {
  it("rejects ME/AE misconfiguration and mismatched R2 jurisdiction before touching R2", async () => {
    const ctx = await createTestGateway("eu");
    for (const badRegion of ["me-ksa", "me", "ae"]) {
      const res = await handleBlobRequest(
        new Request("https://blobs.eu.maktab.hamzalabs.dev/v1/blob"),
        { ...ctx.env, REGION: badRegion },
      );
      assert.equal(res.status, 503, badRegion);
      assert.equal(ctx.bucket.calls.length, 0);
    }

    // Mismatched bucket jurisdiction (EU worker bound to US bucket) must fail closed.
    const mismatched = await handleBlobRequest(
      new Request("https://blobs.eu.maktab.hamzalabs.dev/v1/blob"),
      { ...ctx.env, BLOBS: { ...ctx.bucket, jurisdiction: "us", get: ctx.bucket.get.bind(ctx.bucket), head: ctx.bucket.head.bind(ctx.bucket), put: ctx.bucket.put.bind(ctx.bucket) } },
    );
    assert.equal(mismatched.status, 503);
    assert.equal(ctx.bucket.calls.length, 0);
  });

  it("enforces exact regional CORS, stateless OPTIONS, native proof access, and Cookie rejection", async () => {
    for (const region of ["eu", "us"] as const) {
      const ctx = await createTestGateway(region);
      const otherOrigin =
        region === "eu" ? "https://us.maktab.hamzalabs.dev" : "https://eu.maktab.hamzalabs.dev";
      const blobUrl = `https://blobs.${region}.maktab.hamzalabs.dev/v1/blob`;

      // Valid regional preflight returns 204 with zero authorizer or R2 calls and no credentials.
      const preflight = await handleBlobRequest(
        new Request(blobUrl, {
          method: "OPTIONS",
          headers: { Origin: ctx.env.WEB_ORIGIN },
        }),
        ctx.env,
      );
      assert.equal(preflight.status, 204);
      assert.equal(preflight.headers.get("Access-Control-Allow-Origin"), ctx.env.WEB_ORIGIN);
      assert.equal(preflight.headers.get("Access-Control-Allow-Credentials"), null);
      assert.equal(preflight.headers.get("Cache-Control"), "private, no-store");
      assert.equal(ctx.authorizer.audit.length, 0);
      assert.equal(ctx.bucket.calls.length, 0);

      // Foreign/sibling region or shell Origin is rejected on OPTIONS and GET.
      for (const badOrigin of [otherOrigin, "https://maktab.hamzalabs.dev", "https://evil.example", "null"]) {
        const opt = await handleBlobRequest(
          new Request(blobUrl, { method: "OPTIONS", headers: { Origin: badOrigin } }),
          ctx.env,
        );
        assert.equal(opt.status, 403, `${region} OPTIONS ${badOrigin}`);
        assert.equal(opt.headers.get("Access-Control-Allow-Origin"), null);
      }

      // Regional session cookies are rejected outright on the blob gateway.
      const { grantToken, proofToken, claims } = await ctx.makeSignedHeaders("get");
      const cookieRes = await handleBlobRequest(
        new Request(blobUrl, {
          method: "GET",
          headers: {
            Origin: ctx.env.WEB_ORIGIN,
            Cookie: "__Host-maktab_session=SECRET_COOKIE",
            Range: `bytes=${claims.range.start}-${claims.range.end_inclusive}`,
            [BLOB_GRANT_HEADER]: grantToken,
            [BLOB_PROOF_HEADER]: proofToken,
          },
        }),
        ctx.env,
      );
      assert.equal(cookieRes.status, 403);
      assert.equal(ctx.bucket.calls.length, 0);

      // Arbitrary bucket key path rejected before authorizer/R2.
      const arbitraryKeyRes = await handleBlobRequest(
        new Request(`https://blobs.${region}.maktab.hamzalabs.dev/workspaces/ws-opaque-01/blobs/direct-key`, {
          method: "GET",
          headers: {
            [BLOB_GRANT_HEADER]: grantToken,
            [BLOB_PROOF_HEADER]: proofToken,
          },
        }),
        ctx.env,
      );
      assert.equal(arbitraryKeyRes.status, 404);
      assert.equal(ctx.bucket.calls.length, 0);

      // Native client (no Origin header) with valid signed grant + proof succeeds.
      const nativeRes = await handleBlobRequest(
        new Request(blobUrl, {
          method: "GET",
          headers: {
            Range: `bytes=${claims.range.start}-${claims.range.end_inclusive}`,
            [BLOB_GRANT_HEADER]: grantToken,
            [BLOB_PROOF_HEADER]: proofToken,
          },
        }),
        ctx.env,
      );
      assert.equal(nativeRes.status, 206);
      assert.equal(nativeRes.headers.get("Cache-Control"), "private, no-store");
      assert.equal(nativeRes.headers.get("Access-Control-Allow-Origin"), null);
      assert.equal(ctx.bucket.calls.length, 1);
    }
  });
});
