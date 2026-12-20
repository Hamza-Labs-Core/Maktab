/**
 * ES256 (P-256) signed blob grant & proof-of-possession verifier for EU/US R2 gateways.
 *
 * Uses Web Crypto (`crypto.subtle`) only — zero npm dependencies, identical wire format to
 * Rust `maktab-crypto::blob` (`ES256` raw 64-byte `R || S` signatures, RFC 7638 thumbprints).
 */

export const MAX_BLOB_CHUNK_BYTES = 4 * 1024 * 1024;
/**
 * Cloudflare R2 requires every non-final multipart part to be >= 5 MiB and uniform in size
 * (`EntityTooSmall 10011` / `InvalidPart 10048`). Combining two contiguous 4 MiB staged parts
 * produces exact 8 MiB R2 parts with a shorter final part <= 8 MiB.
 */
export const R2_MIN_MULTIPART_PART_BYTES = 5 * 1024 * 1024;
export const R2_STAGED_PARTS_PER_MULTIPART = 2;
/**
 * Maximum staged 4 MiB parts per object (`512 * 4 MiB = 2 GiB`).
 *
 * Worst-case finalize subrequest budget (2 staged parts combined per R2 multipart part):
 *   1 POST /internal/blob/authorize
 * + 1 createMultipartUpload
 * + 512 BLOBS.get (staged parts)
 * + 256 uploadPart (8 MiB combined parts)
 * + 1 complete
 * + 1 POST /internal/blob/commit
 * = 772 subrequests — fits under both the legacy 1,000 Paid Worker subrequest ceiling and
 * Cloudflare's current 10,000 Paid Worker default, with <= 256 R2 parts and <= 8 MiB peak memory.
 */
export const MAX_STAGED_PARTS = 512;
export const MAX_BLOB_OBJECT_BYTES = MAX_STAGED_PARTS * MAX_BLOB_CHUNK_BYTES;
export const PENDING_FINALIZE_BASE_TTL_SECS = 60;
export const PENDING_FINALIZE_PER_PART_TTL_SECS = 2;
export const PENDING_FINALIZE_MAX_TTL_SECS = 900;
export const BLOB_GRANT_TTL_SECS = 30;
export const MAX_GRANT_CLOCK_SKEW_SECS = 5;
/**
 * Minimum grace period (seconds) before an unreferenced published object may be swept for GC
 * (`PENDING_FINALIZE_MAX_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS` = 905 s).
 */
export const ORPHAN_SWEEP_MIN_GRACE_SECS =
  PENDING_FINALIZE_MAX_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS;
export const GC_TICKET_TTL_SECS = 300;
export const MAX_COMPACT_JWS_BYTES = 16 * 1024;
export const MAX_KID_BYTES = 256;
export const BLOB_GRANT_TYP = "maktab-blob-grant+jwt";
export const BLOB_PROOF_TYP = "maktab-blob-proof+jwt";
export const BLOB_GC_TICKET_TYP = "maktab-gc-ticket+jwt";

export function pendingFinalizeTtlSecs(partCount: number): number {
  const count = Math.max(0, Math.floor(partCount));
  return Math.min(
    PENDING_FINALIZE_BASE_TTL_SECS + count * PENDING_FINALIZE_PER_PART_TTL_SECS,
    PENDING_FINALIZE_MAX_TTL_SECS,
  );
}

export type BlobRegion = "eu" | "us";
export type BlobMethod = "get" | "head" | "put_part" | "finalize_upload";
export type BlobRepresentation = "ciphertext_chunk" | "watermarked_tile" | "staged_part";

export type BlobDenyReason =
  | "allowed"
  | "residency_violation"
  | "invalid_grant"
  | "expired_grant"
  | "wrong_region"
  | "wrong_audience"
  | "invalid_proof"
  | "replayed_nonce"
  | "method_mismatch"
  | "range_mismatch"
  | "version_mismatch"
  | "oversized_body"
  | "digest_mismatch"
  | "viewer_source_forbidden"
  | "revoked"
  | "epoch_mismatch"
  | "concurrent_chunk_limit"
  | "access_denied"
  | "rollout_closed"
  | "authority_unavailable"
  | "storage_unavailable";

