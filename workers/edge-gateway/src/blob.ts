/**
 * Maktab Revocable EU/US R2 Blob Gateway (`maktab-blobs-eu`, `maktab-blobs-us`).
 *
 * Hard sovereignty & security invariants:
 * - Strictly EU (`blobs.eu.maktab.hamzalabs.dev`) or US (`blobs.us.maktab.hamzalabs.dev`) ONLY.
 *   Never handles `me-ksa`, `ae`, wildcard hosts, or arbitrary client-chosen R2 keys.
 * - Verifies host, CORS, algorithm, kid, signature, clock, proof, method, single aligned range
 *   (<= 4 MiB), and body size/hash BEFORE touching the authorizer or R2.
 * - Calls fixed authenticated `POST ${AUTH_ORIGIN}/internal/blob/authorize` with `redirect: "manual"`
 *   and a 2 s deadline before EVERY GET, HEAD, range, staged PUT, or finalize. Zero positive caching.
 *   Zero object bytes in control requests or responses.
 * - Streams ciphertext directly between client and R2 binding using ONLY the server-derived
 *   immutable storage key, with `206 Partial Content`, `Content-Range`, and `private, no-store`.
 * - Fails closed on authorizer outage (retryable `503`), revocation (`403`), or bucket outage (`503`)
 *   with zero direct bucket URL fallback.
 */

import {
  MAX_BLOB_CHUNK_BYTES,
  MAX_BLOB_OBJECT_BYTES,
  MAX_GRANT_CLOCK_SKEW_SECS,
  MAX_STAGED_PARTS,
  R2_MIN_MULTIPART_PART_BYTES,
  R2_STAGED_PARTS_PER_MULTIPART,
  computePartsManifestSha256,
  expectedBlobUrl,
  expectedGcTicketAudience,
  expectedHttpMethod,
  formatContentRange,
  isBlobRegion,
  isValidSha256Hex,
  parsePublicEs256Jwk,
  parseStrictByteRange,
  sanitizeDenyReason,
  sha256Base64Url,
  sha256Hex,
  validateByteInterval,
  verifyGcTicketToken,
  verifyGrantToken,
  verifyProofToken,
  type BlobDenyReason,
  type BlobRegion,
  type ByteInterval,
  type PublicEs256Jwk,
  type StagedPartRef,
} from "./grant.ts";

export const AUTHORIZE_DEADLINE_MS = 2_000;
export const GC_SWEEP_DEADLINE_MS = 10_000;
export const GC_SWEEP_BATCH_LIMIT = 64;
export const GC_DELETE_MIN_REMAINING_SECS =
  Math.ceil(AUTHORIZE_DEADLINE_MS / 1_000) + MAX_GRANT_CLOCK_SKEW_SECS;
export const INTERNAL_AUTHORIZE_PATH = "/internal/blob/authorize";
export const INTERNAL_COMMIT_PATH = "/internal/blob/commit";
export const INTERNAL_GC_SWEEP_PATH = "/internal/blob/gc/sweep";
export const INTERNAL_GC_CONFIRM_PATH = "/internal/blob/gc/confirm";
export const BLOB_DATA_PATH = "/v1/blob";
export const BLOB_FINALIZE_PATH = "/v1/blob/finalize";

export const BLOB_GRANT_HEADER = "x-maktab-blob-grant";
export const BLOB_PROOF_HEADER = "x-maktab-blob-proof";
export const BLOB_DIGEST_HEADER = "x-maktab-chunk-sha256";
export const DECISION_ID_HEADER = "x-maktab-decision-id";
export const CHANNEL_AUTH_HEADER = "x-maktab-channel-auth";

const ALLOWED_CORS_METHODS = "GET, HEAD, PUT, POST, OPTIONS";
const ALLOWED_CORS_HEADERS =
  "Range, X-Maktab-Blob-Grant, X-Maktab-Blob-Proof, X-Maktab-Chunk-Sha256, Content-Type";
const EXPOSED_CORS_HEADERS =
  "Content-Range, Content-Length, ETag, X-Maktab-Chunk-Sha256, X-Maktab-Decision-Id";

export type RolloutMode = "deny_first" | "canary" | "enabled";

export interface R2RangeOption {
  readonly offset: number;
  readonly length: number;
}

export interface R2ObjectResult {
  readonly body: ReadableStream<Uint8Array> | Uint8Array | null;
  readonly size: number;
  readonly etag?: string;
}

export interface R2HeadResult {
  readonly size: number;
  readonly etag?: string;
}

export interface R2PutOptions {
  readonly sha256?: string;
}

export interface R2UploadedPart {
  readonly partNumber: number;
  readonly etag: string;
}

export interface R2MultipartUpload {
  readonly key: string;
  readonly uploadId: string;
  uploadPart(
    partNumber: number,
    value: ReadableStream<Uint8Array> | Uint8Array,
  ): Promise<R2UploadedPart>;
  abort(): Promise<void>;
  complete(uploadedParts: readonly R2UploadedPart[]): Promise<R2HeadResult>;
}

export interface R2BucketBinding {
  readonly jurisdiction?: string;
  get(key: string, options?: { readonly range?: R2RangeOption }): Promise<R2ObjectResult | null>;
  head(key: string): Promise<R2HeadResult | null>;
  put(key: string, value: Uint8Array, options?: R2PutOptions): Promise<R2HeadResult>;
  createMultipartUpload(key: string): Promise<R2MultipartUpload>;
  delete?(key: string): Promise<void>;
}

export interface AuthorizeBlobRequest {
  readonly decision_id: string;
  readonly region: BlobRegion;
  readonly grant_token: string;
  readonly proof_token: string;
  readonly http_method: string;
  readonly range?: ByteInterval;
  readonly content_length?: number;
  readonly content_sha256?: string;
  readonly staged_parts?: readonly StagedPartRef[];
}

export interface AuthorizeBlobResponse {
  readonly decision_id: string;
  readonly allowed: boolean;
  readonly reason: BlobDenyReason;
  readonly storage_key?: string | null;
  readonly staged_storage_keys?: readonly string[] | null;
  readonly total_bytes?: number | null;
  readonly expected_sha256?: string | null;
  readonly chunk_sha256?: string | null;
  readonly max_bytes: number;
  readonly finalize_expires_at?: number | null;
}

export interface CommitBlobRequest {
  readonly decision_id: string;
  readonly region: BlobRegion;
  readonly storage_key: string;
  readonly total_bytes: number;
  readonly manifest_sha256: string;
}

