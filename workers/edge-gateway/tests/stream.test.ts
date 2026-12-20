/**
 * S03-01 64 MiB Chunked Streaming (16 x 4 MiB), Zero API Body Hop, Viewer Tile Isolation,
 * Staged Multi-Part Upload + Finalize + Abandoned Part Expiry, & Cost Counters Tests.
 */

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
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
import { createTestGateway } from "./helpers.ts";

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
    // 2 staged PUTs + 1 published object PUT = 3 Class A ops.
    assert.equal(uploadCtx.metrics.r2ClassAOps, 3);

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
});