export const VALID_DENY_REASONS: ReadonlySet<BlobDenyReason> = new Set<BlobDenyReason>([
  "allowed",
  "residency_violation",
  "invalid_grant",
  "expired_grant",
  "wrong_region",
  "wrong_audience",
  "invalid_proof",
  "replayed_nonce",
  "method_mismatch",
  "range_mismatch",
  "version_mismatch",
  "oversized_body",
  "digest_mismatch",
  "viewer_source_forbidden",
  "revoked",
  "epoch_mismatch",
  "concurrent_chunk_limit",
  "access_denied",
  "rollout_closed",
  "authority_unavailable",
  "storage_unavailable",
]);

export function sanitizeDenyReason(raw: unknown): BlobDenyReason {
  return typeof raw === "string" && VALID_DENY_REASONS.has(raw as BlobDenyReason)
    ? (raw as BlobDenyReason)
    : "access_denied";
}

export interface ByteInterval {
  readonly start: number;
  readonly end_inclusive: number;
}

export interface StagedPartRef {
  readonly part_index: number;
  readonly range: ByteInterval;
  readonly sha256: string;
}

export interface BlobGrantClaims {
  readonly iss: string;
  readonly aud: string;
  readonly region: BlobRegion;
  readonly epoch: number;
  readonly jti: string;
  readonly iat: number;
  readonly exp: number;
  readonly workspace_handle: string;
  readonly subject_id: string;
  readonly object_version: string;
  readonly representation: BlobRepresentation;
  readonly method: BlobMethod;
  readonly range: ByteInterval;
  readonly generation: number;
  readonly cnf_jkt: string;
  readonly expected_sha256?: string | null;
  readonly max_bytes: number;
}

export interface BlobProofClaims {
  readonly jti: string;
  readonly htm: string;
  readonly htu: string;
  readonly iat: number;
  readonly grant_hash: string;
}

export interface GcTicketClaims {
  readonly iss: string;
  readonly aud: string;
  readonly region: BlobRegion;
  readonly tenant_id: string;
  readonly workspace_id: string;
  readonly storage_key: string;
  readonly pending_delete_at: number;
  readonly iat: number;
  readonly exp: number;
}

export type GcTicketVerifyResult =
  | { readonly ok: true; readonly kid: string; readonly claims: GcTicketClaims }
  | { readonly ok: false; readonly reason: BlobDenyReason };

export interface PublicEs256Jwk {
  readonly kty: "EC";
  readonly crv: "P-256";
  readonly x: string;
  readonly y: string;
  readonly kid?: string;
  readonly use?: string;
  readonly alg?: string;
}

export type GrantVerifyResult =
  | { readonly ok: true; readonly kid: string; readonly claims: BlobGrantClaims }
  | { readonly ok: false; readonly reason: BlobDenyReason };

export type ProofVerifyResult =
  | { readonly ok: true; readonly claims: BlobProofClaims }
  | { readonly ok: false; readonly reason: BlobDenyReason };

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder("utf-8", { fatal: true });

const FORBIDDEN_GRANT_HEADERS = [
  "jwk",
  "jku",
  "x5u",
  "x5c",
  "x5t",
  "x5t#S256",
  "crit",
  "b64",
  "enc",
  "zip",
];

const FORBIDDEN_PROOF_HEADERS = [
  "jku",
  "x5u",
  "x5c",
  "x5t",
  "x5t#S256",
  "crit",
  "b64",
  "enc",
  "zip",
];

