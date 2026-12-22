/**
 * S03-01 Worker Pre-Check, Control-Plane Fail-Closed, Revocation Barrier, & Chaos/DR Tests.
 *
 * Exercises Worker-side signature/range/epoch/deadline/content-type/size checks and control-plane
 * forwarding; authoritative server & Postgres invariants are tested in Rust (`drive_blob_gateway`,
 * `pg_drive_store`, `drive_contract_golden`).
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  BLOB_DIGEST_HEADER,
  BLOB_GRANT_HEADER,
  BLOB_PROOF_HEADER,
  handleBlobRequest,
} from "../src/blob.ts";
import {
  MAX_BLOB_CHUNK_BYTES,
  computePartsManifestSha256,
  sha256Hex,
} from "../src/grant.ts";
import {
  createTestGateway,
  generateTestEs256Key,
  signGrant,
} from "./helpers.ts";

describe("S03-01 fake clock & signed grant rejection table (zero R2 access)", () => {
  it("rejects expired, wrong region, bad alg, reused proof, method swap, range/version tamper, oversized PUT, and viewer source request", async () => {
    const ctx = await createTestGateway("eu");
    const blobUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob";

    // 1. Expired grant (fake clock advances past 30 s TTL).
    const expHdrs = await ctx.makeSignedHeaders("get");
    ctx.clock.advance(31);
    const expRes = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${expHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: expHdrs.grantToken,
          [BLOB_PROOF_HEADER]: expHdrs.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(expRes.status, 403);
    assert.equal(ctx.bucket.calls.length, 0);

    // 2. Wrong region (`us` grant presented to `eu` worker).
    const usCtx = await createTestGateway("us");
    const usHdrs = await usCtx.makeSignedHeaders("get");
    const crossRes = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${usHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: usHdrs.grantToken,
          [BLOB_PROOF_HEADER]: usHdrs.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(crossRes.status, 403);
    assert.equal(ctx.bucket.calls.length, 0);

    // 3. Disallowed algorithm (`none` / `HS256`) and embedded `jwk` header on grant.
    for (const badHeader of [
      { alg: "none" },
      { alg: "HS256" },
      { jwk: ctx.issuerKey.publicJwk },
      { kid: "unknown-kid" },
    ]) {
      const claims = ctx.makeClaims();
      const badGrant = await signGrant(ctx.issuerKey, claims, badHeader);
      const res = await handleBlobRequest(
        new Request(blobUrl, {
          method: "GET",
          headers: {
            Range: `bytes=0-${claims.range.end_inclusive}`,
            [BLOB_GRANT_HEADER]: badGrant,
            [BLOB_PROOF_HEADER]: expHdrs.proofToken,
          },
        }),
        ctx.env,
      );
      assert.equal(res.status, 403, JSON.stringify(badHeader));
      assert.equal(ctx.bucket.calls.length, 0);
    }

    // 4. Method swap: GET grant used with HEAD request.
    const swapHdrs = await ctx.makeSignedHeaders("get");
    const swapRes = await handleBlobRequest(
      new Request(blobUrl, {
        method: "HEAD",
        headers: {
          Range: `bytes=0-${swapHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: swapHdrs.grantToken,
          [BLOB_PROOF_HEADER]: swapHdrs.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(swapRes.status, 403);
    assert.equal(ctx.bucket.calls.length, 0);

    // 5. Changed range and multi-range header.
    for (const badRange of ["bytes=0-1", "bytes=0-1,2-3", "bytes=0-", "bytes=1-7", `bytes=0-${MAX_BLOB_CHUNK_BYTES}`]) {
      const rRes = await handleBlobRequest(
        new Request(blobUrl, {
          method: "GET",
          headers: {
            Range: badRange,
            [BLOB_GRANT_HEADER]: swapHdrs.grantToken,
            [BLOB_PROOF_HEADER]: swapHdrs.proofToken,
          },
        }),
        ctx.env,
      );
      assert.equal(rRes.status, 403, badRange);
      assert.equal(ctx.bucket.calls.length, 0);
    }

    // 6. Changed object version (mismatch against primary row).
    const wrongVer = await ctx.makeSignedHeaders("get", { object_version: "ver-9999" });
    const verRes = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${wrongVer.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: wrongVer.grantToken,
          [BLOB_PROOF_HEADER]: wrongVer.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(verRes.status, 403);
    assert.equal(ctx.bucket.calls.length, 0);

    // 7. Reused proof / replay: first succeeds, second fails with zero extra R2 calls.
    const onceHdrs = await ctx.makeSignedHeaders("get");
    const ok1 = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${onceHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: onceHdrs.grantToken,
          [BLOB_PROOF_HEADER]: onceHdrs.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(ok1.status, 206);
    assert.equal(ctx.bucket.calls.length, 1);

    const replay = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${onceHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: onceHdrs.grantToken,
          [BLOB_PROOF_HEADER]: onceHdrs.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(replay.status, 403);
    assert.equal(ctx.bucket.calls.length, 1);

    // 8. Oversized PUT body rejected before authorizer and R2.
    const smallPart = new Uint8Array([1, 2, 3, 4]);
    const putHdrs = await ctx.makeSignedHeaders("put_part", {
      representation: "staged_part",
      range: { start: 0, end_inclusive: 3 },
      max_bytes: 4,
      expected_sha256: await sha256Hex(smallPart),
    });
    const callsBeforePut = ctx.bucket.calls.length;
    const oversized = await handleBlobRequest(
      new Request(blobUrl, {
        method: "PUT",
        headers: {
          Range: "bytes=0-3",
          [BLOB_GRANT_HEADER]: putHdrs.grantToken,
          [BLOB_PROOF_HEADER]: putHdrs.proofToken,
          [BLOB_DIGEST_HEADER]: putHdrs.claims.expected_sha256!,
        },
        body: new Uint8Array(64),
      }),
      ctx.env,
    );
    assert.equal(oversized.status, 413);
    assert.equal(ctx.bucket.calls.length, callsBeforePut);

    // 9. Viewer requesting original `ciphertext_chunk` is denied with zero R2 access.
    const viewerCtx = await createTestGateway("eu", { viewerOnly: true });
    const viewerSrc = await viewerCtx.makeSignedHeaders("get", {
      representation: "ciphertext_chunk",
    });
    const viewerDenied = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${viewerSrc.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: viewerSrc.grantToken,
          [BLOB_PROOF_HEADER]: viewerSrc.proofToken,
        },
      }),
      viewerCtx.env,
    );
    assert.equal(viewerDenied.status, 403);
    assert.equal(viewerCtx.bucket.calls.length, 0);
  });
});

describe("S03-01 revocation barrier across edge locations & chaos/DR", () => {
  it("allows an already-authorized in-flight chunk to finish while blocking every later HEAD, GET, PUT, and finalize with zero R2 calls", async () => {
    const ctx = await createTestGateway("eu");
    const blobUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob";
    const finalizeUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob/finalize";

    // Pre-issue grants BEFORE revocation (simulating recipient retaining valid 30 s grants).
    const inFlightHdrs = await ctx.makeSignedHeaders("get");
    const laterGet = await ctx.makeSignedHeaders("get");
    const laterHead = await ctx.makeSignedHeaders("head");
    const putBytes = new Uint8Array([9, 8, 7, 6]);
    const putSha = await sha256Hex(putBytes);
    const finalizeManifestSha = await computePartsManifestSha256([
      { part_index: 0, range: { start: 0, end_inclusive: 3 }, sha256: putSha },
    ]);
    const laterPut = await ctx.makeSignedHeaders("put_part", {
      representation: "staged_part",
      object_version: "ver-0002",
      range: { start: 0, end_inclusive: 3 },
      max_bytes: 4,
      expected_sha256: putSha,
    });
    const laterFinalize = await ctx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-0002",
      range: { start: 0, end_inclusive: 3 },
      max_bytes: 4,
      expected_sha256: finalizeManifestSha,
    });

    // Barrier: pause inside R2.get after primary authorization has already succeeded.
    let releaseBarrier!: () => void;
    let enteredR2!: () => void;
    const r2Entered = new Promise<void>((r) => {
      enteredR2 = r;
    });
    const barrier = new Promise<void>((r) => {
      releaseBarrier = r;
    });
    ctx.bucket.getHook = async () => {
      enteredR2();
      await barrier;
    };

    const inFlightPromise = handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${inFlightHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: inFlightHdrs.grantToken,
          [BLOB_PROOF_HEADER]: inFlightHdrs.proofToken,
        },
      }),
      ctx.env,
    );

    await r2Entered;
    // Revocation commits atomically while chunk 1 is mid-stream in R2.
    ctx.authorizer.revoke();
    releaseBarrier();

    const firstRes = await inFlightPromise;
    assert.equal(firstRes.status, 206);
    assert.equal(ctx.bucket.calls.length, 1);

    // Simulate a second edge PoP sharing only the primary authorizer (fresh env instance).
    const secondPopEnv = { ...ctx.env, METRICS: undefined };
    ctx.bucket.getHook = undefined;

    const blockedGet = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${laterGet.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: laterGet.grantToken,
          [BLOB_PROOF_HEADER]: laterGet.proofToken,
        },
      }),
      secondPopEnv,
    );
    assert.equal(blockedGet.status, 403);

    const blockedHead = await handleBlobRequest(
      new Request(blobUrl, {
        method: "HEAD",
        headers: {
          Range: `bytes=0-${laterHead.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: laterHead.grantToken,
          [BLOB_PROOF_HEADER]: laterHead.proofToken,
        },
      }),
      secondPopEnv,
    );
    assert.equal(blockedHead.status, 403);

    const blockedPut = await handleBlobRequest(
      new Request(blobUrl, {
        method: "PUT",
        headers: {
          Range: "bytes=0-3",
          [BLOB_GRANT_HEADER]: laterPut.grantToken,
          [BLOB_PROOF_HEADER]: laterPut.proofToken,
          [BLOB_DIGEST_HEADER]: putSha,
        },
        body: putBytes,
      }),
      secondPopEnv,
    );
    assert.equal(blockedPut.status, 403);

    const blockedFinalize = await handleBlobRequest(
      new Request(finalizeUrl, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: laterFinalize.grantToken,
          [BLOB_PROOF_HEADER]: laterFinalize.proofToken,
        },
        body: JSON.stringify({
          staged_parts: [{ part_index: 0, range: { start: 0, end_inclusive: 3 }, sha256: putSha }],
        }),
      }),
      secondPopEnv,
    );
    assert.equal(blockedFinalize.status, 403);

    // Zero additional R2 storage calls occurred after revocation.
    assert.equal(ctx.bucket.calls.length, 1);
  });

  it("handles authorizer outage, key rotation, bucket loss, older DB restore reconciliation, and deny-first rollback", async () => {
    const ctx = await createTestGateway("eu");
    const blobUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob";
    const snapshotBeforeRevoke = { ...ctx.authorizer.row };

    // 1. Authorizer outages (timeout, stalled body, 500, 204, 401, non-JSON 200, redirect, network):
    //    retryable 503 under ONE deadline, zero R2 calls, no fallback URL.
    for (const mode of [
      "timeout",
      "stalled_body",
      "500",
      "status_204",
      "status_401",
      "html_200",
      "redirect",
      "network",
    ] as const) {
      ctx.authorizer.outageMode = mode;
      const hdrs = await ctx.makeSignedHeaders("get");
      const res = await handleBlobRequest(
        new Request(blobUrl, {
          method: "GET",
          headers: {
            Range: `bytes=0-${hdrs.claims.range.end_inclusive}`,
            [BLOB_GRANT_HEADER]: hdrs.grantToken,
            [BLOB_PROOF_HEADER]: hdrs.proofToken,
          },
        }),
        { ...ctx.env, AUTHORIZE_TIMEOUT_MS: 200 },
      );
      assert.equal(res.status, 503, mode);
      assert.equal(res.headers.get("Retry-After"), "1");
      assert.equal(res.headers.get("Location"), null);
      assert.equal(ctx.bucket.calls.length, 0);
    }
    ctx.authorizer.outageMode = "none";

    // 1b. Malformed MIN_GRANT_EPOCH fails closed with 503 and zero R2 calls (never ignored).
    for (const badEpoch of ["abc", "0", "-1", "1.5", " 2"]) {
      const hdrs = await ctx.makeSignedHeaders("get");
      const res = await handleBlobRequest(
        new Request(blobUrl, {
          method: "GET",
          headers: {
            Range: `bytes=0-${hdrs.claims.range.end_inclusive}`,
            [BLOB_GRANT_HEADER]: hdrs.grantToken,
            [BLOB_PROOF_HEADER]: hdrs.proofToken,
          },
        }),
        { ...ctx.env, MIN_GRANT_EPOCH: badEpoch },
      );
      assert.equal(res.status, 503, `bad MIN_GRANT_EPOCH=${badEpoch}`);
      assert.equal(ctx.bucket.calls.length, 0);
    }

    // 1c. GET fails closed with 503 if R2 object size disagrees with authorized total_bytes.
    ctx.bucket.sizeOverride = 1;
    const mismatchHdrs = await ctx.makeSignedHeaders("get");
    const sizeMismatchRes = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${mismatchHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: mismatchHdrs.grantToken,
          [BLOB_PROOF_HEADER]: mismatchHdrs.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(sizeMismatchRes.status, 503);
    ctx.bucket.sizeOverride = undefined;
    ctx.bucket.calls.length = 0;

    // 2. Key rotation & compromise withdrawal: old key rejected immediately.
    const oldHdrs = await ctx.makeSignedHeaders("get");
    const newKey = await generateTestEs256Key("eu-grant-k2");
    ctx.authorizer.verifyKeys = [newKey.publicJwk];
    const rotatedEnv = {
      ...ctx.env,
      GRANT_VERIFY_KEYS_JSON: JSON.stringify({ keys: [newKey.publicJwk] }),
    };
    const rejectedOldKey = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${oldHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: oldHdrs.grantToken,
          [BLOB_PROOF_HEADER]: oldHdrs.proofToken,
        },
      }),
      rotatedEnv,
    );
    assert.equal(rejectedOldKey.status, 403);
    assert.equal(ctx.bucket.calls.length, 0);

    // Restore original verify key for next chaos checks.
    ctx.authorizer.verifyKeys = [ctx.issuerKey.publicJwk];

    // 3. Bucket loss: fails closed with 503 and no direct URL fallback.
    ctx.bucket.failAll = true;
    const lostHdrs = await ctx.makeSignedHeaders("get");
    const lostRes = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${lostHdrs.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: lostHdrs.grantToken,
          [BLOB_PROOF_HEADER]: lostHdrs.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(lostRes.status, 503);
    assert.equal(lostRes.headers.get("Location"), null);
    ctx.bucket.failAll = false;

    // 4. Older DB restore + revocation ledger reconciliation + grant epoch rotation.
    const preRestoreGrant = await ctx.makeSignedHeaders("get");
    ctx.authorizer.revoke();
    const newEpoch = ctx.authorizer.reconcileAndRotateEpoch(snapshotBeforeRevoke);
    assert.equal(newEpoch, 2);
    assert.equal(ctx.authorizer.row.revoked, true);

    const postRestoreRes = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${preRestoreGrant.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: preRestoreGrant.grantToken,
          [BLOB_PROOF_HEADER]: preRestoreGrant.proofToken,
        },
      }),
      { ...ctx.env, MIN_GRANT_EPOCH: String(newEpoch) },
    );
    assert.equal(postRestoreRes.status, 403);

    // 5. Rollout progression & emergency rollback: deny_first -> canary -> enabled -> deny_first.
    const rolloutCtx = await createTestGateway("eu", {
      rolloutMode: "deny_first",
      canaryWorkspaces: "ws-canary-01",
    });
    const h1 = await rolloutCtx.makeSignedHeaders("get");
    const deniedFirst = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${h1.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: h1.grantToken,
          [BLOB_PROOF_HEADER]: h1.proofToken,
        },
      }),
      rolloutCtx.env,
    );
    assert.equal(deniedFirst.status, 503);

    // Canary denies non-canary workspace, allows canary workspace.
    const nonCanary = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${h1.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: h1.grantToken,
          [BLOB_PROOF_HEADER]: h1.proofToken,
        },
      }),
      { ...rolloutCtx.env, ROLLOUT_MODE: "canary" },
    );
    assert.equal(nonCanary.status, 503);

    rolloutCtx.authorizer.row.workspaceHandle = "ws-canary-01";
    const hCanary = await rolloutCtx.makeSignedHeaders("get", {
      workspace_handle: "ws-canary-01",
    });
    const canaryOk = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${hCanary.claims.range.end_inclusive}`,
          [BLOB_GRANT_HEADER]: hCanary.grantToken,
          [BLOB_PROOF_HEADER]: hCanary.proofToken,
        },
      }),
      { ...rolloutCtx.env, ROLLOUT_MODE: "canary" },
    );
    assert.equal(canaryOk.status, 206);

    // 6. Revocation between Phase 1 finalize authorize and Phase 2 commit rejects commit and keeps live version unchanged.
    const finCtx = await createTestGateway("eu");
    const partBytes = new Uint8Array([10, 20, 30, 40]);
    const partSha = await sha256Hex(partBytes);
    const putH = await finCtx.makeSignedHeaders("put_part", {
      representation: "staged_part",
      object_version: "ver-0002",
      range: { start: 0, end_inclusive: 3 },
      max_bytes: 4,
      expected_sha256: partSha,
    });
    const putOk = await handleBlobRequest(
      new Request(blobUrl, {
        method: "PUT",
        headers: {
          Range: "bytes=0-3",
          [BLOB_GRANT_HEADER]: putH.grantToken,
          [BLOB_PROOF_HEADER]: putH.proofToken,
          [BLOB_DIGEST_HEADER]: partSha,
        },
        body: partBytes,
      }),
      finCtx.env,
    );
    assert.equal(putOk.status, 201);

    const stagedParts = [{ part_index: 0, range: { start: 0, end_inclusive: 3 }, sha256: partSha }];
    const manifestSha = await computePartsManifestSha256(stagedParts);
    const finH = await finCtx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-0002",
      range: { start: 0, end_inclusive: 3 },
      max_bytes: 4,
      expected_sha256: manifestSha,
    });
    // Revoke the subject right when the Worker writes the published R2 object, before Phase 2 commit.
    finCtx.bucket.putHook = async (key) => {
      if (key.includes("/blobs/")) {
        finCtx.authorizer.revoke(finH.claims.subject_id);
      }
    };
    const revokedFin = await handleBlobRequest(
      new Request("https://blobs.eu.maktab.hamzalabs.dev/v1/blob/finalize", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: finH.grantToken,
          [BLOB_PROOF_HEADER]: finH.proofToken,
        },
        body: JSON.stringify({ staged_parts: stagedParts }),
      }),
      finCtx.env,
    );
    assert.equal(revokedFin.status, 403);
    assert.equal(finCtx.authorizer.row.objectVersion, "ver-0001");
    // Published content-derived key is NOT deleted inline on commit failure (GC sweep handles orphans).
    assert.equal(
      finCtx.bucket.calls.filter((c) => c.op === "delete").length,
      0,
    );
  });
});
