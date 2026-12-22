/**
 * Shared test harness for S03-01 Cloudflare Worker static shell & EU/US R2 blob gateway tests.
 *
 * Scope note: These TypeScript tests verify Worker pre-checks, header/CORS/range validation,
 * control-plane wire forwarding, two-phase R2 assembly, and fail-closed outage handling against
 * the shared golden JSON contract (`tests/fixtures/authorize-contract.json`). The authoritative
 * primary authorizer, PostgreSQL RLS/triggers, and WORM ledger logic live in Rust and are tested
 * in `crates/maktab-server/tests/{drive_blob_gateway,pg_drive_store,drive_contract_golden}.rs`.
 *
 * Generates all ES256 (P-256) keys and channel secrets at runtime via Web Crypto.
 * Never commits real keys, accounts, or production endpoints.
 */

import {
  BLOB_GC_TICKET_TYP,
  BLOB_GRANT_TYP,
  BLOB_PROOF_TYP,
  GC_TICKET_TTL_SECS,
  MAX_BLOB_CHUNK_BYTES,
  MAX_BLOB_OBJECT_BYTES,
  MAX_GRANT_CLOCK_SKEW_SECS,
  MAX_STAGED_PARTS,
  R2_MIN_MULTIPART_PART_BYTES,
  base64UrlEncode,
  computeJwkThumbprint,
  computePartsManifestSha256,
  expectedBlobUrl,
  expectedGcTicketAudience,
  expectedHttpMethod,
  pendingFinalizeTtlSecs,
  sha256Base64Url,
  sha256Hex,
  verifyGcTicketToken,
  verifyGrantToken,
  verifyProofToken,
  type BlobGrantClaims,
  type BlobMethod,
  type BlobProofClaims,
  type BlobRegion,
  type BlobRepresentation,
  type ByteInterval,
  type GcTicketClaims,
  type PublicEs256Jwk,
  type StagedPartRef,
} from "../src/grant.ts";
import {
  CHANNEL_AUTH_HEADER,
  INTERNAL_COMMIT_PATH,
  INTERNAL_GC_CONFIRM_PATH,
  INTERNAL_GC_SWEEP_PATH,
  createGatewayMetrics,
  type AuthorizeBlobRequest,
  type AuthorizeBlobResponse,
  type BlobWorkerEnv,
  type CommitBlobRequest,
  type CommitBlobResponse,
  type ConfirmDeleteBlobRequest,
  type ConfirmDeleteBlobResponse,
  type GatewayMetrics,
  type GcDeleteTicket,
  type GcSweepRequest,
  type GcSweepResponse,
  type R2BucketBinding,
  type R2HeadResult,
  type R2MultipartUpload,
  type R2ObjectResult,
  type R2PutOptions,
  type R2RangeOption,
  type R2UploadedPart,
} from "../src/blob.ts";

const enc = new TextEncoder();

export interface TestKeyPair {
  readonly kid: string;
  readonly privateKey: CryptoKey;
  readonly publicJwk: PublicEs256Jwk;
  readonly thumbprint: string;
}

export async function generateTestEs256Key(kid: string): Promise<TestKeyPair> {
  const pair = await crypto.subtle.generateKey(
    { name: "ECDSA", namedCurve: "P-256" },
    true,
    ["sign", "verify"],
  );
  const rawPub = (await crypto.subtle.exportKey("jwk", pair.publicKey)) as Record<string, string>;
  const publicJwk: PublicEs256Jwk = {
    kty: "EC",
    crv: "P-256",
    x: rawPub.x,
    y: rawPub.y,
    kid,
    use: "sig",
    alg: "ES256",
  };
  const thumbprint = await computeJwkThumbprint(publicJwk);
  return { kid, privateKey: pair.privateKey, publicJwk, thumbprint };
}

export async function signCompactEs256(
  privateKey: CryptoKey,
  header: Record<string, unknown>,
  payload: Record<string, unknown>,
): Promise<string> {
  const h = base64UrlEncode(enc.encode(JSON.stringify(header)));
  const p = base64UrlEncode(enc.encode(JSON.stringify(payload)));
  const signingInput = `${h}.${p}`;
  const sig = new Uint8Array(
    await crypto.subtle.sign(
      { name: "ECDSA", hash: "SHA-256" },
      privateKey,
      enc.encode(signingInput),
    ),
  );
  return `${signingInput}.${base64UrlEncode(sig)}`;
}

export async function signGrant(
  issuerKey: TestKeyPair,
  claims: BlobGrantClaims,
  headerOverrides?: Record<string, unknown>,
): Promise<string> {
  const header: Record<string, unknown> = {
    alg: "ES256",
    typ: BLOB_GRANT_TYP,
    kid: issuerKey.kid,
    ...headerOverrides,
  };
  return signCompactEs256(issuerKey.privateKey, header, claims as unknown as Record<string, unknown>);
}