export interface CommitBlobResponse {
  readonly decision_id: string;
  readonly committed: boolean;
  readonly reason: BlobDenyReason;
  readonly object_version?: string | null;
  readonly total_bytes?: number | null;
}

export interface GcSweepRequest {
  readonly decision_id: string;
  readonly region: BlobRegion;
  readonly tenant_id?: string | null;
  readonly workspace_id?: string | null;
  readonly limit: number;
}

export interface GcDeleteTicket {
  readonly ticket_token: string;
}

export interface GcSweepResponse {
  readonly decision_id: string;
  readonly tickets: readonly GcDeleteTicket[];
}

export interface ConfirmDeleteBlobRequest {
  readonly decision_id: string;
  readonly region: BlobRegion;
  readonly ticket_token: string;
}

export interface ConfirmDeleteBlobResponse {
  readonly decision_id: string;
  readonly confirmed: boolean;
  readonly reason: BlobDenyReason;
}

export type GcDeleteOutcome = "confirmed" | "conflict" | "rejected_ticket" | "retryable_error";

export interface ScheduledGcSummary {
  readonly swept: number;
  readonly rejectedTickets: number;
  readonly confirmed: number;
  readonly conflicts: number;
  readonly retryableErrors: number;
}

export interface GatewayMetrics {
  workerRequests: number;
  grantsVerified: number;
  authorizeAllowed: number;
  authorizeDenied: number;
  denialsByReason: Record<string, number>;
  originControlCalls: number;
  r2ClassAOps: number;
  r2ClassBOps: number;
  chunksTransferred: number;
  bytesTransferred: number;
  decisionLatencyMsTotal: number;
}

export function createGatewayMetrics(): GatewayMetrics {
  return {
    workerRequests: 0,
    grantsVerified: 0,
    authorizeAllowed: 0,
    authorizeDenied: 0,
    denialsByReason: Object.create(null) as Record<string, number>,
    originControlCalls: 0,
    r2ClassAOps: 0,
    r2ClassBOps: 0,
    chunksTransferred: 0,
    bytesTransferred: 0,
    decisionLatencyMsTotal: 0,
  };
}

export interface BlobWorkerEnv {
  readonly REGION: string;
  readonly BLOB_HOST: string;
  readonly WEB_ORIGIN: string;
  readonly AUTH_ORIGIN: string;
  readonly EXPECTED_JURISDICTION: string;
  readonly ROLLOUT_MODE?: string;
  readonly CANARY_WORKSPACES?: string;
  readonly MIN_GRANT_EPOCH?: string;
  /** Regional secret containing JSON `{ keys: PublicEs256Jwk[] }` (never committed). */
  readonly GRANT_VERIFY_KEYS_JSON?: string;
  /** Regional secret authenticating `POST /internal/blob/authorize` (never committed). */
  readonly AUTHORIZER_CHANNEL_SECRET?: string;
  readonly BLOBS: R2BucketBinding;
  /** Injectable test hooks for fake clock, authorizer fetch, timeout, and opaque counters. */
  readonly NOW_SECS?: () => number;
  readonly AUTHORIZER_FETCH?: (input: string, init: RequestInit) => Promise<Response>;
  readonly AUTHORIZE_TIMEOUT_MS?: number;
  readonly GC_SWEEP_TIMEOUT_MS?: number;
  readonly METRICS?: GatewayMetrics;
}

function recordDenial(metrics: GatewayMetrics | undefined, reason: BlobDenyReason): void {
  if (!metrics) return;
  const safeReason = sanitizeDenyReason(reason);
  metrics.authorizeDenied += 1;
  metrics.denialsByReason[safeReason] = (metrics.denialsByReason[safeReason] ?? 0) + 1;
}

class FinalizeFailure extends Error {
  readonly reason: BlobDenyReason;
  constructor(reason: BlobDenyReason) {
    super(reason);
    this.reason = reason;
  }
}

function expectedRegionConfig(region: BlobRegion): {
  host: string;
  webOrigin: string;
  authOrigin: string;
  jurisdiction: string;
} {
  if (region === "eu") {
    return {
      host: "blobs.eu.maktab.hamzalabs.dev",
      webOrigin: "https://eu.maktab.hamzalabs.dev",
      authOrigin: "https://eu.maktab.hamzalabs.dev",
      jurisdiction: "eu",
    };
  }
  return {
    host: "blobs.us.maktab.hamzalabs.dev",
    webOrigin: "https://us.maktab.hamzalabs.dev",
    authOrigin: "https://us.maktab.hamzalabs.dev",
    jurisdiction: "us",
  };
}

function applyBlobSecurityHeaders(
  headers: Headers,
  decisionId: string,
  allowedCorsOrigin: string | null,
): void {
  headers.delete("set-cookie");
  headers.set("Cache-Control", "private, no-store");
  headers.set("Referrer-Policy", "no-referrer");
  headers.set("X-Content-Type-Options", "nosniff");
  headers.set("Content-Security-Policy", "default-src 'none'; frame-ancestors 'none'");
  headers.set(DECISION_ID_HEADER, decisionId);
  headers.set("Vary", "Origin");
  if (allowedCorsOrigin !== null) {
    headers.set("Access-Control-Allow-Origin", allowedCorsOrigin);
    headers.set("Access-Control-Expose-Headers", EXPOSED_CORS_HEADERS);
  }
}

function genericError(
  method: string,
  status: number,
  message: string,
  decisionId: string,
  allowedCorsOrigin: string | null,
  extra?: Record<string, string>,
): Response {
  const headers = new Headers({ "Content-Type": "text/plain; charset=utf-8" });
  if (extra) {
    for (const [k, v] of Object.entries(extra)) {
      headers.set(k, v);
    }
  }
  applyBlobSecurityHeaders(headers, decisionId, allowedCorsOrigin);
  return new Response(method === "HEAD" ? null : message, { status, headers });
}

function parseVerifyKeys(raw: string | undefined): PublicEs256Jwk[] | null {
  if (!raw) return null;
  try {
    const doc = JSON.parse(raw) as { keys?: unknown };
    if (!doc || typeof doc !== "object" || !Array.isArray(doc.keys)) {
      return null;
    }
    const keys: PublicEs256Jwk[] = [];
    for (const item of doc.keys) {
      const parsed = parsePublicEs256Jwk(item, true);
      if (!parsed) return null;
      keys.push(parsed);
    }
    return keys.length > 0 ? keys : null;
  } catch {
    return null;
  }
}