const ALLOWED_GRANT_CLAIM_KEYS = new Set([
  "iss",
  "aud",
  "region",
  "epoch",
  "jti",
  "iat",
  "exp",
  "workspace_handle",
  "subject_id",
  "object_version",
  "representation",
  "method",
  "range",
  "generation",
  "cnf_jkt",
  "expected_sha256",
  "max_bytes",
]);

const ALLOWED_PROOF_CLAIM_KEYS = new Set(["jti", "htm", "htu", "iat", "grant_hash"]);
const ALLOWED_GC_TICKET_CLAIM_KEYS = new Set([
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
const GC_UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function isBlobRegion(value: unknown): value is BlobRegion {
  return value === "eu" || value === "us";
}

export function expectedHttpMethod(method: BlobMethod): string {
  switch (method) {
    case "get":
      return "GET";
    case "head":
      return "HEAD";
    case "put_part":
      return "PUT";
    case "finalize_upload":
      return "POST";
  }
}

export function expectedBlobUrl(region: BlobRegion, method: BlobMethod): string {
  const host = region === "eu" ? "blobs.eu.maktab.hamzalabs.dev" : "blobs.us.maktab.hamzalabs.dev";
  const path = method === "finalize_upload" ? "/v1/blob/finalize" : "/v1/blob";
  return `https://${host}${path}`;
}

export function expectedGcTicketAudience(region: BlobRegion): string {
  const host = region === "eu" ? "blobs.eu.maktab.hamzalabs.dev" : "blobs.us.maktab.hamzalabs.dev";
  return `https://${host}/gc`;
}

export function base64UrlEncode(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function base64UrlDecode(input: string): Uint8Array | null {
  if (!/^[A-Za-z0-9_-]+$/.test(input) || input.length % 4 === 1) {
    return null;
  }
  const padded =
    input.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (input.length % 4)) % 4);
  try {
    const binary = atob(padded);
    const out = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) {
      out[i] = binary.charCodeAt(i);
    }
    if (base64UrlEncode(out) !== input) {
      return null;
    }
    return out;
  } catch {
    return null;
  }
}

export function constantTimeEqual(left: string, right: string): boolean {
  const a = textEncoder.encode(left);
  const b = textEncoder.encode(right);
  if (a.length !== b.length) {
    return false;
  }
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a[i] ^ b[i];
  }
  return diff === 0;
}

export async function sha256Bytes(data: Uint8Array): Promise<Uint8Array> {
  const digest = await crypto.subtle.digest("SHA-256", data);
  return new Uint8Array(digest);
}

export async function sha256Base64Url(input: string): Promise<string> {
  return base64UrlEncode(await sha256Bytes(textEncoder.encode(input)));
}

export async function sha256Hex(data: Uint8Array): Promise<string> {
  const digest = await sha256Bytes(data);
  let hex = "";
  for (let i = 0; i < digest.length; i++) {
    hex += digest[i].toString(16).padStart(2, "0");
  }
  return hex;
}

export function isValidSha256Hex(value: unknown): value is string {
  return typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
}

/**
 * Compute the canonical SHA-256 manifest digest binding every staged part's index,
 * byte interval, and SHA-256 digest. Identical to Rust `compute_parts_manifest_sha256`.
 */
export async function computePartsManifestSha256(parts: readonly StagedPartRef[]): Promise<string> {
  let preimage = "maktab.drive.parts_manifest.v1\n";
  for (const part of parts) {
    preimage += `${part.part_index}:${part.range.start}:${part.range.end_inclusive}:${part.sha256}\n`;
  }
  return sha256Hex(textEncoder.encode(preimage));
}

/**
 * Validate a single aligned chunk byte interval (`1..=4 MiB`, aligned to a 4 MiB chunk boundary).
 */