export async function signProof(
  clientKey: TestKeyPair,
  claims: BlobProofClaims,
  headerOverrides?: Record<string, unknown>,
): Promise<string> {
  const header: Record<string, unknown> = {
    alg: "ES256",
    typ: BLOB_PROOF_TYP,
    jwk: {
      kty: "EC",
      crv: "P-256",
      x: clientKey.publicJwk.x,
      y: clientKey.publicJwk.y,
    },
    ...headerOverrides,
  };
  return signCompactEs256(clientKey.privateKey, header, claims as unknown as Record<string, unknown>);
}

export async function signGcTicket(
  issuerKey: TestKeyPair,
  claims: GcTicketClaims,
  headerOverrides?: Record<string, unknown>,
): Promise<string> {
  const header: Record<string, unknown> = {
    alg: "ES256",
    typ: BLOB_GC_TICKET_TYP,
    kid: issuerKey.kid,
    ...headerOverrides,
  };
  return signCompactEs256(issuerKey.privateKey, header, claims as unknown as Record<string, unknown>);
}

export class FakeClock {
  nowSecs: number;
  constructor(start = 1_900_000_000) {
    this.nowSecs = start;
  }
  advance(secs: number): void {
    this.nowSecs += secs;
  }
}

interface StoredR2Object {
  readonly parts: readonly Uint8Array[];
  readonly size: number;
}

function readPartsRange(obj: StoredR2Object, offset: number, length: number): Uint8Array {
  const out = new Uint8Array(length);
  let outPos = 0;
  let cursor = 0;
  const end = offset + length;
  for (const part of obj.parts) {
    const partEnd = cursor + part.byteLength;
    if (partEnd > offset && cursor < end) {
      const sliceStart = Math.max(0, offset - cursor);
      const sliceEnd = Math.min(part.byteLength, end - cursor);
      out.set(part.subarray(sliceStart, sliceEnd), outPos);
      outPos += sliceEnd - sliceStart;
    }
    cursor = partEnd;
    if (cursor >= end) break;
  }
  return out.subarray(0, outPos);
}

export class MockR2Bucket implements R2BucketBinding {
  readonly jurisdiction: string;
  readonly objects = new Map<string, StoredR2Object>();
  readonly calls: Array<{
    op: "get" | "head" | "put" | "delete" | "multipart_create" | "multipart_part" | "multipart_complete" | "multipart_abort";
    key: string;
  }> = [];
  failAll = false;
  sizeOverride?: number;
  getHook?: (key: string) => Promise<void>;
  putHook?: (key: string) => Promise<void>;
  multipartCreates = 0;
  multipartPartsUploaded = 0;
  multipartCompletes = 0;
  multipartAborts = 0;
  maxUploadPartBytes = 0;

  constructor(jurisdiction: string) {
    this.jurisdiction = jurisdiction;
  }

  setObject(key: string, data: Uint8Array): void {
    this.objects.set(key, { parts: [data], size: data.byteLength });
  }