function hasRawUrlViolation(rawUrl: string): boolean {
  if (rawUrl.includes("?") || rawUrl.includes("#")) return true;
  const schemeIdx = rawUrl.indexOf("://");
  if (schemeIdx === -1) return true;
  const afterScheme = rawUrl.slice(schemeIdx + 3);
  const slashIdx = afterScheme.indexOf("/");
  const authority = slashIdx === -1 ? afterScheme : afterScheme.slice(0, slashIdx);
  if (authority.includes("@")) return true;
  const rawPath = slashIdx === -1 ? "/" : afterScheme.slice(slashIdx);
  const lower = rawPath.toLowerCase();
  return (
    lower.includes("..") ||
    lower.includes("//") ||
    lower.includes("\\") ||
    lower.includes("%2e") ||
    lower.includes("%2f") ||
    lower.includes("%5c") ||
    lower.includes("%00")
  );
}

async function readBoundedBody(request: Request, maxBytes: number): Promise<Uint8Array | null> {
  if (!request.body) {
    return new Uint8Array(0);
  }
  const reader = request.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value) continue;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel();
        return null;
      }
      chunks.push(value);
    }
  } catch {
    return null;
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

async function readBodyInto(
  body: ReadableStream<Uint8Array> | Uint8Array,
  target: Uint8Array,
): Promise<boolean> {
  if (body instanceof Uint8Array) {
    if (body.byteLength !== target.byteLength) {
      return false;
    }
    target.set(body, 0);
    return true;
  }
  const reader = body.getReader();
  let offset = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value || value.byteLength === 0) continue;
      if (offset + value.byteLength > target.byteLength) {
        await reader.cancel().catch(() => {});
        return false;
      }
      target.set(value, offset);
      offset += value.byteLength;
    }
  } catch {
    return false;
  } finally {
    reader.releaseLock();
  }
  return offset === target.byteLength;
}

function parseMinGrantEpoch(raw: string | undefined): { readonly ok: true; readonly value?: number } | { readonly ok: false } {
  if (raw === undefined || raw === "") {
    return { ok: true, value: undefined };
  }
  if (!/^[1-9][0-9]*$/.test(raw)) {
    return { ok: false };
  }
  const parsed = Number(raw);
  if (!Number.isSafeInteger(parsed) || parsed < 1) {
    return { ok: false };
  }
  return { ok: true, value: parsed };
}

/**
 * Execute an authenticated control-plane JSON POST (`authorize` or `commit`) under ONE
 * end-to-end deadline covering both `fetch()` AND full response body read, requiring
 * exact HTTP `200 OK` and `application/json` content-type. Fails closed on any deviation.
 */
async function postControlJsonWithStatuses<T>(
  url: string,
  channelSecret: string,
  payload: unknown,
  fetcher: (input: string, init: RequestInit) => Promise<Response>,
  timeoutMs: number,
  metrics: GatewayMetrics | undefined,
  allowedStatuses: readonly number[],
): Promise<{ readonly ok: true; readonly status: number; readonly data: T } | { readonly ok: false }> {
  const controller = new AbortController();
  let rejectAbort!: (err: Error) => void;
  const abortPromise = new Promise<never>((_, reject) => {
    rejectAbort = reject;
  });
  const timer = setTimeout(() => {
    controller.abort();
    rejectAbort(new Error("control deadline exceeded"));
  }, timeoutMs);
  const startedAt = Date.now();
  let response: Response | undefined;
  try {
    if (metrics) metrics.originControlCalls += 1;
    response = await Promise.race([
      fetcher(url, {
        method: "POST",
        redirect: "manual",
        signal: controller.signal,
        headers: {
          "Content-Type": "application/json",
          [CHANNEL_AUTH_HEADER]: channelSecret,
        },
        body: JSON.stringify(payload),
      }),
      abortPromise,
    ]);
    if (!allowedStatuses.includes(response.status)) {
      await response.body?.cancel?.().catch(() => {});
      return { ok: false };
    }
    const contentType = response.headers.get("content-type") ?? "";
    const mediaType = contentType.split(";")[0].trim().toLowerCase();
    if (mediaType !== "application/json") {
      await response.body?.cancel?.().catch(() => {});
      return { ok: false };
    }
    const text = await Promise.race([response.text(), abortPromise]);
    const parsed = JSON.parse(text) as T;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return { ok: false };
    }
    return { ok: true, status: response.status, data: parsed };
  } catch {
    controller.abort();
    await response?.body?.cancel?.().catch(() => {});
    return { ok: false };
  } finally {
    clearTimeout(timer);
    if (metrics) metrics.decisionLatencyMsTotal += Math.max(0, Date.now() - startedAt);
  }
}

async function postControlJson<T>(
  url: string,
  channelSecret: string,
  payload: unknown,
  fetcher: (input: string, init: RequestInit) => Promise<Response>,
  timeoutMs: number,
  metrics: GatewayMetrics | undefined,
): Promise<{ readonly ok: true; readonly data: T } | { readonly ok: false }> {
  const res = await postControlJsonWithStatuses<T>(
    url,
    channelSecret,
    payload,
    fetcher,
    timeoutMs,
    metrics,
    [200],
  );
  return res.ok ? { ok: true, data: res.data } : { ok: false };
}

function parseFinalizeBody(raw: Uint8Array): StagedPartRef[] | null {
  try {
    const text = new TextDecoder("utf-8", { fatal: true }).decode(raw);
    const doc = JSON.parse(text) as Record<string, unknown>;
    if (!doc || typeof doc !== "object" || Array.isArray(doc)) return null;
    const keys = Object.keys(doc);
    if (
      keys.length !== 1 ||
      !Array.isArray(doc.staged_parts) ||
      doc.staged_parts.length === 0 ||
      doc.staged_parts.length > MAX_STAGED_PARTS
    ) {
      return null;
    }
    const parts: StagedPartRef[] = [];
    let expectedOffset = 0;
    for (let i = 0; i < doc.staged_parts.length; i++) {
      const item = doc.staged_parts[i];
      if (!item || typeof item !== "object" || Array.isArray(item)) return null;
      const obj = item as Record<string, unknown>;
      const partKeys = Object.keys(obj);
      if (partKeys.length !== 3) return null;
      const partIndex = obj.part_index;
      const range = validateByteInterval(obj.range);
      const sha256 = obj.sha256;
      if (
        typeof partIndex !== "number" ||
        !Number.isSafeInteger(partIndex) ||
        partIndex !== i ||
        partIndex >= MAX_STAGED_PARTS ||
        !range ||
        range.start !== expectedOffset ||
        range.end_inclusive >= MAX_BLOB_OBJECT_BYTES ||
        !isValidSha256Hex(sha256)
      ) {
        return null;
      }
      expectedOffset = range.end_inclusive + 1;
      if (expectedOffset > MAX_BLOB_OBJECT_BYTES) {
        return null;
      }
      parts.push({ part_index: partIndex, range, sha256 });
    }
    return parts;
  } catch {
    return null;
  }
}