export function validateByteInterval(range: unknown): ByteInterval | null {
  if (!range || typeof range !== "object" || Array.isArray(range)) {
    return null;
  }
  const obj = range as Record<string, unknown>;
  const keys = Object.keys(obj);
  if (keys.length !== 2 || !("start" in obj) || !("end_inclusive" in obj)) {
    return null;
  }
  const start = obj.start;
  const end = obj.end_inclusive;
  if (
    typeof start !== "number" ||
    typeof end !== "number" ||
    !Number.isSafeInteger(start) ||
    !Number.isSafeInteger(end) ||
    start < 0 ||
    end < start
  ) {
    return null;
  }
  const len = end - start + 1;
  if (len <= 0 || len > MAX_BLOB_CHUNK_BYTES || end >= MAX_BLOB_OBJECT_BYTES) {
    return null;
  }
  if (start % MAX_BLOB_CHUNK_BYTES !== 0) {
    return null;
  }
  if (Math.floor(start / MAX_BLOB_CHUNK_BYTES) !== Math.floor(end / MAX_BLOB_CHUNK_BYTES)) {
    return null;
  }
  return { start, end_inclusive: end };
}

/**
 * Strict HTTP `Range: bytes=<start>-<end>` parser.
 * Rejects multi-range, open-ended, suffix, leading zeros, whitespace, unaligned starts, and >4 MiB.
 */
export function parseStrictByteRange(header: string | null): ByteInterval | null {
  if (header === null) {
    return null;
  }
  const match = /^bytes=(0|[1-9][0-9]*)-(0|[1-9][0-9]*)$/.exec(header);
  if (!match) {
    return null;
  }
  const start = Number(match[1]);
  const end = Number(match[2]);
  return validateByteInterval({ start, end_inclusive: end });
}

export function formatContentRange(range: ByteInterval, totalBytes: number): string {
  return `bytes ${range.start}-${range.end_inclusive}/${totalBytes}`;
}

export function parsePublicEs256Jwk(value: unknown, requireKid: boolean): PublicEs256Jwk | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  const obj = value as Record<string, unknown>;
  if ("d" in obj) {
    return null;
  }
  if (obj.kty !== "EC" || obj.crv !== "P-256") {
    return null;
  }
  if (obj.use !== undefined && obj.use !== "sig") {
    return null;
  }
  if (obj.alg !== undefined && obj.alg !== "ES256") {
    return null;
  }
  if (typeof obj.x !== "string" || typeof obj.y !== "string") {
    return null;
  }
  const xBytes = base64UrlDecode(obj.x);
  const yBytes = base64UrlDecode(obj.y);
  if (!xBytes || !yBytes || xBytes.length !== 32 || yBytes.length !== 32) {
    return null;
  }
  let kid: string | undefined;
  if (obj.kid !== undefined) {
    if (typeof obj.kid !== "string" || obj.kid.length === 0 || obj.kid.length > MAX_KID_BYTES) {
      return null;
    }
    kid = obj.kid;
  } else if (requireKid) {
    return null;
  }
  return {
    kty: "EC",
    crv: "P-256",
    x: obj.x,
    y: obj.y,
    kid,
    use: typeof obj.use === "string" ? obj.use : undefined,
    alg: typeof obj.alg === "string" ? obj.alg : undefined,
  };
}

/**
 * RFC 7638 SHA-256 JWK thumbprint for a P-256 EC public key.
 */
export async function computeJwkThumbprint(jwk: PublicEs256Jwk): Promise<string> {
  const canonical = `{"crv":"P-256","kty":"EC","x":"${jwk.x}","y":"${jwk.y}"}`;
  return sha256Base64Url(canonical);
}