  async get(key: string, options?: { readonly range?: R2RangeOption }): Promise<R2ObjectResult | null> {
    this.calls.push({ op: "get", key });
    if (this.failAll) throw new Error("bucket unavailable");
    if (this.getHook) await this.getHook(key);
    const stored = this.objects.get(key);
    if (!stored) return null;
    const range = options?.range;
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        if (range) {
          controller.enqueue(readPartsRange(stored, range.offset, range.length));
        } else {
          for (const part of stored.parts) {
            controller.enqueue(part);
          }
        }
        controller.close();
      },
    });
    return {
      body,
      size: this.sizeOverride ?? stored.size,
      etag: `"r2-${key.slice(-8)}"`,
    };
  }

  async head(key: string): Promise<R2HeadResult | null> {
    this.calls.push({ op: "head", key });
    if (this.failAll) throw new Error("bucket unavailable");
    const stored = this.objects.get(key);
    if (!stored) return null;
    return { size: this.sizeOverride ?? stored.size, etag: `"r2-${key.slice(-8)}"` };
  }

  async put(key: string, value: Uint8Array, _options?: R2PutOptions): Promise<R2HeadResult> {
    this.calls.push({ op: "put", key });
    if (this.failAll) throw new Error("bucket unavailable");
    if (this.putHook) await this.putHook(key);
    this.objects.set(key, { parts: [new Uint8Array(value)], size: value.byteLength });
    return { size: value.byteLength, etag: `"r2-${key.slice(-8)}"` };
  }

  async createMultipartUpload(key: string): Promise<R2MultipartUpload> {
    this.calls.push({ op: "multipart_create", key });
    if (this.failAll) throw new Error("bucket unavailable");
    this.multipartCreates += 1;
    const uploadId = `mp-${crypto.randomUUID()}`;
    const stagedParts = new Map<number, { etag: string; bytes: Uint8Array }>();
    let closed = false;
    const bucket = this;

    return {
      key,
      uploadId,
      async uploadPart(
        partNumber: number,
        value: ReadableStream<Uint8Array> | Uint8Array,
      ): Promise<R2UploadedPart> {
        bucket.calls.push({ op: "multipart_part", key });
        if (bucket.failAll || closed) throw new Error("multipart unavailable");
        if (!Number.isSafeInteger(partNumber) || partNumber < 1 || partNumber > 10_000) {
          throw new Error("invalid multipart partNumber");
        }
        let bytes: Uint8Array;
        if (value instanceof Uint8Array) {
          bytes = new Uint8Array(value);
        } else {
          const chunks: Uint8Array[] = [];
          let total = 0;
          const reader = value.getReader();
          while (true) {
            const { done, value: chunk } = await reader.read();
            if (done) break;
            if (!chunk) continue;
            chunks.push(chunk);
            total += chunk.byteLength;
          }
          bytes = new Uint8Array(total);
          let off = 0;
          for (const c of chunks) {
            bytes.set(c, off);
            off += c.byteLength;
          }
        }
        bucket.multipartPartsUploaded += 1;
        bucket.maxUploadPartBytes = Math.max(bucket.maxUploadPartBytes, bytes.byteLength);
        const etag = `"mp-${partNumber}-${bytes.byteLength}"`;
        stagedParts.set(partNumber, { etag, bytes });
        return { partNumber, etag };
      },
      async abort(): Promise<void> {
        bucket.calls.push({ op: "multipart_abort", key });
        if (!closed) {
          closed = true;
          stagedParts.clear();
          bucket.multipartAborts += 1;
        }
      },
      async complete(uploadedParts: readonly R2UploadedPart[]): Promise<R2HeadResult> {
        bucket.calls.push({ op: "multipart_complete", key });
        if (bucket.failAll || closed || uploadedParts.length === 0) {
          throw new Error("multipart complete failed");
        }
        const ordered: Uint8Array[] = [];
        let totalSize = 0;
        let prevPartNumber = 0;
        let nonFinalSize: number | null = null;
        for (let i = 0; i < uploadedParts.length; i++) {
          const ref = uploadedParts[i];
          if (ref.partNumber <= prevPartNumber) {
            throw new Error("InvalidPart (10048): multipart part numbers must strictly increase");
          }
          prevPartNumber = ref.partNumber;
          const stored = stagedParts.get(ref.partNumber);
          if (!stored || stored.etag !== ref.etag) {
            throw new Error("missing multipart part");
          }
          const isFinal = i === uploadedParts.length - 1;
          if (uploadedParts.length > 1) {
            if (!isFinal) {
              if (stored.bytes.byteLength < R2_MIN_MULTIPART_PART_BYTES) {
                throw new Error(
                  `EntityTooSmall (10011): non-final part ${ref.partNumber} is ${stored.bytes.byteLength} bytes (< ${R2_MIN_MULTIPART_PART_BYTES})`,
                );
              }
              if (nonFinalSize === null) {
                nonFinalSize = stored.bytes.byteLength;
              } else if (stored.bytes.byteLength !== nonFinalSize) {
                throw new Error(
                  `InvalidPart (10048): non-final part ${ref.partNumber} size ${stored.bytes.byteLength} != expected ${nonFinalSize}`,
                );
              }
            } else if (
              stored.bytes.byteLength === 0 ||
              (nonFinalSize !== null && stored.bytes.byteLength > nonFinalSize)
            ) {
              throw new Error(
                `InvalidPart (10048): final part ${ref.partNumber} size ${stored.bytes.byteLength} exceeds non-final size ${nonFinalSize}`,
              );
            }
          }
          ordered.push(stored.bytes);
          totalSize += stored.bytes.byteLength;
        }
        if (bucket.putHook) await bucket.putHook(key);
        closed = true;
        bucket.multipartCompletes += 1;
        // Store multipart segments directly without allocating a giant contiguous buffer.
        bucket.objects.set(key, { parts: ordered, size: totalSize });
        return { size: totalSize, etag: `"r2-mp-${key.slice(-8)}"` };
      },
    };
  }

  async delete(key: string): Promise<void> {
    this.calls.push({ op: "delete", key });
    if (this.failAll) throw new Error("bucket unavailable");
    this.objects.delete(key);
  }
}

export interface PrimaryObjectRow {
  workspaceHandle: string;
  objectVersion: string;
  generation: number;
  revoked: boolean;
  viewerOnly: boolean;
  ciphertextKey: string;
  totalBytes: number;
  tileKey: string;
  tileBytes: number;
}

export interface ControlPlaneAuditRecord {
  url: string;
  requestBody: string;
  responseBody: string;
}