export async function handleBlobRequest(request: Request, env: BlobWorkerEnv): Promise<Response> {
  const decisionId = crypto.randomUUID();
  const method = request.method.toUpperCase();
  const metrics = env.METRICS;
  if (metrics) metrics.workerRequests += 1;

  // 1. Validate regional configuration & hard KSA/AE exclusion + R2 jurisdiction attestation.
  if (!isBlobRegion(env.REGION)) {
    recordDenial(metrics, "residency_violation");
    return genericError(method, 503, "Service Unavailable", decisionId, null);
  }
  const region: BlobRegion = env.REGION;
  const expected = expectedRegionConfig(region);
  if (
    env.BLOB_HOST !== expected.host ||
    env.WEB_ORIGIN !== expected.webOrigin ||
    env.AUTH_ORIGIN !== expected.authOrigin ||
    env.EXPECTED_JURISDICTION !== expected.jurisdiction ||
    (env.BLOBS.jurisdiction !== undefined && env.BLOBS.jurisdiction !== expected.jurisdiction)
  ) {
    recordDenial(metrics, "residency_violation");
    return genericError(method, 503, "Service Unavailable", decisionId, null);
  }

  // 2. Enforce exact canonical HTTPS host and strict path allowlist (no arbitrary R2 keys).
  let parsed: URL;
  try {
    parsed = new URL(request.url);
  } catch {
    recordDenial(metrics, "access_denied");
    return genericError(method, 400, "Bad Request", decisionId, null);
  }
  if (
    parsed.protocol !== "https:" ||
    parsed.hostname.toLowerCase() !== expected.host ||
    (parsed.port !== "" && parsed.port !== "443") ||
    parsed.username !== "" ||
    parsed.password !== ""
  ) {
    recordDenial(metrics, "wrong_audience");
    return genericError(method, 403, "Forbidden", decisionId, null);
  }
  const hostHeader = request.headers.get("host");
  if (hostHeader !== null) {
    const normalized = hostHeader.trim().toLowerCase();
    if (normalized !== expected.host && normalized !== `${expected.host}:443`) {
      recordDenial(metrics, "wrong_audience");
      return genericError(method, 403, "Forbidden", decisionId, null);
    }
  }
  if (hasRawUrlViolation(request.url)) {
    recordDenial(metrics, "access_denied");
    return genericError(method, 400, "Bad Request", decisionId, null);
  }

  const pathname = parsed.pathname;
  if (pathname !== BLOB_DATA_PATH && pathname !== BLOB_FINALIZE_PATH) {
    recordDenial(metrics, "access_denied");
    return genericError(method, 404, "Not Found", decisionId, null);
  }

  // 3. Strict regional CORS: allow exact regional web origin OR native clients (absent Origin).
  const originHeader = request.headers.get("origin");
  if (method === "OPTIONS") {
    if (originHeader !== expected.webOrigin) {
      recordDenial(metrics, "wrong_audience");
      return genericError(method, 403, "Forbidden", decisionId, null);
    }
    const headers = new Headers({
      "Access-Control-Allow-Methods": ALLOWED_CORS_METHODS,
      "Access-Control-Allow-Headers": ALLOWED_CORS_HEADERS,
      "Access-Control-Max-Age": "600",
    });
    applyBlobSecurityHeaders(headers, decisionId, expected.webOrigin);
    // OPTIONS reveals zero object state and performs zero authorizer or R2 calls.
    return new Response(null, { status: 204, headers });
  }

  let corsOrigin: string | null = null;
  if (originHeader !== null) {
    if (originHeader !== expected.webOrigin) {
      recordDenial(metrics, "wrong_audience");
      return genericError(method, 403, "Forbidden", decisionId, null);
    }
    corsOrigin = expected.webOrigin;
  }

  // Regional cookies must never be sent to the blob gateway.
  if (request.headers.has("cookie")) {
    recordDenial(metrics, "access_denied");
    return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
  }

  // Enforce method/endpoint mapping.
  if (
    (pathname === BLOB_DATA_PATH && method !== "GET" && method !== "HEAD" && method !== "PUT") ||
    (pathname === BLOB_FINALIZE_PATH && method !== "POST")
  ) {
    recordDenial(metrics, "method_mismatch");
    return genericError(method, 405, "Method Not Allowed", decisionId, corsOrigin, {
      Allow: pathname === BLOB_FINALIZE_PATH ? "POST, OPTIONS" : "GET, HEAD, PUT, OPTIONS",
    });
  }

  // 4. Enforce rollout posture (deny-first deploy & emergency rollback).
  const rollout: RolloutMode =
    env.ROLLOUT_MODE === "enabled" || env.ROLLOUT_MODE === "canary"
      ? env.ROLLOUT_MODE
      : "deny_first";
  if (rollout === "deny_first") {
    recordDenial(metrics, "rollout_closed");
    return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
      "Retry-After": "1",
    });
  }

  const verifyKeys = parseVerifyKeys(env.GRANT_VERIFY_KEYS_JSON);
  const parsedMinEpoch = parseMinGrantEpoch(env.MIN_GRANT_EPOCH);
  if (
    !verifyKeys ||
    !parsedMinEpoch.ok ||
    !env.AUTHORIZER_CHANNEL_SECRET ||
    env.AUTHORIZER_CHANNEL_SECRET.length < 32
  ) {
    recordDenial(metrics, "authority_unavailable");
    return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
      "Retry-After": "1",
    });
  }

  // 5. Verify signed grant + proof headers BEFORE calling authorizer or touching R2.
  const grantToken = request.headers.get(BLOB_GRANT_HEADER);
  const proofToken = request.headers.get(BLOB_PROOF_HEADER);
  if (!grantToken || !proofToken) {
    recordDenial(metrics, "invalid_grant");
    return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
  }

  const nowSecs = env.NOW_SECS ? env.NOW_SECS() : Math.floor(Date.now() / 1000);
  const grantResult = await verifyGrantToken(grantToken, {
    expectedRegion: region,
    expectedIssuer: expected.authOrigin,
    expectedAudience: `https://${expected.host}`,
    expectedMinEpoch: parsedMinEpoch.value,
    nowSecs,
    verifyKeys,
  });
  if (!grantResult.ok) {
    recordDenial(metrics, grantResult.reason);
    return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
  }
  const grant = grantResult.claims;

  // Canary rollout admits only explicitly allowlisted synthetic canary workspaces.
  if (rollout === "canary") {
    const allowlist = new Set(
      (env.CANARY_WORKSPACES ?? "")
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s.length > 0),
    );
    if (!allowlist.has(grant.workspace_handle)) {
      recordDenial(metrics, "rollout_closed");
      return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
        "Retry-After": "1",
      });
    }
  }

  if (expectedHttpMethod(grant.method) !== method) {
    recordDenial(metrics, "method_mismatch");
    return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
  }

  const expectedUrl = expectedBlobUrl(region, grant.method);
  const grantHash = await sha256Base64Url(grantToken);
  const proofResult = await verifyProofToken(proofToken, {
    expectedJkt: grant.cnf_jkt,
    expectedMethod: method,
    expectedUrl,
    expectedGrantHash: grantHash,
    nowSecs,
  });
  if (!proofResult.ok) {
    recordDenial(metrics, proofResult.reason);
    return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
  }
  if (metrics) metrics.grantsVerified += 1;

  // 6. Validate Range / PUT body / Finalize payload BEFORE calling authorizer or R2.
  let requestRange: ByteInterval | undefined;
  let putBody: Uint8Array | undefined;
  let putDigestHex: string | undefined;
  let stagedParts: StagedPartRef[] | undefined;
  let finalizeManifestSha: string | undefined;

  if (method === "GET" || method === "HEAD") {
    const parsedRange = parseStrictByteRange(request.headers.get("range"));
    if (
      !parsedRange ||
      parsedRange.start !== grant.range.start ||
      parsedRange.end_inclusive !== grant.range.end_inclusive
    ) {
      recordDenial(metrics, "range_mismatch");
      return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
    }
    requestRange = parsedRange;
  } else if (method === "PUT") {
    const parsedRange = parseStrictByteRange(request.headers.get("range"));
    if (
      !parsedRange ||
      parsedRange.start !== grant.range.start ||
      parsedRange.end_inclusive !== grant.range.end_inclusive
    ) {
      recordDenial(metrics, "range_mismatch");
      return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
    }
    requestRange = parsedRange;
    const declaredLen = request.headers.get("content-length");
    if (declaredLen !== null) {
      const numericLen = Number(declaredLen);
      if (!Number.isSafeInteger(numericLen) || numericLen <= 0 || numericLen > grant.max_bytes) {
        recordDenial(metrics, "oversized_body");
        return genericError(method, 413, "Payload Too Large", decisionId, corsOrigin);
      }
    }
    const maxPutBytes = Math.min(grant.max_bytes, MAX_BLOB_CHUNK_BYTES);
    const bodyBytes = await readBoundedBody(request, maxPutBytes);
    if (bodyBytes === null) {
      recordDenial(metrics, "oversized_body");
      return genericError(method, 413, "Payload Too Large", decisionId, corsOrigin);
    }
    const expectedLen = parsedRange.end_inclusive - parsedRange.start + 1;
    if (bodyBytes.byteLength !== expectedLen) {
      recordDenial(metrics, "oversized_body");
      return genericError(method, 400, "Bad Request", decisionId, corsOrigin);
    }
    const actualDigest = await sha256Hex(bodyBytes);
    const headerDigest = request.headers.get(BLOB_DIGEST_HEADER);
    if (
      !grant.expected_sha256 ||
      actualDigest !== grant.expected_sha256 ||
      (headerDigest !== null && headerDigest !== actualDigest)
    ) {
      recordDenial(metrics, "digest_mismatch");
      return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
    }
    putBody = bodyBytes;
    putDigestHex = actualDigest;
  } else if (method === "POST") {
    // 256 KiB cap accommodates up to MAX_STAGED_PARTS (512) JSON part descriptors safely.
    const rawBody = await readBoundedBody(request, 256 * 1024);
    if (rawBody === null) {
      recordDenial(metrics, "oversized_body");
      return genericError(method, 413, "Payload Too Large", decisionId, corsOrigin);
    }
    const parsedParts = parseFinalizeBody(rawBody);
    if (!parsedParts) {
      recordDenial(metrics, "invalid_grant");
      return genericError(method, 400, "Bad Request", decisionId, corsOrigin);
    }
    const manifestSha = await computePartsManifestSha256(parsedParts);
    if (!grant.expected_sha256 || grant.expected_sha256 !== manifestSha) {
      recordDenial(metrics, "digest_mismatch");
      return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
    }
    stagedParts = parsedParts;
    finalizeManifestSha = manifestSha;
  }

  // 7. Call fixed regional primary authorizer (`POST /internal/blob/authorize`) with NO redirects
  //    and ONE end-to-end 2 s deadline covering fetch + body read. Zero object bytes on this channel.
  const authPayload: AuthorizeBlobRequest = {
    decision_id: decisionId,
    region,
    grant_token: grantToken,
    proof_token: proofToken,
    http_method: method,
    ...(requestRange ? { range: requestRange } : {}),
    ...(putBody ? { content_length: putBody.byteLength, content_sha256: putDigestHex } : {}),
    ...(stagedParts ? { staged_parts: stagedParts } : {}),
  };

  const authUrl = `${expected.authOrigin}${INTERNAL_AUTHORIZE_PATH}`;
  const fetcher = env.AUTHORIZER_FETCH ?? fetch;
  const timeoutMs = env.AUTHORIZE_TIMEOUT_MS ?? AUTHORIZE_DEADLINE_MS;
  const authResult = await postControlJson<AuthorizeBlobResponse>(
    authUrl,
    env.AUTHORIZER_CHANNEL_SECRET,
    authPayload,
    fetcher,
    timeoutMs,
    metrics,
  );
  if (!authResult.ok) {
    recordDenial(metrics, "authority_unavailable");
    return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
      "Retry-After": "1",
    });
  }
  const decision = authResult.data;

  if (
    decision.decision_id !== decisionId ||
    decision.allowed !== true ||
    typeof decision.storage_key !== "string" ||
    decision.storage_key.length === 0
  ) {
    const denyReason = sanitizeDenyReason(decision.reason);
    recordDenial(metrics, denyReason);
    return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
  }

  if (metrics) metrics.authorizeAllowed += 1;
  const storageKey = decision.storage_key;

  // 8. Execute ONLY the authorized R2 binding operation using the server-derived key.
  try {
    if (method === "GET") {
      const range = requestRange!;
      const len = range.end_inclusive - range.start + 1;
      if (metrics) metrics.r2ClassBOps += 1;
      const obj = await env.BLOBS.get(storageKey, { range: { offset: range.start, length: len } });
      if (!obj || obj.body === null) {
        recordDenial(metrics, "storage_unavailable");
        return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
          "Retry-After": "1",
        });
      }
      if (
        typeof decision.total_bytes !== "number" ||
        !Number.isSafeInteger(decision.total_bytes) ||
        obj.size !== decision.total_bytes ||
        range.end_inclusive >= obj.size
      ) {
        if (obj.body instanceof ReadableStream) {
          await obj.body.cancel().catch(() => {});
        }
        recordDenial(metrics, "storage_unavailable");
        return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
          "Retry-After": "1",
        });
      }
      const totalBytes = decision.total_bytes;
      const headers = new Headers({
        "Content-Type": "application/octet-stream",
        "Content-Range": formatContentRange(range, totalBytes),
        "Content-Length": String(len),
      });
      if (obj.etag) headers.set("ETag", obj.etag);
      if (decision.chunk_sha256) headers.set(BLOB_DIGEST_HEADER, decision.chunk_sha256);
      applyBlobSecurityHeaders(headers, decisionId, corsOrigin);
      if (metrics) {
        metrics.chunksTransferred += 1;
        metrics.bytesTransferred += len;
      }
      return new Response(obj.body, { status: 206, headers });
    }

    if (method === "HEAD") {
      const range = requestRange!;
      const len = range.end_inclusive - range.start + 1;
      if (metrics) metrics.r2ClassBOps += 1;
      const meta = await env.BLOBS.head(storageKey);
      if (
        !meta ||
        typeof decision.total_bytes !== "number" ||
        !Number.isSafeInteger(decision.total_bytes) ||
        meta.size !== decision.total_bytes ||
        range.end_inclusive >= meta.size
      ) {
        recordDenial(metrics, "storage_unavailable");
        return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
          "Retry-After": "1",
        });
      }
      const totalBytes = decision.total_bytes;
      const headers = new Headers({
        "Content-Type": "application/octet-stream",
        "Content-Range": formatContentRange(range, totalBytes),
        "Content-Length": String(len),
      });
      if (meta.etag) headers.set("ETag", meta.etag);
      applyBlobSecurityHeaders(headers, decisionId, corsOrigin);
      return new Response(null, { status: 206, headers });
    }

    if (method === "PUT") {
      const bytes = putBody!;
      if (
        decision.expected_sha256 &&
        decision.expected_sha256 !== putDigestHex
      ) {
        recordDenial(metrics, "digest_mismatch");
        return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
      }
      if (metrics) metrics.r2ClassAOps += 1;
      const putMeta = await env.BLOBS.put(storageKey, bytes, { sha256: putDigestHex });
      const headers = new Headers({ "Content-Type": "application/json; charset=utf-8" });
      if (putMeta.etag) headers.set("ETag", putMeta.etag);
      applyBlobSecurityHeaders(headers, decisionId, corsOrigin);
      if (metrics) {
        metrics.chunksTransferred += 1;
        metrics.bytesTransferred += bytes.byteLength;
      }
      return new Response(
        JSON.stringify({
          decision_id: decisionId,
          sha256: putDigestHex,
          bytes: bytes.byteLength,
        }),
        { status: 201, headers },
      );
    }

    // POST /v1/blob/finalize (Two-Phase Bounded R2 Multipart Publish):
    // Phase 1 verified grants, part ownership, and server manifest digest without moving the live
    // pointer, and returned a part-count-scaled `finalize_expires_at` deadline.
    // Stream every two contiguous <=4 MiB staged parts directly into ONE preallocated reusable
    // <=8 MiB buffer (verifying each staged part's SHA-256 in place BEFORE uploading), satisfying
    // R2's >=5 MiB uniform non-final part rule (`EntityTooSmall 10011` / `InvalidPart 10048`)
    // while keeping peak Worker buffer allocation <= 8 MiB and <= 256 R2 parts (<= 772 total
    // subrequests for 2 GiB). Account for `MAX_GRANT_CLOCK_SKEW_SECS` on every deadline check
    // and abort instead of completing after expiry.
    const stagedKeys = decision.staged_storage_keys ?? [];
    const expectedParts = stagedParts ?? [];
    const totalBytes = decision.total_bytes;
    const manifestSha = finalizeManifestSha!;
    const finalizeDeadline = decision.finalize_expires_at;
    const currentNowSecs = (): number =>
      env.NOW_SECS ? env.NOW_SECS() : Math.floor(Date.now() / 1000);
    const isFinalizeExpired = (): boolean =>
      currentNowSecs() + MAX_GRANT_CLOCK_SKEW_SECS >= (finalizeDeadline as number);
    if (
      stagedKeys.length === 0 ||
      stagedKeys.length > MAX_STAGED_PARTS ||
      stagedKeys.length !== expectedParts.length ||
      typeof totalBytes !== "number" ||
      !Number.isSafeInteger(totalBytes) ||
      totalBytes <= 0 ||
      totalBytes > MAX_BLOB_OBJECT_BYTES ||
      decision.expected_sha256 !== manifestSha ||
      typeof finalizeDeadline !== "number" ||
      !Number.isSafeInteger(finalizeDeadline)
    ) {
      recordDenial(metrics, "storage_unavailable");
      return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
        "Retry-After": "1",
      });
    }
    if (isFinalizeExpired()) {
      recordDenial(metrics, "expired_grant");
      return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
        "Retry-After": "1",
      });
    }

    // Single reusable <=8 MiB buffer shared across all multipart pairs (avoids 16 MiB double-copy).
    const maxCombinedBytes = Math.min(
      totalBytes,
      R2_STAGED_PARTS_PER_MULTIPART * MAX_BLOB_CHUNK_BYTES,
    );
    const pairBuffer = new Uint8Array(maxCombinedBytes);

    const fetchVerifiedStagedPartInto = async (index: number, offset: number): Promise<number> => {
      if (isFinalizeExpired()) {
        throw new FinalizeFailure("expired_grant");
      }
      const partKey = stagedKeys[index];
      const partRef = expectedParts[index];
      const expectedPartLen = partRef.range.end_inclusive - partRef.range.start + 1;
      if (
        expectedPartLen > MAX_BLOB_CHUNK_BYTES ||
        offset + expectedPartLen > pairBuffer.byteLength ||
        partRef.range.end_inclusive >= totalBytes
      ) {
        throw new FinalizeFailure("storage_unavailable");
      }
      if (metrics) metrics.r2ClassBOps += 1;
      const obj = await env.BLOBS.get(partKey);
      if (!obj || obj.body === null || obj.size !== expectedPartLen) {
        if (obj?.body instanceof ReadableStream) {
          await obj.body.cancel().catch(() => {});
        }
        throw new FinalizeFailure("storage_unavailable");
      }
      const partSlice = pairBuffer.subarray(offset, offset + expectedPartLen);
      const okRead = await readBodyInto(obj.body, partSlice);
      if (!okRead) {
        throw new FinalizeFailure("storage_unavailable");
      }
      const actualPartSha = await sha256Hex(partSlice);
      if (actualPartSha !== partRef.sha256) {
        throw new FinalizeFailure("digest_mismatch");
      }
      return expectedPartLen;
    };

    if (metrics) metrics.r2ClassAOps += 1;
    const multipart = await env.BLOBS.createMultipartUpload(storageKey);
    const uploadedParts: R2UploadedPart[] = [];
    try {
      let r2PartNumber = 1;
      for (let i = 0; i < stagedKeys.length; i += R2_STAGED_PARTS_PER_MULTIPART) {
        let combinedLen = await fetchVerifiedStagedPartInto(i, 0);
        if (i + 1 < stagedKeys.length) {
          combinedLen += await fetchVerifiedStagedPartInto(i + 1, combinedLen);
        }
        const uploadPayload = pairBuffer.subarray(0, combinedLen);
        const isFinalR2Part = i + R2_STAGED_PARTS_PER_MULTIPART >= stagedKeys.length;
        if (!isFinalR2Part && uploadPayload.byteLength < R2_MIN_MULTIPART_PART_BYTES) {
          throw new FinalizeFailure("storage_unavailable");
        }
        if (isFinalizeExpired()) {
          throw new FinalizeFailure("expired_grant");
        }
        if (metrics) metrics.r2ClassAOps += 1;
        const uploaded = await multipart.uploadPart(r2PartNumber, uploadPayload);
        uploadedParts.push(uploaded);
        r2PartNumber += 1;
      }
      // Re-check pending finalize deadline (with clock skew margin) right before complete();
      // abort rather than publishing an object whose Phase-2 commit window has expired.
      if (isFinalizeExpired()) {
        throw new FinalizeFailure("expired_grant");
      }
      if (metrics) metrics.r2ClassAOps += 1;
      await multipart.complete(uploadedParts);
    } catch (err) {
      await multipart.abort().catch(() => {});
      const denyReason = err instanceof FinalizeFailure ? err.reason : "storage_unavailable";
      recordDenial(metrics, denyReason);
      return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
        "Retry-After": "1",
      });
    }

    // Do NOT delete `storageKey` inline if Phase 2 commit fails: the published key is
    // content-derived and may already be live for another document/version. Unreferenced
    // published keys are reclaimed asynchronously by `drive_sweep_orphaned_published_objects`.
    const commitPayload: CommitBlobRequest = {
      decision_id: decisionId,
      region,
      storage_key: storageKey,
      total_bytes: totalBytes,
      manifest_sha256: manifestSha,
    };
    const commitUrl = `${expected.authOrigin}${INTERNAL_COMMIT_PATH}`;
    const commitResult = await postControlJson<CommitBlobResponse>(
      commitUrl,
      env.AUTHORIZER_CHANNEL_SECRET,
      commitPayload,
      fetcher,
      timeoutMs,
      metrics,
    );
    if (!commitResult.ok) {
      recordDenial(metrics, "authority_unavailable");
      return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
        "Retry-After": "1",
      });
    }
    const commitDecision = commitResult.data;
    if (commitDecision.decision_id !== decisionId || commitDecision.committed !== true) {
      const denyReason = sanitizeDenyReason(commitDecision.reason);
      recordDenial(metrics, denyReason);
      return genericError(method, 403, "Forbidden", decisionId, corsOrigin);
    }

    const headers = new Headers({ "Content-Type": "application/json; charset=utf-8" });
    applyBlobSecurityHeaders(headers, decisionId, corsOrigin);
    return new Response(
      JSON.stringify({
        decision_id: decisionId,
        object_version: commitDecision.object_version ?? grant.object_version,
        total_bytes: commitDecision.total_bytes ?? totalBytes,
      }),
      { status: 200, headers },
    );
  } catch {
    recordDenial(metrics, "storage_unavailable");
    return genericError(method, 503, "Service Unavailable", decisionId, corsOrigin, {
      "Retry-After": "1",
    });
  }
}