function splitCompactJws(token: string): {
  signingInput: string;
  headerJson: Record<string, unknown>;
  payloadJson: Record<string, unknown>;
  signatureBytes: Uint8Array;
} | null {
  if (token.length === 0 || token.length > MAX_COMPACT_JWS_BYTES) {
    return null;
  }
  if (!/^[A-Za-z0-9_.-]+$/.test(token)) {
    return null;
  }
  const parts = token.split(".");
  if (parts.length !== 3 || !parts[0] || !parts[1] || !parts[2]) {
    return null;
  }
  const headerBytes = base64UrlDecode(parts[0]);
  const payloadBytes = base64UrlDecode(parts[1]);
  const signatureBytes = base64UrlDecode(parts[2]);
  if (!headerBytes || !payloadBytes || !signatureBytes || signatureBytes.length !== 64) {
    return null;
  }
  let headerObj: unknown;
  let payloadObj: unknown;
  try {
    const headerText = textDecoder.decode(headerBytes);
    const payloadText = textDecoder.decode(payloadBytes);
    if (!headerText.startsWith("{") || !payloadText.startsWith("{")) {
      return null;
    }
    headerObj = JSON.parse(headerText);
    payloadObj = JSON.parse(payloadText);
  } catch {
    return null;
  }
  if (
    !headerObj ||
    typeof headerObj !== "object" ||
    Array.isArray(headerObj) ||
    !payloadObj ||
    typeof payloadObj !== "object" ||
    Array.isArray(payloadObj)
  ) {
    return null;
  }
  return {
    signingInput: `${parts[0]}.${parts[1]}`,
    headerJson: headerObj as Record<string, unknown>,
    payloadJson: payloadObj as Record<string, unknown>,
    signatureBytes,
  };
}

async function verifyEs256Signature(
  jwk: PublicEs256Jwk,
  signingInput: string,
  signatureBytes: Uint8Array,
): Promise<boolean> {
  try {
    const key = await crypto.subtle.importKey(
      "jwk",
      { kty: "EC", crv: "P-256", x: jwk.x, y: jwk.y, ext: true },
      { name: "ECDSA", namedCurve: "P-256" },
      false,
      ["verify"],
    );
    return await crypto.subtle.verify(
      { name: "ECDSA", hash: "SHA-256" },
      key,
      signatureBytes,
      textEncoder.encode(signingInput),
    );
  } catch {
    return false;
  }
}

export interface VerifyGrantOptions {
  readonly expectedRegion: BlobRegion;
  readonly expectedIssuer: string;
  readonly expectedAudience: string;
  readonly expectedMinEpoch?: number;
  readonly nowSecs: number;
  readonly verifyKeys: readonly PublicEs256Jwk[];
}

/**
 * Verify a short-lived signed blob grant (`X-Maktab-Blob-Grant`).
 * Enforces `alg=ES256`, `typ=maktab-blob-grant+jwt`, exact `kid` lookup, signature check
 * BEFORE trusting claims, exact region/issuer/audience, <=30 s TTL, fake-clock expiry, and
 * single aligned <=4 MiB byte range.
 */
