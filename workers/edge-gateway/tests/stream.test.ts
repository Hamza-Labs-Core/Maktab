/**
 * S03-01 64 MiB Chunked Streaming (16 x 4 MiB), Zero API Body Hop, Viewer Tile Isolation,
 * Staged Multi-Part Upload + Finalize + Abandoned Part Expiry, & Cost Counters Tests.
 */

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { describe, it } from "node:test";
import blobWorker, {
  AUTHORIZE_DEADLINE_MS,
  BLOB_DIGEST_HEADER,
  BLOB_GRANT_HEADER,
  BLOB_PROOF_HEADER,
  CHANNEL_AUTH_HEADER,
  GC_DELETE_MIN_REMAINING_SECS,
  GC_SWEEP_BATCH_LIMIT,
  GC_SWEEP_DEADLINE_MS,
  INTERNAL_GC_SWEEP_PATH,
  executeTicketedGcDelete,
  handleBlobRequest,
  handleScheduledGc,
  type ScheduledGcSummary,
} from "../src/blob.ts";
import {
  GC_TICKET_TTL_SECS,
  MAX_BLOB_CHUNK_BYTES,
  MAX_GRANT_CLOCK_SKEW_SECS,
  MAX_STAGED_PARTS,
  ORPHAN_SWEEP_MIN_GRACE_SECS,
  R2_MIN_MULTIPART_PART_BYTES,
  R2_STAGED_PARTS_PER_MULTIPART,
  computePartsManifestSha256,
  expectedGcTicketAudience,
  pendingFinalizeTtlSecs,
  sha256Hex,
  type StagedPartRef,
} from "../src/grant.ts";
import { MockR2Bucket, createTestGateway, generateTestEs256Key, signGcTicket } from "./helpers.ts";