/**
 * Verify an asymmetric ES256 server-signed GC deletion ticket against `GRANT_VERIFY_KEYS_JSON`
 * (never using `AUTHORIZER_CHANNEL_SECRET`), delete the marked object from the regional R2
 * binding ONLY if `exp - nowSecs >= GC_DELETE_MIN_REMAINING_SECS`, and confirm deletion with
 * `POST /internal/blob/gc/confirm` ONLY after `BLOBS.delete` succeeds.
 *
 * Distinct outcomes:
 * - `"rejected_ticket"`: ES256 signature/expiry margin/region/key invalid -> zero R2 calls.
 * - `"confirmed"`: R2 DELETE succeeded and server returned HTTP 200 (`confirmed: true`).
 * - `"conflict"`: server returned HTTP 409 (row not marked, `pending_delete_at` mismatch, or re-referenced).
 * - `"retryable_error"`: R2 DELETE or transport/503 failure (retryable on next cron tick).
 */
export async function executeTicketedGcDelete(
  ticket: GcDeleteTicket,
  env: BlobWorkerEnv,
): Promise<GcDeleteOutcome> {
  if (!isBlobRegion(env.REGION)) {
    return "retryable_error";
  }
  const region: BlobRegion = env.REGION;
  const expected = expectedRegionConfig(region);
  const verifyKeys = parseVerifyKeys(env.GRANT_VERIFY_KEYS_JSON);
  if (
    !verifyKeys ||
    env.AUTH_ORIGIN !== expected.authOrigin ||
    env.EXPECTED_JURISDICTION !== expected.jurisdiction ||
    (env.BLOBS.jurisdiction !== undefined && env.BLOBS.jurisdiction !== expected.jurisdiction) ||
    !env.AUTHORIZER_CHANNEL_SECRET ||
    env.AUTHORIZER_CHANNEL_SECRET.length < 32 ||
    typeof env.BLOBS.delete !== "function"
  ) {
    return "retryable_error";
  }

  if (typeof ticket.ticket_token !== "string" || ticket.ticket_token.length === 0) {
    return "rejected_ticket";
  }
  const nowSecs = env.NOW_SECS ? env.NOW_SECS() : Math.floor(Date.now() / 1000);
  const verified = await verifyGcTicketToken(ticket.ticket_token, {
    expectedRegion: region,
    expectedIssuer: expected.authOrigin,
    expectedAudience: expectedGcTicketAudience(region),
    nowSecs,
    minRemainingSecs: GC_DELETE_MIN_REMAINING_SECS,
    verifyKeys,
  });
  if (!verified.ok) {
    return "rejected_ticket";
  }
  const claims = verified.claims;

  try {
    if (env.METRICS) env.METRICS.r2ClassAOps += 1;
    await env.BLOBS.delete(claims.storage_key);
  } catch {
    return "retryable_error";
  }

  const decisionId = crypto.randomUUID();
  const fetcher = env.AUTHORIZER_FETCH ?? fetch;
  const timeoutMs = env.AUTHORIZE_TIMEOUT_MS ?? AUTHORIZE_DEADLINE_MS;
  const confirmUrl = `${expected.authOrigin}${INTERNAL_GC_CONFIRM_PATH}`;
  const confirmPayload: ConfirmDeleteBlobRequest = {
    decision_id: decisionId,
    region,
    ticket_token: ticket.ticket_token,
  };
  const confirmResult = await postControlJsonWithStatuses<ConfirmDeleteBlobResponse>(
    confirmUrl,
    env.AUTHORIZER_CHANNEL_SECRET,
    confirmPayload,
    fetcher,
    timeoutMs,
    env.METRICS,
    [200, 409],
  );
  if (!confirmResult.ok) {
    return "retryable_error";
  }
  if (confirmResult.status === 409) {
    return "conflict";
  }
  if (confirmResult.data.decision_id !== decisionId) {
    return "retryable_error";
  }
  if (confirmResult.data.confirmed === true) {
    return "confirmed";
  }
  return confirmResult.data.reason === "version_mismatch" ? "conflict" : "retryable_error";
}