export async function verifyGrantToken(
  token: string,
  options: VerifyGrantOptions,
): Promise<GrantVerifyResult> {
  const split = splitCompactJws(token);
  if (!split) {
    return { ok: false, reason: "invalid_grant" };
  }
  const { signingInput, headerJson, payloadJson, signatureBytes } = split;
  if (headerJson.alg !== "ES256" || headerJson.typ !== BLOB_GRANT_TYP) {
    return { ok: false, reason: "invalid_grant" };
  }
  for (const forbidden of FORBIDDEN_GRANT_HEADERS) {
    if (forbidden in headerJson) {
      return { ok: false, reason: "invalid_grant" };
    }
  }
  const kid = headerJson.kid;
  if (typeof kid !== "string" || kid.length === 0 || kid.length > MAX_KID_BYTES) {
    return { ok: false, reason: "invalid_grant" };
  }
  const matches = options.verifyKeys.filter(
    (candidate) => candidate.kid !== undefined && constantTimeEqual(candidate.kid, kid),
  );
  if (matches.length !== 1) {
    return { ok: false, reason: "invalid_grant" };
  }
  const validSig = await verifyEs256Signature(matches[0], signingInput, signatureBytes);
  if (!validSig) {
    return { ok: false, reason: "invalid_grant" };
  }

  for (const key of Object.keys(payloadJson)) {
    if (!ALLOWED_GRANT_CLAIM_KEYS.has(key)) {
      return { ok: false, reason: "invalid_grant" };
    }
  }

  const region = payloadJson.region;
  if (!isBlobRegion(region)) {
    return { ok: false, reason: "residency_violation" };
  }
  if (region !== options.expectedRegion) {
    return { ok: false, reason: "wrong_region" };
  }
  if (payloadJson.iss !== options.expectedIssuer) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (payloadJson.aud !== options.expectedAudience) {
    return { ok: false, reason: "wrong_audience" };
  }

  const epoch = payloadJson.epoch;
  const iat = payloadJson.iat;
  const exp = payloadJson.exp;
  const generation = payloadJson.generation;
  const maxBytes = payloadJson.max_bytes;
  if (
    typeof epoch !== "number" ||
    !Number.isSafeInteger(epoch) ||
    epoch < 1 ||
    typeof iat !== "number" ||
    !Number.isSafeInteger(iat) ||
    typeof exp !== "number" ||
    !Number.isSafeInteger(exp) ||
    typeof generation !== "number" ||
    !Number.isSafeInteger(generation) ||
    generation < 1 ||
    typeof maxBytes !== "number" ||
    !Number.isSafeInteger(maxBytes) ||
    maxBytes <= 0
  ) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (options.expectedMinEpoch !== undefined && epoch < options.expectedMinEpoch) {
    return { ok: false, reason: "epoch_mismatch" };
  }
  if (exp <= iat || exp - iat > BLOB_GRANT_TTL_SECS) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (options.nowSecs > exp) {
    return { ok: false, reason: "expired_grant" };
  }
  if (iat > options.nowSecs + MAX_GRANT_CLOCK_SKEW_SECS) {
    return { ok: false, reason: "invalid_grant" };
  }

  const jti = payloadJson.jti;
  const workspaceHandle = payloadJson.workspace_handle;
  const subjectId = payloadJson.subject_id;
  const objectVersion = payloadJson.object_version;
  const cnfJkt = payloadJson.cnf_jkt;
  const representation = payloadJson.representation;
  const method = payloadJson.method;
  if (
    typeof jti !== "string" ||
    jti.length === 0 ||
    typeof workspaceHandle !== "string" ||
    workspaceHandle.length === 0 ||
    typeof subjectId !== "string" ||
    subjectId.length === 0 ||
    typeof objectVersion !== "string" ||
    objectVersion.length === 0 ||
    typeof cnfJkt !== "string" ||
    cnfJkt.length === 0
  ) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (
    representation !== "ciphertext_chunk" &&
    representation !== "watermarked_tile" &&
    representation !== "staged_part"
  ) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (
    method !== "get" &&
    method !== "head" &&
    method !== "put_part" &&
    method !== "finalize_upload"
  ) {
    return { ok: false, reason: "invalid_grant" };
  }

  const range = validateByteInterval(payloadJson.range);
  if (!range) {
    return { ok: false, reason: "range_mismatch" };
  }
  const rangeLen = range.end_inclusive - range.start + 1;
  if (maxBytes > MAX_BLOB_CHUNK_BYTES || (method !== "finalize_upload" && maxBytes > rangeLen)) {
    return { ok: false, reason: "oversized_body" };
  }

  const expectedSha = payloadJson.expected_sha256;
  if (expectedSha !== undefined && expectedSha !== null && !isValidSha256Hex(expectedSha)) {
    return { ok: false, reason: "digest_mismatch" };
  }

  return {
    ok: true,
    kid,
    claims: {
      iss: payloadJson.iss as string,
      aud: payloadJson.aud as string,
      region,
      epoch,
      jti,
      iat,
      exp,
      workspace_handle: workspaceHandle,
      subject_id: subjectId,
      object_version: objectVersion,
      representation,
      method,
      range,
      generation,
      cnf_jkt: cnfJkt,
      expected_sha256: expectedSha ?? undefined,
      max_bytes: maxBytes,
    },
  };
}