describe("S03-01 64 MiB streaming, viewer tile isolation, staged upload, and cost counters", () => {
  it("streams 64 MiB as 16 x 4 MiB aligned chunks with digest verification, retry on 503, and zero object bytes in API auth calls", async () => {
    const totalChunks = 16;
    const totalBytes = totalChunks * MAX_BLOB_CHUNK_BYTES; // 64 MiB
    const source = new Uint8Array(totalBytes);
    // Fill with deterministic non-repeating pattern containing a canary marker.
    const canary = new TextEncoder().encode("CANARY_CIPHERTEXT_BODY_MARKER_64MIB");
    for (let i = 0; i < totalChunks; i++) {
      const offset = i * MAX_BLOB_CHUNK_BYTES;
      source[offset] = (i * 17 + 3) & 0xff;
      source[offset + 1] = (i * 31 + 7) & 0xff;
      source.set(canary, offset + 128);
      source[offset + MAX_BLOB_CHUNK_BYTES - 1] = (i ^ 0xa5) & 0xff;
    }
    const expectedDigest = createHash("sha256").update(source).digest("hex");

    const ctx = await createTestGateway("eu", { payload: source });
    const blobUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob";

    // Inject one transient 503 on chunk 5 to prove retry uses a fresh grant & proof.
    const streamHasher = createHash("sha256");
    let peakChunkBytes = 0;
    let retries = 0;

    for (let chunk = 0; chunk < totalChunks; chunk++) {
      const start = chunk * MAX_BLOB_CHUNK_BYTES;
      const end = start + MAX_BLOB_CHUNK_BYTES - 1;
      if (chunk === 5) {
        ctx.authorizer.failOnce503 = true;
      }

      let delivered: Uint8Array | null = null;
      for (let attempt = 0; attempt < 3; attempt++) {
        // Fresh grant + fresh proof on every chunk and every retry.
        const hdrs = await ctx.makeSignedHeaders("get", {
          range: { start, end_inclusive: end },
          max_bytes: MAX_BLOB_CHUNK_BYTES,
        });
        const res = await handleBlobRequest(
          new Request(blobUrl, {
            method: "GET",
            headers: {
              Origin: ctx.env.WEB_ORIGIN,
              Range: `bytes=${start}-${end}`,
              [BLOB_GRANT_HEADER]: hdrs.grantToken,
              [BLOB_PROOF_HEADER]: hdrs.proofToken,
            },
          }),
          ctx.env,
        );
        if (res.status === 503) {
          retries += 1;
          continue;
        }
        assert.equal(res.status, 206, `chunk ${chunk}`);
        assert.equal(res.headers.get("Content-Range"), `bytes ${start}-${end}/${totalBytes}`);
        assert.equal(res.headers.get("Cache-Control"), "private, no-store");
        assert.equal(res.headers.get("Access-Control-Allow-Origin"), ctx.env.WEB_ORIGIN);
        delivered = new Uint8Array(await res.arrayBuffer());
        break;
      }
      assert.ok(delivered !== null, `chunk ${chunk} must succeed`);
      assert.equal(delivered.byteLength, MAX_BLOB_CHUNK_BYTES);
      peakChunkBytes = Math.max(peakChunkBytes, delivered.byteLength);
      streamHasher.update(delivered);
    }

    assert.equal(streamHasher.digest("hex"), expectedDigest);
    assert.equal(peakChunkBytes, MAX_BLOB_CHUNK_BYTES);
    assert.equal(retries, 1);
    assert.equal(ctx.bucket.calls.length, totalChunks);

    // Zero object bytes or body canaries in ANY POST /internal/blob/authorize request or response.
    assert.equal(ctx.authorizer.audit.length, totalChunks);
    for (const record of ctx.authorizer.audit) {
      assert.equal(record.url, "https://eu.maktab.hamzalabs.dev/internal/blob/authorize");
      assert.ok(record.requestBody.length < 4096, "control request must stay tiny");
      assert.ok(record.responseBody.length < 1024, "control response must stay tiny");
      assert.ok(!record.requestBody.includes("CANARY_CIPHERTEXT_BODY_MARKER_64MIB"));
      assert.ok(!record.responseBody.includes("CANARY_CIPHERTEXT_BODY_MARKER_64MIB"));
    }

    // Verify opaque cost counters tracked separately without object labels.
    assert.equal(ctx.metrics.chunksTransferred, totalChunks);
    assert.equal(ctx.metrics.bytesTransferred, totalBytes);
    assert.equal(ctx.metrics.r2ClassBOps, totalChunks);
    assert.equal(ctx.metrics.r2ClassAOps, 0);
    assert.equal(ctx.metrics.originControlCalls, totalChunks + 1);
    assert.equal(ctx.metrics.denialsByReason.authority_unavailable, 1);
  });

  it("serves only watermarked tiles to view-only recipients and supports staged upload + finalize + abandoned part expiry", async () => {
    const secretSource = new TextEncoder().encode("ORIGINAL_SOURCE_BYTES_NEVER_FOR_VIEWER");
    const watermarkedTile = new TextEncoder().encode("SERVER_WATERMARKED_TILE_PREVIEW");
    const viewerCtx = await createTestGateway("us", {
      viewerOnly: true,
      payload: secretSource,
      tilePayload: watermarkedTile,
    });
    const usBlobUrl = "https://blobs.us.maktab.hamzalabs.dev/v1/blob";

    // Viewer gets watermarked tile cleanly.
    const tileHdrs = await viewerCtx.makeSignedHeaders("get", {
      representation: "watermarked_tile",
      range: { start: 0, end_inclusive: watermarkedTile.byteLength - 1 },
      max_bytes: watermarkedTile.byteLength,
    });
    const tileRes = await handleBlobRequest(
      new Request(usBlobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${watermarkedTile.byteLength - 1}`,
          [BLOB_GRANT_HEADER]: tileHdrs.grantToken,
          [BLOB_PROOF_HEADER]: tileHdrs.proofToken,
        },
      }),
      viewerCtx.env,
    );
    assert.equal(tileRes.status, 206);
    const tileBody = await tileRes.text();
    assert.equal(tileBody, "SERVER_WATERMARKED_TILE_PREVIEW");
    assert.ok(!tileBody.includes("ORIGINAL_SOURCE_BYTES"));

    // Viewer requesting original ciphertext fails with 403 and zero additional R2 calls.
    const srcHdrs = await viewerCtx.makeSignedHeaders("get", {
      representation: "ciphertext_chunk",
      range: { start: 0, end_inclusive: secretSource.byteLength - 1 },
      max_bytes: secretSource.byteLength,
    });
    const deniedSrc = await handleBlobRequest(
      new Request(usBlobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${secretSource.byteLength - 1}`,
          [BLOB_GRANT_HEADER]: srcHdrs.grantToken,
          [BLOB_PROOF_HEADER]: srcHdrs.proofToken,
        },
      }),
      viewerCtx.env,
    );
    assert.equal(deniedSrc.status, 403);
    assert.equal(viewerCtx.bucket.calls.length, 1);

    // Staged 2-part upload + reauthorized atomic finalize + abandoned part expiry.
    const uploadCtx = await createTestGateway("us");
    const part0 = new Uint8Array(MAX_BLOB_CHUNK_BYTES);
    part0.fill(0x41);
    const part1 = new Uint8Array(1024);
    part1.fill(0x42);
    const sha0 = await sha256Hex(part0);
    const sha1 = await sha256Hex(part1);

    for (const [idx, data, sha, start] of [
      [0, part0, sha0, 0],
      [1, part1, sha1, MAX_BLOB_CHUNK_BYTES],
    ] as const) {
      const end = start + data.byteLength - 1;
      const putHdrs = await uploadCtx.makeSignedHeaders("put_part", {
        representation: "staged_part",
        object_version: "ver-0002",
        range: { start, end_inclusive: end },
        max_bytes: data.byteLength,
        expected_sha256: sha,
      });
      const putRes = await handleBlobRequest(
        new Request(usBlobUrl, {
          method: "PUT",
          headers: {
            Range: `bytes=${start}-${end}`,
            [BLOB_GRANT_HEADER]: putHdrs.grantToken,
            [BLOB_PROOF_HEADER]: putHdrs.proofToken,
            [BLOB_DIGEST_HEADER]: sha,
          },
          body: data,
        }),
        uploadCtx.env,
      );
      assert.equal(putRes.status, 201, `part ${idx}`);
    }

    const stagedParts = [
      { part_index: 0, range: { start: 0, end_inclusive: MAX_BLOB_CHUNK_BYTES - 1 }, sha256: sha0 },
      {
        part_index: 1,
        range: { start: MAX_BLOB_CHUNK_BYTES, end_inclusive: MAX_BLOB_CHUNK_BYTES + 1023 },
        sha256: sha1,
      },
    ];

    // Reject client passing raw part-0 digest instead of the full manifest digest chain.
    const badDigestFin = await uploadCtx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-0002",
      range: { start: 0, end_inclusive: MAX_BLOB_CHUNK_BYTES - 1 },
      max_bytes: MAX_BLOB_CHUNK_BYTES,
      expected_sha256: sha0,
    });
    const rejectedFin = await handleBlobRequest(
      new Request("https://blobs.us.maktab.hamzalabs.dev/v1/blob/finalize", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: badDigestFin.grantToken,
          [BLOB_PROOF_HEADER]: badDigestFin.proofToken,
        },
        body: JSON.stringify({ staged_parts: stagedParts }),
      }),
      uploadCtx.env,
    );
    assert.equal(rejectedFin.status, 403);
    assert.equal(uploadCtx.authorizer.row.objectVersion, "ver-0001");

    // Finalize with the server-verified manifest digest publishes bytes into R2 and commits Phase 2.
    const manifestSha = await computePartsManifestSha256(stagedParts);
    const finHdrs = await uploadCtx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-0002",
      range: { start: 0, end_inclusive: MAX_BLOB_CHUNK_BYTES - 1 },
      max_bytes: MAX_BLOB_CHUNK_BYTES,
      expected_sha256: manifestSha,
    });
    const finRes = await handleBlobRequest(
      new Request("https://blobs.us.maktab.hamzalabs.dev/v1/blob/finalize", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: finHdrs.grantToken,
          [BLOB_PROOF_HEADER]: finHdrs.proofToken,
        },
        body: JSON.stringify({ staged_parts: stagedParts }),
      }),
      uploadCtx.env,
    );
    assert.equal(finRes.status, 200);
    const finJson = (await finRes.json()) as { object_version: string; total_bytes: number };
    assert.equal(finJson.object_version, "ver-0002");
    assert.equal(finJson.total_bytes, MAX_BLOB_CHUNK_BYTES + 1024);
    // 2 staged PUTs + 1 createMultipartUpload + 1 combined uploadPart + 1 complete = 5 Class A ops.
    assert.equal(uploadCtx.metrics.r2ClassAOps, 5);
    assert.equal(uploadCtx.bucket.multipartCreates, 1);
    assert.equal(uploadCtx.bucket.multipartPartsUploaded, 1);
    assert.equal(uploadCtx.bucket.multipartCompletes, 1);
    assert.equal(uploadCtx.bucket.multipartAborts, 0);

    // End-to-end readback: GET both chunks of the newly finalized version returns the exact bytes!
    for (const [start, expectedBytes] of [
      [0, part0],
      [MAX_BLOB_CHUNK_BYTES, part1],
    ] as const) {
      const end = start + expectedBytes.byteLength - 1;
      const getHdrs = await uploadCtx.makeSignedHeaders("get", {
        object_version: "ver-0002",
        range: { start, end_inclusive: end },
        max_bytes: expectedBytes.byteLength,
      });
      const getRes = await handleBlobRequest(
        new Request(usBlobUrl, {
          method: "GET",
          headers: {
            Range: `bytes=${start}-${end}`,
            [BLOB_GRANT_HEADER]: getHdrs.grantToken,
            [BLOB_PROOF_HEADER]: getHdrs.proofToken,
          },
        }),
        uploadCtx.env,
      );
      assert.equal(getRes.status, 206);
      assert.equal(
        getRes.headers.get("Content-Range"),
        `bytes ${start}-${end}/${MAX_BLOB_CHUNK_BYTES + 1024}`,
      );
      const actual = new Uint8Array(await getRes.arrayBuffer());
      assert.deepEqual(actual, expectedBytes);
    }

    // Stage one uncommitted abandoned part on a different version; after TTL elapses,
    // 0 committed finalized parts expire and ONLY the 1 abandoned part expires.
    const abandonedBytes = new Uint8Array(512).fill(0x99);
    const abandonedSha = await sha256Hex(abandonedBytes);
    const abandonedHdrs = await uploadCtx.makeSignedHeaders("put_part", {
      representation: "staged_part",
      object_version: "ver-abandoned",
      range: { start: 0, end_inclusive: 511 },
      max_bytes: 512,
      expected_sha256: abandonedSha,
    });
    const abandonedPut = await handleBlobRequest(
      new Request(usBlobUrl, {
        method: "PUT",
        headers: {
          Range: "bytes=0-511",
          [BLOB_GRANT_HEADER]: abandonedHdrs.grantToken,
          [BLOB_PROOF_HEADER]: abandonedHdrs.proofToken,
          [BLOB_DIGEST_HEADER]: abandonedSha,
        },
        body: abandonedBytes,
      }),
      uploadCtx.env,
    );
    assert.equal(abandonedPut.status, 201);

    uploadCtx.clock.advance(1000);
    const expired = uploadCtx.authorizer.expireAbandonedParts();
    assert.equal(expired.length, 1);
    assert.ok(expired[0].includes("ver-abandoned"));
  });

  it("finalizes >128 MiB (33 x 4 MiB = 132 MiB) via bounded R2 multipart without full-object buffering, enforces MAX_STAGED_PARTS, aborts on corruption, and sanitizes unknown authorizer deny reasons", async () => {
    const partCount = 33; // 33 * 4 MiB = 132 MiB (> 128 MiB Worker memory limit)
    const totalBytes = partCount * MAX_BLOB_CHUNK_BYTES;
    const ctx = await createTestGateway("eu");
    const blobUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob";
    const finalizeUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob/finalize";

    const stagedParts: StagedPartRef[] = [];
    const sampleParts = new Map<number, Uint8Array>();

    // Stage 33 distinct 4 MiB parts (132 MiB total); never hold all 33 in one contiguous buffer.
    for (let i = 0; i < partCount; i++) {
      const part = new Uint8Array(MAX_BLOB_CHUNK_BYTES);
      part[0] = i & 0xff;
      part[1] = (i * 37 + 11) & 0xff;
      part[MAX_BLOB_CHUNK_BYTES - 1] = (i ^ 0x5c) & 0xff;
      const sha = await sha256Hex(part);
      const start = i * MAX_BLOB_CHUNK_BYTES;
      const end = start + MAX_BLOB_CHUNK_BYTES - 1;

      const putHdrs = await ctx.makeSignedHeaders("put_part", {
        representation: "staged_part",
        object_version: "ver-132mib",
        range: { start, end_inclusive: end },
        max_bytes: MAX_BLOB_CHUNK_BYTES,
        expected_sha256: sha,
      });
      const putRes = await handleBlobRequest(
        new Request(blobUrl, {
          method: "PUT",
          headers: {
            Range: `bytes=${start}-${end}`,
            [BLOB_GRANT_HEADER]: putHdrs.grantToken,
            [BLOB_PROOF_HEADER]: putHdrs.proofToken,
            [BLOB_DIGEST_HEADER]: sha,
          },
          body: part,
        }),
        ctx.env,
      );
      assert.equal(putRes.status, 201, `stage part ${i}`);
      stagedParts.push({ part_index: i, range: { start, end_inclusive: end }, sha256: sha });
      if (i === 0 || i === 16 || i === partCount - 1) {
        sampleParts.set(i, part);
      }
    }

    const manifestSha = await computePartsManifestSha256(stagedParts);
    const finHdrs = await ctx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-132mib",
      range: { start: 0, end_inclusive: MAX_BLOB_CHUNK_BYTES - 1 },
      max_bytes: MAX_BLOB_CHUNK_BYTES,
      expected_sha256: manifestSha,
    });
    const finRes = await handleBlobRequest(
      new Request(finalizeUrl, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: finHdrs.grantToken,
          [BLOB_PROOF_HEADER]: finHdrs.proofToken,
        },
        body: JSON.stringify({ staged_parts: stagedParts }),
      }),
      ctx.env,
    );
    assert.equal(finRes.status, 200);
    const finJson = (await finRes.json()) as { object_version: string; total_bytes: number };
    assert.equal(finJson.object_version, "ver-132mib");
    assert.equal(finJson.total_bytes, totalBytes);
    assert.equal(ctx.bucket.multipartCreates, 1);
    // 33 staged 4 MiB parts combine 2-to-1 into 16 x 8 MiB non-final parts + 1 x 4 MiB final part = 17 R2 parts.
    assert.equal(ctx.bucket.multipartPartsUploaded, Math.ceil(partCount / R2_STAGED_PARTS_PER_MULTIPART));
    assert.equal(ctx.bucket.multipartCompletes, 1);
    assert.equal(ctx.bucket.multipartAborts, 0);
    assert.equal(ctx.bucket.maxUploadPartBytes, R2_STAGED_PARTS_PER_MULTIPART * MAX_BLOB_CHUNK_BYTES);

    // Read back part 0, middle part 16, and final part 32 via Range GET and verify byte equality.
    for (const idx of [0, 16, partCount - 1]) {
      const start = idx * MAX_BLOB_CHUNK_BYTES;
      const end = start + MAX_BLOB_CHUNK_BYTES - 1;
      const getHdrs = await ctx.makeSignedHeaders("get", {
        object_version: "ver-132mib",
        range: { start, end_inclusive: end },
        max_bytes: MAX_BLOB_CHUNK_BYTES,
      });
      const getRes = await handleBlobRequest(
        new Request(blobUrl, {
          method: "GET",
          headers: {
            Range: `bytes=${start}-${end}`,
            [BLOB_GRANT_HEADER]: getHdrs.grantToken,
            [BLOB_PROOF_HEADER]: getHdrs.proofToken,
          },
        }),
        ctx.env,
      );
      assert.equal(getRes.status, 206, `readback part ${idx}`);
      assert.equal(getRes.headers.get("Content-Range"), `bytes ${start}-${end}/${totalBytes}`);
      const got = new Uint8Array(await getRes.arrayBuffer());
      assert.deepEqual(got, sampleParts.get(idx));
    }

    // parseFinalizeBody rejects > MAX_STAGED_PARTS with 400 before touching authorizer or R2.
    const tooManyParts: StagedPartRef[] = [];
    const dummySha = "0".repeat(64);
    for (let i = 0; i <= MAX_STAGED_PARTS; i++) {
      const start = i * MAX_BLOB_CHUNK_BYTES;
      tooManyParts.push({
        part_index: i,
        range: { start, end_inclusive: start + MAX_BLOB_CHUNK_BYTES - 1 },
        sha256: dummySha,
      });
    }
    const callsBeforeTooMany = ctx.bucket.calls.length;
    const tooManyHdrs = await ctx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-too-many",
      range: { start: 0, end_inclusive: MAX_BLOB_CHUNK_BYTES - 1 },
      max_bytes: MAX_BLOB_CHUNK_BYTES,
      expected_sha256: dummySha,
    });
    const tooManyRes = await handleBlobRequest(
      new Request(finalizeUrl, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: tooManyHdrs.grantToken,
          [BLOB_PROOF_HEADER]: tooManyHdrs.proofToken,
        },
        body: JSON.stringify({ staged_parts: tooManyParts }),
      }),
      ctx.env,
    );
    assert.equal(tooManyRes.status, 400);
    assert.equal(ctx.bucket.calls.length, callsBeforeTooMany);

    // Corrupted staged part in R2 aborts the multipart upload cleanly and never commits.
    const corruptPart = new Uint8Array(1024).fill(0x11);
    const corruptSha = await sha256Hex(corruptPart);
    const cPutHdrs = await ctx.makeSignedHeaders("put_part", {
      representation: "staged_part",
      object_version: "ver-corrupt",
      range: { start: 0, end_inclusive: 1023 },
      max_bytes: 1024,
      expected_sha256: corruptSha,
    });
    assert.equal(
      (
        await handleBlobRequest(
          new Request(blobUrl, {
            method: "PUT",
            headers: {
              Range: "bytes=0-1023",
              [BLOB_GRANT_HEADER]: cPutHdrs.grantToken,
              [BLOB_PROOF_HEADER]: cPutHdrs.proofToken,
              [BLOB_DIGEST_HEADER]: corruptSha,
            },
            body: corruptPart,
          }),
          ctx.env,
        )
      ).status,
      201,
    );
    const storedStaged = ctx.authorizer.stagedKeys.get("ver-corrupt:0")!;
    ctx.bucket.setObject(storedStaged.key, new Uint8Array(1024).fill(0x22));
    const corruptRef: StagedPartRef[] = [
      { part_index: 0, range: { start: 0, end_inclusive: 1023 }, sha256: corruptSha },
    ];
    const corruptManifest = await computePartsManifestSha256(corruptRef);
    const cFinHdrs = await ctx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-corrupt",
      range: { start: 0, end_inclusive: 1023 },
      max_bytes: 1024,
      expected_sha256: corruptManifest,
    });
    const cFinRes = await handleBlobRequest(
      new Request(finalizeUrl, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: cFinHdrs.grantToken,
          [BLOB_PROOF_HEADER]: cFinHdrs.proofToken,
        },
        body: JSON.stringify({ staged_parts: corruptRef }),
      }),
      ctx.env,
    );
    assert.equal(cFinRes.status, 503);
    assert.equal(ctx.bucket.multipartAborts, 1);
    assert.equal(ctx.authorizer.row.objectVersion, "ver-132mib");

    // Authorizer returning an unknown or prototype-pollution deny reason is sanitized to access_denied.
    const accessDeniedBefore = ctx.metrics.denialsByReason.access_denied ?? 0;
    ctx.authorizer.rawDenyReasonOverride = "__proto__";
    const badReasonHdrs = await ctx.makeSignedHeaders("get", {
      object_version: "ver-132mib",
      range: { start: 0, end_inclusive: MAX_BLOB_CHUNK_BYTES - 1 },
      max_bytes: MAX_BLOB_CHUNK_BYTES,
    });
    const badReasonRes = await handleBlobRequest(
      new Request(blobUrl, {
        method: "GET",
        headers: {
          Range: `bytes=0-${MAX_BLOB_CHUNK_BYTES - 1}`,
          [BLOB_GRANT_HEADER]: badReasonHdrs.grantToken,
          [BLOB_PROOF_HEADER]: badReasonHdrs.proofToken,
        },
      }),
      ctx.env,
    );
    assert.equal(badReasonRes.status, 403);
    assert.equal(ctx.metrics.denialsByReason.access_denied, accessDeniedBefore + 1);
    assert.equal(Object.hasOwn(ctx.metrics.denialsByReason, "__proto__"), false);
  });

  it("finalizes 4+4+1 MiB as 8+1 MiB R2 multipart parts under strict R2 rules, enforces strict MockR2Bucket validation, and aborts on pending finalize expiry before complete()", async () => {
    // 1. Verify MockR2Bucket itself rejects non-final parts < 5 MiB (EntityTooSmall 10011)
    //    and non-uniform non-final sizes (InvalidPart 10048), matching real Cloudflare R2.
    const strictBucket = new MockR2Bucket("eu");
    const mpSmall = await strictBucket.createMultipartUpload("k-small");
    const pSmall1 = await mpSmall.uploadPart(1, new Uint8Array(MAX_BLOB_CHUNK_BYTES));
    const pSmall2 = await mpSmall.uploadPart(2, new Uint8Array(1024 * 1024));
    await assert.rejects(() => mpSmall.complete([pSmall1, pSmall2]), /EntityTooSmall \(10011\)/);

    const mpNonUniform = await strictBucket.createMultipartUpload("k-nonuniform");
    const pNu1 = await mpNonUniform.uploadPart(1, new Uint8Array(6 * 1024 * 1024));
    const pNu2 = await mpNonUniform.uploadPart(2, new Uint8Array(8 * 1024 * 1024));
    const pNu3 = await mpNonUniform.uploadPart(3, new Uint8Array(1024 * 1024));
    await assert.rejects(() => mpNonUniform.complete([pNu1, pNu2, pNu3]), /InvalidPart \(10048\)/);

    const mpOversizedFinal = await strictBucket.createMultipartUpload("k-final-too-big");
    const pOf1 = await mpOversizedFinal.uploadPart(1, new Uint8Array(R2_MIN_MULTIPART_PART_BYTES));
    const pOf2 = await mpOversizedFinal.uploadPart(2, new Uint8Array(6 * 1024 * 1024));
    await assert.rejects(() => mpOversizedFinal.complete([pOf1, pOf2]), /InvalidPart \(10048\)/);

    // 2. Stage 4 MiB + 4 MiB + 1 MiB (9 MiB) and finalize: Worker combines parts 0+1 into an
    //    exact 8 MiB R2 part (>= 5 MiB) and uploads part 2 as a 1 MiB final part.
    const ctx = await createTestGateway("eu");
    const blobUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob";
    const finalizeUrl = "https://blobs.eu.maktab.hamzalabs.dev/v1/blob/finalize";

    const p0 = new Uint8Array(MAX_BLOB_CHUNK_BYTES);
    p0.fill(0x31);
    p0[0] = 0xaa;
    p0[p0.byteLength - 1] = 0xbb;
    const p1 = new Uint8Array(MAX_BLOB_CHUNK_BYTES);
    p1.fill(0x32);
    p1[0] = 0xcc;
    p1[p1.byteLength - 1] = 0xdd;
    const p2 = new Uint8Array(1024 * 1024);
    p2.fill(0x33);
    p2[0] = 0xee;
    p2[p2.byteLength - 1] = 0xff;

    const rawParts = [p0, p1, p2] as const;
    const stagedRefs: StagedPartRef[] = [];
    for (let i = 0; i < rawParts.length; i++) {
      const data = rawParts[i];
      const start = i * MAX_BLOB_CHUNK_BYTES;
      const end = start + data.byteLength - 1;
      const sha = await sha256Hex(data);
      const putHdrs = await ctx.makeSignedHeaders("put_part", {
        representation: "staged_part",
        object_version: "ver-9mib",
        range: { start, end_inclusive: end },
        max_bytes: data.byteLength,
        expected_sha256: sha,
      });
      const putRes = await handleBlobRequest(
        new Request(blobUrl, {
          method: "PUT",
          headers: {
            Range: `bytes=${start}-${end}`,
            [BLOB_GRANT_HEADER]: putHdrs.grantToken,
            [BLOB_PROOF_HEADER]: putHdrs.proofToken,
            [BLOB_DIGEST_HEADER]: sha,
          },
          body: data,
        }),
        ctx.env,
      );
      assert.equal(putRes.status, 201, `stage 9MiB part ${i}`);
      stagedRefs.push({ part_index: i, range: { start, end_inclusive: end }, sha256: sha });
    }

    const totalBytes = 9 * 1024 * 1024;
    const manifestSha = await computePartsManifestSha256(stagedRefs);
    const finHdrs = await ctx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-9mib",
      range: { start: 0, end_inclusive: MAX_BLOB_CHUNK_BYTES - 1 },
      max_bytes: MAX_BLOB_CHUNK_BYTES,
      expected_sha256: manifestSha,
    });
    const finRes = await handleBlobRequest(
      new Request(finalizeUrl, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: finHdrs.grantToken,
          [BLOB_PROOF_HEADER]: finHdrs.proofToken,
        },
        body: JSON.stringify({ staged_parts: stagedRefs }),
      }),
      ctx.env,
    );
    assert.equal(finRes.status, 200);
    const finJson = (await finRes.json()) as { object_version: string; total_bytes: number };
    assert.equal(finJson.object_version, "ver-9mib");
    assert.equal(finJson.total_bytes, totalBytes);
    assert.equal(ctx.bucket.multipartCreates, 1);
    assert.equal(ctx.bucket.multipartPartsUploaded, 2); // 8 MiB + 1 MiB
    assert.equal(ctx.bucket.maxUploadPartBytes, 2 * MAX_BLOB_CHUNK_BYTES);
    assert.equal(ctx.bucket.multipartCompletes, 1);
    assert.equal(ctx.bucket.multipartAborts, 0);

    // Read back all 3 logical 4 MiB-aligned ranges from the 8+1 MiB R2 object.
    for (let i = 0; i < rawParts.length; i++) {
      const start = i * MAX_BLOB_CHUNK_BYTES;
      const end = start + rawParts[i].byteLength - 1;
      const getHdrs = await ctx.makeSignedHeaders("get", {
        object_version: "ver-9mib",
        range: { start, end_inclusive: end },
        max_bytes: rawParts[i].byteLength,
      });
      const getRes = await handleBlobRequest(
        new Request(blobUrl, {
          method: "GET",
          headers: {
            Range: `bytes=${start}-${end}`,
            [BLOB_GRANT_HEADER]: getHdrs.grantToken,
            [BLOB_PROOF_HEADER]: getHdrs.proofToken,
          },
        }),
        ctx.env,
      );
      assert.equal(getRes.status, 206, `readback 9MiB range ${i}`);
      assert.equal(getRes.headers.get("Content-Range"), `bytes ${start}-${end}/${totalBytes}`);
      assert.deepEqual(new Uint8Array(await getRes.arrayBuffer()), rawParts[i]);
    }

    // 3. Pending finalize deadline expires before complete(): Worker aborts multipart and
    //    never calls complete() or moves the live version.
    const expPart = new Uint8Array(2048).fill(0x55);
    const expSha = await sha256Hex(expPart);
    const expPut = await ctx.makeSignedHeaders("put_part", {
      representation: "staged_part",
      object_version: "ver-expired-finalize",
      range: { start: 0, end_inclusive: 2047 },
      max_bytes: 2048,
      expected_sha256: expSha,
    });
    assert.equal(
      (
        await handleBlobRequest(
          new Request(blobUrl, {
            method: "PUT",
            headers: {
              Range: "bytes=0-2047",
              [BLOB_GRANT_HEADER]: expPut.grantToken,
              [BLOB_PROOF_HEADER]: expPut.proofToken,
              [BLOB_DIGEST_HEADER]: expSha,
            },
            body: expPart,
          }),
          ctx.env,
        )
      ).status,
      201,
    );

    const expRefs: StagedPartRef[] = [
      { part_index: 0, range: { start: 0, end_inclusive: 2047 }, sha256: expSha },
    ];
    const expManifest = await computePartsManifestSha256(expRefs);
    const expFinHdrs = await ctx.makeSignedHeaders("finalize_upload", {
      representation: "staged_part",
      object_version: "ver-expired-finalize",
      range: { start: 0, end_inclusive: 2047 },
      max_bytes: 2048,
      expected_sha256: expManifest,
    });

    const completesBefore = ctx.bucket.multipartCompletes;
    const abortsBefore = ctx.bucket.multipartAborts;
    const expiredDenialsBefore = ctx.metrics.denialsByReason.expired_grant ?? 0;
    // Simulate clock approaching finalizeDeadline within MAX_GRANT_CLOCK_SKEW_SECS (3 s left < 5 s skew):
    // Worker must abort BEFORE complete() even while strictly < finalizeDeadline.
    ctx.bucket.getHook = async () => {
      ctx.clock.advance(pendingFinalizeTtlSecs(1) - (MAX_GRANT_CLOCK_SKEW_SECS - 2));
    };
    const expFinRes = await handleBlobRequest(
      new Request(finalizeUrl, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [BLOB_GRANT_HEADER]: expFinHdrs.grantToken,
          [BLOB_PROOF_HEADER]: expFinHdrs.proofToken,
        },
        body: JSON.stringify({ staged_parts: expRefs }),
      }),
      ctx.env,
    );
    ctx.bucket.getHook = undefined;
    assert.equal(expFinRes.status, 503);
    assert.equal(ctx.bucket.multipartCompletes, completesBefore);
    assert.equal(ctx.bucket.multipartAborts, abortsBefore + 1);
    assert.equal(ctx.metrics.denialsByReason.expired_grant, expiredDenialsBefore + 1);
    assert.equal(ctx.authorizer.row.objectVersion, "ver-9mib");

    // 4. Verify minimum GC grace constant >= 900 s + clock skew, dedicated sweep deadline,
    //    NO inbound public `/internal/gc/delete` route on `handleBlobRequest` (404),
    //    3-argument Cloudflare `scheduled(controller, env, ctx)` handler with internal constant limit,
    //    asymmetric ES256-verified tickets (zero shared channel secret in ticket crypto), and
    //    expiry safety margin before `BLOBS.delete`:
    //    - Rogue-key / tampered / near-expiry tickets are rejected with ZERO R2 deletes.
    //    - R2 DELETE failure returns retryable error (503 class) and NEVER calls confirm.
    //    - Valid ticket deletes from R2 and confirms via `/internal/blob/gc/confirm` (200).
    //    - Refused confirm (HTTP 409 when `pending_delete_at` mismatches or row already cleared)
    //      returns `"conflict"` (NOT retryable 503).
    assert.ok(ORPHAN_SWEEP_MIN_GRACE_SECS >= 900 + MAX_GRANT_CLOCK_SKEW_SECS);
    assert.ok(GC_SWEEP_DEADLINE_MS > AUTHORIZE_DEADLINE_MS);
    assert.ok(
      GC_DELETE_MIN_REMAINING_SECS >= Math.ceil(AUTHORIZE_DEADLINE_MS / 1000) + MAX_GRANT_CLOCK_SKEW_SECS,
    );
    const gcTenantId = "00000000-0000-0000-0000-000000001001";
    const gcWorkspaceId = "00000000-0000-0000-0000-000000002001";
    const orphanKey = `workspaces/${gcWorkspaceId}/blobs/${"a".repeat(64)}`;
    const conflictKey = `workspaces/${gcWorkspaceId}/blobs/${"b".repeat(64)}`;
    const forgedKey = `workspaces/${gcWorkspaceId}/blobs/${"c".repeat(64)}`;
    const nearExpiryKey = `workspaces/${gcWorkspaceId}/blobs/${"d".repeat(64)}`;
    ctx.bucket.setObject(orphanKey, new Uint8Array([1, 2, 3, 4]));
    ctx.bucket.setObject(conflictKey, new Uint8Array([5, 6, 7, 8]));
    ctx.bucket.setObject(forgedKey, new Uint8Array([9, 10, 11, 12]));
    ctx.bucket.setObject(nearExpiryKey, new Uint8Array([13, 14, 15, 16]));

    // Public blobs host MUST NOT expose `/internal/gc/delete` (returns 404 before authorizer/R2).
    const inboundGcRes = await handleBlobRequest(
      new Request("https://blobs.eu.maktab.hamzalabs.dev/internal/gc/delete", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          [CHANNEL_AUTH_HEADER]: ctx.authorizer.channelSecret,
        },
        body: JSON.stringify({
          tenant_id: gcTenantId,
          workspace_id: gcWorkspaceId,
          storage_key: orphanKey,
        }),
      }),
      ctx.env,
    );
    assert.equal(inboundGcRes.status, 404);
    assert.ok(ctx.bucket.objects.has(orphanKey));

    // Queue one marked orphan, one rogue-key forged ES256 ticket, and one valid ES256 ticket
    // whose remaining lifetime is below `GC_DELETE_MIN_REMAINING_SECS` (must reject BEFORE delete).
    const stampedAt = ctx.clock.nowSecs;
    const rogueKey = await generateTestEs256Key("rogue-gc-k1");
    const forgedTicketToken = await signGcTicket(rogueKey, {
      iss: ctx.env.AUTH_ORIGIN,
      aud: expectedGcTicketAudience("eu"),
      region: "eu",
      tenant_id: gcTenantId,
      workspace_id: gcWorkspaceId,
      storage_key: forgedKey,
      pending_delete_at: stampedAt,
      iat: stampedAt,
      exp: stampedAt + GC_TICKET_TTL_SECS,
    });
    const nearExpiryTicketToken = await signGcTicket(ctx.issuerKey, {
      iss: ctx.env.AUTH_ORIGIN,
      aud: expectedGcTicketAudience("eu"),
      region: "eu",
      tenant_id: gcTenantId,
      workspace_id: gcWorkspaceId,
      storage_key: nearExpiryKey,
      pending_delete_at: stampedAt,
      iat: stampedAt - (GC_TICKET_TTL_SECS - (GC_DELETE_MIN_REMAINING_SECS - 1)),
      exp: stampedAt + (GC_DELETE_MIN_REMAINING_SECS - 1),
    });

    ctx.authorizer.pendingDeleteEntries.set(orphanKey, {
      tenantId: gcTenantId,
      workspaceId: gcWorkspaceId,
      pendingDeleteAt: stampedAt,
    });
    ctx.authorizer.extraSweepTickets.push(
      { ticket_token: forgedTicketToken },
      { ticket_token: nearExpiryTicketToken },
    );

    // When R2 DELETE fails, scheduled() records retryableError (503 class) and NEVER confirms;
    // rogue-key and near-expiry tickets are rejected before touching R2.
    ctx.bucket.failAll = true;
    const failedCron = await handleScheduledGc({ cron: "*/15 * * * *" }, ctx.env);
    ctx.bucket.failAll = false;
    assert.equal(failedCron.swept, 3);
    assert.equal(failedCron.rejectedTickets, 2);
    assert.equal(failedCron.retryableErrors, 1);
    assert.equal(failedCron.confirmed, 0);
    assert.equal(failedCron.conflicts, 0);
    assert.deepEqual(ctx.authorizer.confirmedDeleteKeys, []);
    assert.ok(ctx.bucket.objects.has(orphanKey));
    assert.ok(ctx.bucket.objects.has(forgedKey));
    assert.ok(ctx.bucket.objects.has(nearExpiryKey));

    // Invoke the real Cloudflare 3-argument default export `scheduled(controller, env, ctx)`
    // with a `ctx` stub (`waitUntil`), proving `ctx` is NEVER misbound as `limit` (`"limit": null`)
    // and the outgoing sweep request carries the exact internal constant `GC_SWEEP_BATCH_LIMIT`.
    const auditBeforeScheduled = ctx.authorizer.audit.length;
    const waitedPromises: Promise<unknown>[] = [];
    const ctxStub = {
      waitUntil(promise: Promise<unknown>): void {
        waitedPromises.push(promise);
      },
    };
    blobWorker.scheduled({ cron: "*/15 * * * *" }, ctx.env, ctxStub);
    assert.equal(waitedPromises.length, 1);
    const okCron = (await waitedPromises[0]) as ScheduledGcSummary;
    assert.equal(okCron.swept, 1);
    assert.equal(okCron.confirmed, 1);
    assert.equal(okCron.rejectedTickets, 0);
    assert.equal(okCron.conflicts, 0);
    assert.equal(okCron.retryableErrors, 0);
    assert.deepEqual(ctx.authorizer.confirmedDeleteKeys, [orphanKey]);
    assert.equal(ctx.bucket.objects.has(orphanKey), false);
    assert.ok(ctx.bucket.objects.has(forgedKey));
    assert.ok(ctx.bucket.objects.has(nearExpiryKey));

    const sweepAudit = ctx.authorizer.audit
      .slice(auditBeforeScheduled)
      .find((entry) => entry.url.endsWith(INTERNAL_GC_SWEEP_PATH));
    assert.ok(sweepAudit !== undefined, "scheduled() must call POST /internal/blob/gc/sweep");
    const sweepReqJson = JSON.parse(sweepAudit.requestBody) as { limit: unknown };
    assert.equal(sweepReqJson.limit, GC_SWEEP_BATCH_LIMIT);
    assert.equal(typeof sweepReqJson.limit, "number");

    // Dedicated sweep timeout (`GC_SWEEP_TIMEOUT_MS` / `GC_SWEEP_DEADLINE_MS`) allows sweeps
    // slower than `AUTHORIZE_TIMEOUT_MS` to succeed cleanly instead of timing out at 2 s.
    ctx.authorizer.sweepDelayMs = 80;
    try {
      const slowSweep = await handleScheduledGc(
        { cron: "*/15 * * * *" },
        { ...ctx.env, AUTHORIZE_TIMEOUT_MS: 30, GC_SWEEP_TIMEOUT_MS: 500 },
      );
      assert.equal(slowSweep.retryableErrors, 0);
    } finally {
      ctx.authorizer.sweepDelayMs = 0;
    }

    // Refused confirm (HTTP 409 when pending_delete_at mismatches the marked row) returns `"conflict"`,
    // NOT `"retryable_error"` (503)!
    ctx.authorizer.pendingDeleteEntries.set(conflictKey, {
      tenantId: gcTenantId,
      workspaceId: gcWorkspaceId,
      pendingDeleteAt: stampedAt + 10, // different timestamp than ticket!
    });
    const staleTicketToken = await signGcTicket(ctx.issuerKey, {
      iss: ctx.env.AUTH_ORIGIN,
      aud: expectedGcTicketAudience("eu"),
      region: "eu",
      tenant_id: gcTenantId,
      workspace_id: gcWorkspaceId,
      storage_key: conflictKey,
      pending_delete_at: stampedAt,
      iat: stampedAt,
      exp: stampedAt + GC_TICKET_TTL_SECS,
    });
    const conflictOutcome = await executeTicketedGcDelete(
      { ticket_token: staleTicketToken },
      ctx.env,
    );
    assert.equal(conflictOutcome, "conflict");
    assert.ok(!ctx.authorizer.confirmedDeleteKeys.includes(conflictKey));

    // Ticket signed with user blob-grant audience (`https://blobs.eu...` without `/gc`) MUST be
    // rejected before touching R2 (distinct `aud` separation).
    const wrongAudToken = await signGcTicket(ctx.issuerKey, {
      iss: ctx.env.AUTH_ORIGIN,
      aud: `https://${ctx.env.BLOB_HOST}`,
      region: "eu",
      tenant_id: gcTenantId,
      workspace_id: gcWorkspaceId,
      storage_key: nearExpiryKey,
      pending_delete_at: stampedAt,
      iat: stampedAt,
      exp: stampedAt + GC_TICKET_TTL_SECS,
    });
    const callsBeforeWrongAud = ctx.bucket.calls.length;
    const wrongAudOutcome = await executeTicketedGcDelete(
      { ticket_token: wrongAudToken },
      ctx.env,
    );
    assert.equal(wrongAudOutcome, "rejected_ticket");
    assert.equal(ctx.bucket.calls.length, callsBeforeWrongAud);
    assert.ok(ctx.bucket.objects.has(nearExpiryKey));

    // Near-expiry ticket with exp - now < GC_DELETE_MIN_REMAINING_SECS is rejected directly by
    // `executeTicketedGcDelete` with ZERO R2 delete calls.
    const callsBeforeMarginCheck = ctx.bucket.calls.length;
    const marginOutcome = await executeTicketedGcDelete(
      { ticket_token: nearExpiryTicketToken },
      ctx.env,
    );
    assert.equal(marginOutcome, "rejected_ticket");
    assert.equal(ctx.bucket.calls.length, callsBeforeMarginCheck);
    assert.ok(ctx.bucket.objects.has(nearExpiryKey));
  });
});