export class FakePrimaryAuthorizer {
  readonly region: BlobRegion;
  readonly channelSecret: string;
  readonly clock: FakeClock;
  readonly issuerKey: TestKeyPair;
  verifyKeys: PublicEs256Jwk[];
  epoch = 1;
  row: PrimaryObjectRow;
  readonly revokedSubjects = new Set<string>();
  readonly consumedProofs = new Set<string>();
  readonly consumedGrants = new Set<string>();
  readonly stagedKeys = new Map<
    string,
    { partIndex: number; range: ByteInterval; sha256: string; key: string; expiresAt: number; committed: boolean }
  >();
  readonly pendingFinalizes = new Map<
    string,
    {
      objectVersion: string;
      publishedKey: string;
      totalBytes: number;
      manifestSha: string;
      stagedMapKeys: string[];
      subjectId: string;
      generation: number;
      expiresAt: number;
    }
  >();
  readonly audit: ControlPlaneAuditRecord[] = [];
  readonly revocationLedger: Array<{ minGeneration: number; subjectId?: string }> = [];
  /** Queued orphan objects for `POST /internal/blob/gc/sweep` + `pending_delete_at` confirm check. */
  readonly pendingDeleteEntries = new Map<
    string,
    { tenantId: string; workspaceId: string; pendingDeleteAt: number }
  >();
  readonly extraSweepTickets: GcDeleteTicket[] = [];
  readonly confirmedDeleteKeys: string[] = [];
  sweepDelayMs = 0;
  outageMode:
    | "none"
    | "timeout"
    | "stalled_body"
    | "500"
    | "redirect"
    | "network"
    | "status_204"
    | "status_401"
    | "html_200" = "none";
  failOnce503 = false;
  rawDenyReasonOverride?: string;

  constructor(
    region: BlobRegion,
    channelSecret: string,
    clock: FakeClock,
    issuerKey: TestKeyPair,
    verifyKeys: PublicEs256Jwk[],
    row: PrimaryObjectRow,
  ) {
    this.region = region;
    this.channelSecret = channelSecret;
    this.clock = clock;
    this.issuerKey = issuerKey;
    this.verifyKeys = verifyKeys;
    this.row = row;
  }

  revoke(subjectId?: string): number {
    this.row.generation += 1;
    if (subjectId) {
      this.revokedSubjects.add(subjectId);
      this.revocationLedger.push({ minGeneration: this.row.generation, subjectId });
    } else {
      this.row.revoked = true;
      this.revocationLedger.push({ minGeneration: this.row.generation });
    }
    return this.row.generation;
  }

  reconcileAndRotateEpoch(snapshot: PrimaryObjectRow): number {
    this.row = { ...snapshot };
    for (const entry of this.revocationLedger) {
      if (entry.subjectId) {
        this.revokedSubjects.add(entry.subjectId);
      } else {
        this.row.revoked = true;
      }
      if (this.row.generation < entry.minGeneration) {
        this.row.generation = entry.minGeneration;
      }
    }
    this.epoch += 1;
    return this.epoch;
  }

  expireAbandonedParts(): string[] {
    const expired: string[] = [];
    for (const [k, part] of this.stagedKeys.entries()) {
      if (!part.committed && this.clock.nowSecs > part.expiresAt) {
        expired.push(part.key);
        this.stagedKeys.delete(k);
      }
    }
    return expired;
  }