export interface VerifyProofOptions {
  readonly expectedJkt: string;
  readonly expectedMethod: string;
  readonly expectedUrl: string;
  readonly expectedGrantHash: string;
  readonly nowSecs: number;
}

/**
 * Verify a client single-use ES256 proof-of-possession JWS (`X-Maktab-Blob-Proof`).
 */
export async function verifyProofToken(
  token: string,
  options: VerifyProofOptions,
): Promise<ProofVerifyResult> {
  const split = splitCompactJws(token);
  if (!split) {
    return { ok: false, reason: "invalid_proof" };
  }
  const { signingInput, headerJson, payloadJson, signatureBytes } = split;
  if (headerJson.alg !== "ES256" || headerJson.typ !== BLOB_PROOF_TYP) {
    return { ok: false, reason: "invalid_proof" };
  }
  for (const forbidden of FORBIDDEN_PROOF_HEADERS) {
    if (forbidden in headerJson) {
      return { ok: false, reason: "invalid_proof" };
    }
  }
  const jwk = parsePublicEs256Jwk(headerJson.jwk, false);
  if (!jwk) {
    return { ok: false, reason: "invalid_proof" };
  }
  const actualJkt = await computeJwkThumbprint(jwk);
  if (!constantTimeEqual(actualJkt, options.expectedJkt)) {
    return { ok: false, reason: "invalid_proof" };
  }
  const validSig = await verifyEs256Signature(jwk, signingInput, signatureBytes);
  if (!validSig) {
    return { ok: false, reason: "invalid_proof" };
  }

  for (const key of Object.keys(payloadJson)) {
    if (!ALLOWED_PROOF_CLAIM_KEYS.has(key)) {
      return { ok: false, reason: "invalid_proof" };
    }
  }

  const jti = payloadJson.jti;
  const htm = payloadJson.htm;
  const htu = payloadJson.htu;
  const iat = payloadJson.iat;
  const grantHash = payloadJson.grant_hash;
  if (
    typeof jti !== "string" ||
    jti.length === 0 ||
    typeof htm !== "string" ||
    typeof htu !== "string" ||
    typeof iat !== "number" ||
    !Number.isSafeInteger(iat) ||
    typeof grantHash !== "string"
  ) {
    return { ok: false, reason: "invalid_proof" };
  }
  if (
    htm !== options.expectedMethod ||
    htu !== options.expectedUrl ||
    !constantTimeEqual(grantHash, options.expectedGrantHash)
  ) {
    return { ok: false, reason: "invalid_proof" };
  }
  if (
    iat > options.nowSecs + MAX_GRANT_CLOCK_SKEW_SECS ||
    options.nowSecs - iat > BLOB_GRANT_TTL_SECS + MAX_GRANT_CLOCK_SKEW_SECS
  ) {
    return { ok: false, reason: "invalid_proof" };
  }

  return {
    ok: true,
    claims: { jti, htm, htu, iat, grant_hash: grantHash },
  };
}

export interface VerifyGcTicketOptions {
  readonly expectedRegion: BlobRegion;
  readonly expectedIssuer: string;
  readonly expectedAudience: string;
  readonly nowSecs: number;
  /** Minimum remaining lifetime (`exp - nowSecs`) required before issuing `BLOBS.delete`. */
  readonly minRemainingSecs: number;
  readonly verifyKeys: readonly PublicEs256Jwk[];
}

/**
 * Verify a server-signed asymmetric ES256 orphan GC deletion ticket (`maktab-gc-ticket+jwt`)
 * against the Worker's pinned public JWKs (`GRANT_VERIFY_KEYS_JSON`). Never uses any shared
 * channel secret. Enforces signature verification BEFORE trusting any claims and requires
 * `exp - nowSecs >= minRemainingSecs` (`AUTHORIZE_DEADLINE + MAX_GRANT_CLOCK_SKEW_SECS`).
 */