/**
 * Worker `scheduled()` cron handler for orphan published R2 object GC:
 * 1. Calls `POST ${AUTH_ORIGIN}/internal/blob/gc/sweep` under dedicated `GC_SWEEP_DEADLINE_MS`
 *    with internal constant `GC_SWEEP_BATCH_LIMIT` to obtain ES256-signed deletion tickets.
 * 2. Verifies each ticket's ES256 signature against `GRANT_VERIFY_KEYS_JSON` and remaining
 *    lifetime >= `AUTHORIZE_DEADLINE + MAX_GRANT_CLOCK_SKEW_SECS` before calling `BLOBS.delete`.
 * 3. Calls `POST ${AUTH_ORIGIN}/internal/blob/gc/confirm` with the signed ticket.
 *
 * Runs strictly on Worker cron triggers — never exposed as an inbound public HTTP route.
 */
export async function handleScheduledGc(
  _controller: { readonly cron?: string } | undefined,
  env: BlobWorkerEnv,
): Promise<ScheduledGcSummary> {
  if (!isBlobRegion(env.REGION)) {
    return { swept: 0, rejectedTickets: 0, confirmed: 0, conflicts: 0, retryableErrors: 1 };
  }
  const region: BlobRegion = env.REGION;
  const expected = expectedRegionConfig(region);
  const verifyKeys = parseVerifyKeys(env.GRANT_VERIFY_KEYS_JSON);
  if (
    !verifyKeys ||
    env.AUTH_ORIGIN !== expected.authOrigin ||
    env.EXPECTED_JURISDICTION !== expected.jurisdiction ||
    (env.BLOBS.jurisdiction !== undefined && env.BLOBS.jurisdiction !== expected.jurisdiction) ||
    !env.AUTHORIZER_CHANNEL_SECRET ||
    env.AUTHORIZER_CHANNEL_SECRET.length < 32
  ) {
    return { swept: 0, rejectedTickets: 0, confirmed: 0, conflicts: 0, retryableErrors: 1 };
  }

  const decisionId = crypto.randomUUID();
  const fetcher = env.AUTHORIZER_FETCH ?? fetch;
  const sweepTimeoutMs = env.GC_SWEEP_TIMEOUT_MS ?? GC_SWEEP_DEADLINE_MS;
  const sweepUrl = `${expected.authOrigin}${INTERNAL_GC_SWEEP_PATH}`;
  const sweepPayload: GcSweepRequest = {
    decision_id: decisionId,
    region,
    limit: GC_SWEEP_BATCH_LIMIT,
  };
  const sweepResult = await postControlJson<GcSweepResponse>(
    sweepUrl,
    env.AUTHORIZER_CHANNEL_SECRET,
    sweepPayload,
    fetcher,
    sweepTimeoutMs,
    env.METRICS,
  );
  if (
    !sweepResult.ok ||
    sweepResult.data.decision_id !== decisionId ||
    !Array.isArray(sweepResult.data.tickets)
  ) {
    return { swept: 0, rejectedTickets: 0, confirmed: 0, conflicts: 0, retryableErrors: 1 };
  }

  let rejectedTickets = 0;
  let confirmed = 0;
  let conflicts = 0;
  let retryableErrors = 0;
  for (const ticket of sweepResult.data.tickets) {
    const outcome = await executeTicketedGcDelete(ticket, env);
    switch (outcome) {
      case "confirmed":
        confirmed += 1;
        break;
      case "conflict":
        conflicts += 1;
        break;
      case "rejected_ticket":
        rejectedTickets += 1;
        break;
      case "retryable_error":
        retryableErrors += 1;
        break;
    }
  }
  return {
    swept: sweepResult.data.tickets.length,
    rejectedTickets,
    confirmed,
    conflicts,
    retryableErrors,
  };
}

export default {
  fetch: handleBlobRequest,
  scheduled(
    controller: { readonly cron?: string },
    env: BlobWorkerEnv,
    ctx: { waitUntil(promise: Promise<unknown>): void },
  ): void {
    ctx.waitUntil(handleScheduledGc(controller, env));
  },
};