  fetchHandler = async (input: string, init: RequestInit): Promise<Response> => {
    if (this.failOnce503) {
      this.failOnce503 = false;
      return new Response("Service Unavailable", { status: 503 });
    }
    if (this.outageMode === "network") {
      throw new Error("authorizer unreachable");
    }
    if (this.outageMode === "500") {
      return new Response("Internal Server Error", { status: 500 });
    }
    if (this.outageMode === "status_204") {
      return new Response(null, { status: 204 });
    }
    if (this.outageMode === "status_401") {
      return new Response(JSON.stringify({ error: "unauthorized" }), {
        status: 401,
        headers: { "Content-Type": "application/json" },
      });
    }
    if (this.outageMode === "html_200") {
      return new Response("<html><body>proxy splash</body></html>", {
        status: 200,
        headers: { "Content-Type": "text/html; charset=utf-8" },
      });
    }
    if (this.outageMode === "redirect") {
      return new Response(null, {
        status: 302,
        headers: { Location: "https://evil.example/redirect" },
      });
    }
    if (this.outageMode === "timeout") {
      await new Promise<void>((_, reject) => {
        const signal = init.signal;
        if (signal?.aborted) {
          reject(new DOMException("Aborted", "AbortError"));
          return;
        }
        signal?.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")), {
          once: true,
        });
      });
    }
    if (this.outageMode === "stalled_body") {
      // Headers arrive immediately with 200 + application/json, but body stalls forever.
      const stalled = new ReadableStream<Uint8Array>({
        start() {
          // Intentionally never enqueue or close.
        },
      });
      return new Response(stalled, {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    }

    const headers = new Headers(init.headers);
    const reqText = typeof init.body === "string" ? init.body : "";
    const authHeader = headers.get(CHANNEL_AUTH_HEADER);

    const gcAuthOrigin =
      this.region === "eu" ? "https://eu.maktab.hamzalabs.dev" : "https://us.maktab.hamzalabs.dev";
    const gcBlobAud = expectedGcTicketAudience(this.region);

    if (input.endsWith(INTERNAL_GC_SWEEP_PATH)) {
      if (this.sweepDelayMs > 0) {
        await new Promise<void>((resolve, reject) => {
          const signal = init.signal;
          if (signal?.aborted) {
            reject(new DOMException("Aborted", "AbortError"));
            return;
          }
          const timer = setTimeout(resolve, this.sweepDelayMs);
          signal?.addEventListener(
            "abort",
            () => {
              clearTimeout(timer);
              reject(new DOMException("Aborted", "AbortError"));
            },
            { once: true },
          );
        });
      }
      const sweepReq = JSON.parse(reqText) as GcSweepRequest;
      if (authHeader !== this.channelSecret || sweepReq.region !== this.region) {
        return new Response("Forbidden", { status: 403 });
      }
      if (
        typeof sweepReq.limit !== "number" ||
        !Number.isSafeInteger(sweepReq.limit) ||
        sweepReq.limit < 1 ||
        sweepReq.limit > 100
      ) {
        return new Response("Bad Request: invalid sweep limit", { status: 400 });
      }
      const tickets: GcDeleteTicket[] = [];
      const iat = this.clock.nowSecs;
      const exp = iat + GC_TICKET_TTL_SECS;
      for (const [storageKey, meta] of this.pendingDeleteEntries.entries()) {
        if (tickets.length >= sweepReq.limit) break;
        const ticketToken = await signGcTicket(this.issuerKey, {
          iss: gcAuthOrigin,
          aud: gcBlobAud,
          region: this.region,
          tenant_id: meta.tenantId,
          workspace_id: meta.workspaceId,
          storage_key: storageKey,
          pending_delete_at: meta.pendingDeleteAt,
          iat,
          exp,
        });
        tickets.push({ ticket_token: ticketToken });
      }
      for (const extra of this.extraSweepTickets.splice(0)) {
        tickets.push(extra);
      }
      const resp: GcSweepResponse = { decision_id: sweepReq.decision_id, tickets };
      const respText = JSON.stringify(resp);
      this.audit.push({ url: input, requestBody: reqText, responseBody: respText });
      return new Response(respText, {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    }

    if (input.endsWith(INTERNAL_GC_CONFIRM_PATH)) {
      const confirmReq = JSON.parse(reqText) as ConfirmDeleteBlobRequest;
      const respondConfirm = (status: number, resp: ConfirmDeleteBlobResponse): Response => {
        const respText = JSON.stringify(resp);
        this.audit.push({ url: input, requestBody: reqText, responseBody: respText });
        return new Response(respText, {
          status,
          headers: { "Content-Type": "application/json" },
        });
      };
      if (authHeader !== this.channelSecret || confirmReq.region !== this.region) {
        return respondConfirm(403, {
          decision_id: confirmReq.decision_id,
          confirmed: false,
          reason: "access_denied",
        });
      }
      const verified = await verifyGcTicketToken(confirmReq.ticket_token, {
        expectedRegion: this.region,
        expectedIssuer: gcAuthOrigin,
        expectedAudience: gcBlobAud,
        nowSecs: this.clock.nowSecs,
        // Server allows MAX_GRANT_CLOCK_SKEW_SECS grace at confirm.
        minRemainingSecs: -MAX_GRANT_CLOCK_SKEW_SECS,
        verifyKeys: this.verifyKeys,
      });
      if (!verified.ok) {
        return respondConfirm(403, {
          decision_id: confirmReq.decision_id,
          confirmed: false,
          reason: verified.reason,
        });
      }
      const claims = verified.claims;
      const existing = this.pendingDeleteEntries.get(claims.storage_key);
      if (!existing || existing.pendingDeleteAt !== claims.pending_delete_at) {
        return respondConfirm(409, {
          decision_id: confirmReq.decision_id,
          confirmed: false,
          reason: "version_mismatch",
        });
      }
      this.pendingDeleteEntries.delete(claims.storage_key);
      this.confirmedDeleteKeys.push(claims.storage_key);
      return respondConfirm(200, {
        decision_id: confirmReq.decision_id,
        confirmed: true,
        reason: "allowed",
      });
    }

    if (input.endsWith(INTERNAL_COMMIT_PATH)) {
      const commitReq = JSON.parse(reqText) as CommitBlobRequest;
      const respondCommit = (resp: CommitBlobResponse): Response => {
        const respText = JSON.stringify(resp);
        this.audit.push({ url: input, requestBody: reqText, responseBody: respText });
        return new Response(respText, {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      };
      if (authHeader !== this.channelSecret) {
        return respondCommit({
          decision_id: commitReq.decision_id,
          committed: false,
          reason: "access_denied",
        });
      }
      const pending = this.pendingFinalizes.get(commitReq.decision_id);
      if (!pending) {
        return respondCommit({
          decision_id: commitReq.decision_id,
          committed: false,
          reason: "invalid_grant",
        });
      }
      this.pendingFinalizes.delete(commitReq.decision_id);
      if (this.clock.nowSecs > pending.expiresAt) {
        return respondCommit({
          decision_id: commitReq.decision_id,
          committed: false,
          reason: "expired_grant",
        });
      }
      if (
        this.row.revoked ||
        this.revokedSubjects.has(pending.subjectId) ||
        this.row.generation !== pending.generation
      ) {
        return respondCommit({
          decision_id: commitReq.decision_id,
          committed: false,
          reason: "revoked",
        });
      }
      if (
        commitReq.storage_key !== pending.publishedKey ||
        commitReq.total_bytes !== pending.totalBytes ||
        commitReq.manifest_sha256 !== pending.manifestSha
      ) {
        return respondCommit({
          decision_id: commitReq.decision_id,
          committed: false,
          reason: "digest_mismatch",
        });
      }
      for (const mapKey of pending.stagedMapKeys) {
        const staged = this.stagedKeys.get(mapKey);
        if (staged) staged.committed = true;
      }
      this.row.objectVersion = pending.objectVersion;
      this.row.ciphertextKey = pending.publishedKey;
      this.row.totalBytes = pending.totalBytes;
      return respondCommit({
        decision_id: commitReq.decision_id,
        committed: true,
        reason: "allowed",
        object_version: pending.objectVersion,
        total_bytes: pending.totalBytes,
      });
    }

    const body = JSON.parse(reqText) as AuthorizeBlobRequest;

    const respond = (resp: AuthorizeBlobResponse): Response => {
      const respText = JSON.stringify(resp);
      this.audit.push({ url: input, requestBody: reqText, responseBody: respText });
      return new Response(respText, {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    };

    const deny = (reason: AuthorizeBlobResponse["reason"]): Response =>
      respond({ decision_id: body.decision_id, allowed: false, reason, max_bytes: 0 });

    if (this.rawDenyReasonOverride !== undefined) {
      const injected = this.rawDenyReasonOverride;
      this.rawDenyReasonOverride = undefined;
      return respond({
        decision_id: body.decision_id,
        allowed: false,
        reason: injected as AuthorizeBlobResponse["reason"],
        max_bytes: 0,
      });
    }

    if (authHeader !== this.channelSecret) {
      return deny("access_denied");
    }

    const authOrigin =
      this.region === "eu" ? "https://eu.maktab.hamzalabs.dev" : "https://us.maktab.hamzalabs.dev";
    const blobAud =
      this.region === "eu"
        ? "https://blobs.eu.maktab.hamzalabs.dev"
        : "https://blobs.us.maktab.hamzalabs.dev";

    const g = await verifyGrantToken(body.grant_token, {
      expectedRegion: this.region,
      expectedIssuer: authOrigin,
      expectedAudience: blobAud,
      nowSecs: this.clock.nowSecs,
      verifyKeys: this.verifyKeys,
    });
    if (!g.ok) return deny(g.reason);
    const grant = g.claims;
    if (grant.epoch !== this.epoch) return deny("epoch_mismatch");

    const p = await verifyProofToken(body.proof_token, {
      expectedJkt: grant.cnf_jkt,
      expectedMethod: expectedHttpMethod(grant.method),
      expectedUrl: expectedBlobUrl(this.region, grant.method),
      expectedGrantHash: await sha256Base64Url(body.grant_token),
      nowSecs: this.clock.nowSecs,
    });
    if (!p.ok) return deny(p.reason);

    if (this.consumedProofs.has(p.claims.jti) || this.consumedGrants.has(grant.jti)) {
      return deny("replayed_nonce");
    }
    if (
      this.row.revoked ||
      this.revokedSubjects.has(grant.subject_id) ||
      this.row.generation !== grant.generation
    ) {
      return deny("revoked");
    }
    if (this.row.viewerOnly && grant.representation !== "watermarked_tile") {
      return deny("viewer_source_forbidden");
    }

    if (grant.method === "get" || grant.method === "head") {
      if (grant.object_version !== this.row.objectVersion) {
        return deny("version_mismatch");
      }
      const isTile = grant.representation === "watermarked_tile";
      const totalBytes = isTile ? this.row.tileBytes : this.row.totalBytes;
      const storageKey = isTile ? this.row.tileKey : this.row.ciphertextKey;
      if (!body.range || body.range.end_inclusive >= totalBytes) {
        return deny("range_mismatch");
      }
      this.consumedProofs.add(p.claims.jti);
      this.consumedGrants.add(grant.jti);
      return respond({
        decision_id: body.decision_id,
        allowed: true,
        reason: "allowed",
        storage_key: storageKey,
        total_bytes: totalBytes,
        max_bytes: body.range.end_inclusive - body.range.start + 1,
      });
    }

    if (grant.method === "put_part") {
      if (!body.range || !body.content_sha256 || body.content_sha256 !== grant.expected_sha256) {
        return deny("digest_mismatch");
      }
      const partIndex = Math.floor(body.range.start / MAX_BLOB_CHUNK_BYTES);
      const stagedKey = `workspaces/${grant.workspace_handle}/staged/${grant.object_version}-p${partIndex}-${p.claims.jti}`;
      this.stagedKeys.set(`${grant.object_version}:${partIndex}`, {
        partIndex,
        range: body.range,
        sha256: body.content_sha256,
        key: stagedKey,
        expiresAt: this.clock.nowSecs + 900,
        committed: false,
      });
      this.consumedProofs.add(p.claims.jti);
      this.consumedGrants.add(grant.jti);
      return respond({
        decision_id: body.decision_id,
        allowed: true,
        reason: "allowed",
        storage_key: stagedKey,
        expected_sha256: body.content_sha256,
        total_bytes: body.range.end_inclusive - body.range.start + 1,
        max_bytes: body.range.end_inclusive - body.range.start + 1,
      });
    }

    // finalize_upload (Phase 1 prepare — live pointer does NOT move until Phase 2 commit)
    const parts = body.staged_parts ?? [];
    if (parts.length === 0 || parts.length > MAX_STAGED_PARTS) {
      return deny("oversized_body");
    }
    const stagedStorageKeys: string[] = [];
    const stagedMapKeys: string[] = [];
    let totalBytes = 0;
    for (const part of parts) {
      if (part.part_index >= MAX_STAGED_PARTS) {
        return deny("oversized_body");
      }
      const mapKey = `${grant.object_version}:${part.part_index}`;
      const stored = this.stagedKeys.get(mapKey);
      if (!stored || stored.sha256 !== part.sha256 || stored.range.start !== totalBytes) {
        return deny("digest_mismatch");
      }
      totalBytes = stored.range.end_inclusive + 1;
      if (totalBytes > MAX_BLOB_OBJECT_BYTES) {
        return deny("oversized_body");
      }
      stagedStorageKeys.push(stored.key);
      stagedMapKeys.push(mapKey);
    }
    const manifestSha = await computePartsManifestSha256(parts);
    if (!grant.expected_sha256 || grant.expected_sha256 !== manifestSha) {
      return deny("digest_mismatch");
    }
    const publishedKey = `workspaces/${grant.workspace_handle}/blobs/${manifestSha}`;
    const finalizeExpiresAt = this.clock.nowSecs + pendingFinalizeTtlSecs(parts.length);
    this.consumedProofs.add(p.claims.jti);
    this.consumedGrants.add(grant.jti);
    this.pendingFinalizes.set(body.decision_id, {
      objectVersion: grant.object_version,
      publishedKey,
      totalBytes,
      manifestSha,
      stagedMapKeys,
      subjectId: grant.subject_id,
      generation: grant.generation,
      expiresAt: finalizeExpiresAt,
    });
    return respond({
      decision_id: body.decision_id,
      allowed: true,
      reason: "allowed",
      storage_key: publishedKey,
      staged_storage_keys: stagedStorageKeys,
      total_bytes: totalBytes,
      expected_sha256: manifestSha,
      max_bytes: totalBytes,
      finalize_expires_at: finalizeExpiresAt,
    });
  };
}

export interface TestGatewayContext {
  readonly region: BlobRegion;
  readonly clock: FakeClock;
  readonly issuerKey: TestKeyPair;
  readonly clientKey: TestKeyPair;
  readonly bucket: MockR2Bucket;
  readonly authorizer: FakePrimaryAuthorizer;
  readonly metrics: GatewayMetrics;
  readonly env: BlobWorkerEnv;
  makeClaims(overrides?: Partial<BlobGrantClaims>): BlobGrantClaims;
  makeSignedHeaders(
    method: BlobMethod,
    overrides?: Partial<BlobGrantClaims>,
    proofOverrides?: Partial<BlobProofClaims>,
  ): Promise<{ grantToken: string; proofToken: string; claims: BlobGrantClaims }>;
}

export async function createTestGateway(
  region: BlobRegion = "eu",
  options?: {
    rolloutMode?: "deny_first" | "canary" | "enabled";
    canaryWorkspaces?: string;
    viewerOnly?: boolean;
    payload?: Uint8Array;
    tilePayload?: Uint8Array;
  },
): Promise<TestGatewayContext> {
  const clock = new FakeClock();
  const issuerKey = await generateTestEs256Key(`${region}-grant-k1`);
  const clientKey = await generateTestEs256Key("client-dpop-1");
  const channelSecret = await sha256Hex(enc.encode(`channel-${region}-${crypto.randomUUID()}`));
  const payload = options?.payload ?? new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);
  const tilePayload = options?.tilePayload ?? enc.encode("WATERMARKED-TILE-ONLY");
  const ciphertextKey = `workspaces/ws-opaque-01/blobs/${await sha256Hex(payload)}`;
  const tileKey = `workspaces/ws-opaque-01/blobs/${await sha256Hex(tilePayload)}`;

  const bucket = new MockR2Bucket(region);
  bucket.setObject(ciphertextKey, payload);
  bucket.setObject(tileKey, tilePayload);

  const row: PrimaryObjectRow = {
    workspaceHandle: "ws-opaque-01",
    objectVersion: "ver-0001",
    generation: 1,
    revoked: false,
    viewerOnly: options?.viewerOnly ?? false,
    ciphertextKey,
    totalBytes: payload.byteLength,
    tileKey,
    tileBytes: tilePayload.byteLength,
  };

  const authorizer = new FakePrimaryAuthorizer(
    region,
    channelSecret,
    clock,
    issuerKey,
    [issuerKey.publicJwk],
    row,
  );
  const metrics = createGatewayMetrics();
  const host = region === "eu" ? "blobs.eu.maktab.hamzalabs.dev" : "blobs.us.maktab.hamzalabs.dev";
  const webOrigin =
    region === "eu" ? "https://eu.maktab.hamzalabs.dev" : "https://us.maktab.hamzalabs.dev";

  const env: BlobWorkerEnv = {
    REGION: region,
    BLOB_HOST: host,
    WEB_ORIGIN: webOrigin,
    AUTH_ORIGIN: webOrigin,
    EXPECTED_JURISDICTION: region,
    ROLLOUT_MODE: options?.rolloutMode ?? "enabled",
    CANARY_WORKSPACES: options?.canaryWorkspaces,
    GRANT_VERIFY_KEYS_JSON: JSON.stringify({ keys: [issuerKey.publicJwk] }),
    AUTHORIZER_CHANNEL_SECRET: channelSecret,
    BLOBS: bucket,
    NOW_SECS: () => clock.nowSecs,
    AUTHORIZER_FETCH: authorizer.fetchHandler,
    // Wall-clock, so generous: a busy CI runner must not turn a denial into a 503.
    // Tests of the deadline itself pass their own short value.
    AUTHORIZE_TIMEOUT_MS: 10_000,
    METRICS: metrics,
  };

  const makeClaims = (overrides?: Partial<BlobGrantClaims>): BlobGrantClaims => ({
    iss: webOrigin,
    aud: `https://${host}`,
    region,
    epoch: authorizer.epoch,
    jti: crypto.randomUUID(),
    iat: clock.nowSecs,
    exp: clock.nowSecs + 30,
    workspace_handle: row.workspaceHandle,
    subject_id: "actor:00000000-0000-0000-0000-000000000001",
    object_version: row.objectVersion,
    representation: "ciphertext_chunk",
    method: "get",
    range: { start: 0, end_inclusive: Math.min(payload.byteLength, MAX_BLOB_CHUNK_BYTES) - 1 },
    generation: row.generation,
    cnf_jkt: clientKey.thumbprint,
    max_bytes: Math.min(payload.byteLength, MAX_BLOB_CHUNK_BYTES),
    ...overrides,
  });

  const makeSignedHeaders = async (
    method: BlobMethod,
    overrides?: Partial<BlobGrantClaims>,
    proofOverrides?: Partial<BlobProofClaims>,
  ) => {
    const claims = makeClaims({ method, ...overrides });
    const grantToken = await signGrant(issuerKey, claims);
    const proofClaims: BlobProofClaims = {
      jti: crypto.randomUUID(),
      htm: expectedHttpMethod(method),
      htu: expectedBlobUrl(region, method),
      iat: clock.nowSecs,
      grant_hash: await sha256Base64Url(grantToken),
      ...proofOverrides,
    };
    const proofToken = await signProof(clientKey, proofClaims);
    return { grantToken, proofToken, claims };
  };

  return {
    region,
    clock,
    issuerKey,
    clientKey,
    bucket,
    authorizer,
    metrics,
    env,
    makeClaims,
    makeSignedHeaders,
  };
}