export async function verifyGcTicketToken(
  token: string,
  options: VerifyGcTicketOptions,
): Promise<GcTicketVerifyResult> {
  const split = splitCompactJws(token);
  if (!split) {
    return { ok: false, reason: "invalid_grant" };
  }
  const { signingInput, headerJson, payloadJson, signatureBytes } = split;
  if (headerJson.alg !== "ES256" || headerJson.typ !== BLOB_GC_TICKET_TYP) {
    return { ok: false, reason: "invalid_grant" };
  }
  for (const forbidden of FORBIDDEN_GRANT_HEADERS) {
    if (forbidden in headerJson) {
      return { ok: false, reason: "invalid_grant" };
    }
  }
  const kid = headerJson.kid;
  if (typeof kid !== "string" || kid.length === 0 || kid.length > MAX_KID_BYTES) {
    return { ok: false, reason: "invalid_grant" };
  }
  const matches = options.verifyKeys.filter(
    (candidate) => candidate.kid !== undefined && constantTimeEqual(candidate.kid, kid),
  );
  if (matches.length !== 1) {
    return { ok: false, reason: "invalid_grant" };
  }
  const validSig = await verifyEs256Signature(matches[0], signingInput, signatureBytes);
  if (!validSig) {
    return { ok: false, reason: "invalid_grant" };
  }

  for (const key of Object.keys(payloadJson)) {
    if (!ALLOWED_GC_TICKET_CLAIM_KEYS.has(key)) {
      return { ok: false, reason: "invalid_grant" };
    }
  }

  const region = payloadJson.region;
  if (!isBlobRegion(region)) {
    return { ok: false, reason: "residency_violation" };
  }
  if (region !== options.expectedRegion) {
    return { ok: false, reason: "wrong_region" };
  }
  if (payloadJson.iss !== options.expectedIssuer) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (payloadJson.aud !== options.expectedAudience) {
    return { ok: false, reason: "wrong_audience" };
  }

  const tenantId = payloadJson.tenant_id;
  const workspaceId = payloadJson.workspace_id;
  const storageKey = payloadJson.storage_key;
  const pendingDeleteAt = payloadJson.pending_delete_at;
  const iat = payloadJson.iat;
  const exp = payloadJson.exp;
  if (
    typeof tenantId !== "string" ||
    !GC_UUID_RE.test(tenantId) ||
    typeof workspaceId !== "string" ||
    !GC_UUID_RE.test(workspaceId) ||
    typeof storageKey !== "string" ||
    !storageKey.startsWith(`workspaces/${workspaceId}/blobs/`) ||
    !/^workspaces\/[^/]+\/blobs\/[0-9a-f]{64}$/.test(storageKey) ||
    typeof pendingDeleteAt !== "number" ||
    !Number.isSafeInteger(pendingDeleteAt) ||
    pendingDeleteAt <= 0 ||
    typeof iat !== "number" ||
    !Number.isSafeInteger(iat) ||
    typeof exp !== "number" ||
    !Number.isSafeInteger(exp)
  ) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (exp <= iat || exp - iat > GC_TICKET_TTL_SECS) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (iat > options.nowSecs + MAX_GRANT_CLOCK_SKEW_SECS) {
    return { ok: false, reason: "invalid_grant" };
  }
  if (exp - options.nowSecs < options.minRemainingSecs) {
    return { ok: false, reason: "expired_grant" };
  }

  return {
    ok: true,
    kid,
    claims: {
      iss: payloadJson.iss as string,
      aud: payloadJson.aud as string,
      region,
      tenant_id: tenantId,
      workspace_id: workspaceId,
      storage_key: storageKey,
      pending_delete_at: pendingDeleteAt,
      iat,
      exp,
    },
  };
}
