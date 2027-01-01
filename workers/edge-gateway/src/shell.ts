/**
 * Maktab Anonymous Static Shell Worker (`maktab-shell` at `https://app.maktab.hamzalabs.dev`).
 *
 * Strictly serves ONLY GET/HEAD for `/` and manifest-allowlisted anonymous assets from `ASSETS`.
 * Carries zero session, auth, R2, KV, D1, telemetry, or regional API bindings.
 * Rejects invalid methods, foreign hosts, query parameters, credentials, traversal sequences,
 * and forbidden routes without echoing input, redirecting, setting cookies, or returning HTML
 * fallbacks for missing assets.
 */

import release from "../public/manifest.json" with { type: "json" };

export interface AssetEntry {
  readonly contentType: string;
  readonly immutable: boolean;
  readonly sha256?: string;
}

/** One pinned public font pack. The gateway serves it like any other listed asset. */
export interface PackEntry {
  readonly id: string;
  readonly schema: number;
  readonly version: number;
  readonly path: string;
  readonly brLen: number;
  readonly rawLen: number;
  readonly brSha256: string;
  readonly rawSha256: string;
}

export interface ReleaseManifest {
  readonly schema: number;
  readonly release: string;
  readonly protocolVersion: number;
  readonly host: string;
  /** Only on a release with sharing. The regional server takes no other one. */
  readonly live?: boolean;
  /** With `live`: the digest of the page with `{{manifest-sha256}}` where it names this manifest. */
  readonly pageSha256?: string;
  readonly assets: Readonly<Record<string, AssetEntry>>;
  /** Eager cold-launcher assets, in load order. */
  readonly launcher?: readonly string[];
  /** Pinned entry module of each lazily started engine worker. */
  readonly workers?: Readonly<Record<string, string>>;
  readonly packs?: readonly PackEntry[];
}

export interface AssetsBinding {
  fetch(request: Request): Promise<Response>;
}

export interface EdgeEnv {
  readonly ASSETS: AssetsBinding;
  readonly MANIFEST?: ReleaseManifest;
}

export const CANONICAL_HOST = "app.maktab.hamzalabs.dev";

export const STRICT_CSP = [
  "default-src 'none'",
  "script-src 'self' 'wasm-unsafe-eval'",
  "worker-src 'self'",
  "connect-src 'self'",
  "font-src 'self'",
  "style-src 'self'",
  "img-src 'self' blob:",
  "object-src 'none'",
  "frame-ancestors 'none'",
  "base-uri 'none'",
  "form-action 'none'",
].join("; ");

/**
 * The page is checked again on every visit, and nothing on the way may change it. Without
 * `public` and `no-transform`, Cloudflare adds its Web Analytics script for real browsers:
 * https://developers.cloudflare.com/web-analytics/get-started/
 */
export const PAGE_CACHE_CONTROL = "public, no-cache, no-transform";

export const DEFAULT_MANIFEST: ReleaseManifest = release;
const HASHED_ASSET = /^\/assets\/[a-z0-9_-]+\.([0-9a-f]{12})\.[a-z0-9]+$/;

const FORBIDDEN_PREFIXES = ["/s/", "/sign/", "/auth/", "/api/", "/v1/", "/internal/"];

function applySecurityHeaders(headers: Headers): void {
  headers.delete("set-cookie");
  headers.set("Content-Security-Policy", STRICT_CSP);
  headers.set("Referrer-Policy", "no-referrer");
  headers.set("X-Content-Type-Options", "nosniff");
  // A preview: search engines should not list it yet.
  headers.set("X-Robots-Tag", "noindex");
}

function errorResponse(
  method: string,
  status: number,
  message: string,
  extra?: Record<string, string>,
): Response {
  const headers = new Headers({
    "Content-Type": "text/plain; charset=utf-8",
    "Cache-Control": "no-store",
  });
  if (extra) {
    for (const [k, v] of Object.entries(extra)) {
      headers.set(k, v);
    }
  }
  applySecurityHeaders(headers);
  return new Response(method === "HEAD" ? null : message, { status, headers });
}

/**
 * Inspect the raw request URL string before URL normalization collapses `..` or
 * strips empty `?` query delimiters.
 */
function hasRawPathOrQueryViolation(rawUrl: string): boolean {
  if (rawUrl.includes("?") || rawUrl.includes("#")) {
    return true;
  }
  const schemeIdx = rawUrl.indexOf("://");
  if (schemeIdx === -1) {
    return true;
  }
  const afterScheme = rawUrl.slice(schemeIdx + 3);
  const slashIdx = afterScheme.indexOf("/");
  const authority = slashIdx === -1 ? afterScheme : afterScheme.slice(0, slashIdx);
  if (authority.includes("@")) {
    return true;
  }
  const rawPath = slashIdx === -1 ? "/" : afterScheme.slice(slashIdx);
  const lower = rawPath.toLowerCase();
  if (
    lower.includes("..") ||
    lower.includes("//") ||
    lower.includes("\\") ||
    lower.includes("%2e") ||
    lower.includes("%2f") ||
    lower.includes("%5c") ||
    lower.includes("%00") ||
    rawPath.includes("\0")
  ) {
    return true;
  }
  return false;
}

function isForbiddenRoute(pathname: string): boolean {
  const lower = pathname.toLowerCase();
  if (lower === "/s" || lower === "/sign" || lower === "/auth/callback") {
    return true;
  }
  return FORBIDDEN_PREFIXES.some((prefix) => lower.startsWith(prefix));
}

export async function handleRequest(request: Request, env: EdgeEnv): Promise<Response> {
  const method = request.method.toUpperCase();
  if (method !== "GET" && method !== "HEAD") {
    return errorResponse(method, 405, "Method Not Allowed", { Allow: "GET, HEAD" });
  }

  // Reject Authorization or Proxy-Authorization headers on the anonymous static host.
  if (request.headers.has("authorization") || request.headers.has("proxy-authorization")) {
    return errorResponse(method, 403, "Forbidden");
  }

  let parsed: URL;
  try {
    parsed = new URL(request.url);
  } catch {
    return errorResponse(method, 400, "Bad Request");
  }

  const manifest = env.MANIFEST ?? DEFAULT_MANIFEST;
  const expectedHost = manifest.host.toLowerCase();

  // Enforce exact canonical HTTPS host (check both URL host and Host header if present).
  if (
    parsed.protocol !== "https:" ||
    parsed.hostname.toLowerCase() !== expectedHost ||
    (parsed.port !== "" && parsed.port !== "443")
  ) {
    return errorResponse(method, 403, "Forbidden");
  }
  const hostHeader = request.headers.get("host");
  if (hostHeader !== null) {
    const normalizedHeader = hostHeader.trim().toLowerCase();
    if (normalizedHeader !== expectedHost && normalizedHeader !== `${expectedHost}:443`) {
      return errorResponse(method, 403, "Forbidden");
    }
  }

  // Reject URL userinfo credentials or any query/fragment parameters.
  if (parsed.username !== "" || parsed.password !== "") {
    return errorResponse(method, 403, "Forbidden");
  }
  if (parsed.search !== "" || parsed.hash !== "" || hasRawPathOrQueryViolation(request.url)) {
    return errorResponse(method, 400, "Bad Request");
  }

  const pathname = parsed.pathname;
  if (pathname === "/index.html" || isForbiddenRoute(pathname)) {
    return errorResponse(method, 404, "Not Found");
  }

  if (!Object.prototype.hasOwnProperty.call(manifest.assets, pathname)) {
    return errorResponse(method, 404, "Not Found");
  }
  const entry = manifest.assets[pathname];

  // Construct a clean, anonymous asset request: drop ambient cookies and non-negotiation headers.
  const forwardHeaders = new Headers();
  for (const headerName of ["accept", "accept-encoding", "if-none-match", "if-modified-since"]) {
    const val = request.headers.get(headerName);
    if (val !== null) {
      forwardHeaders.set(headerName, val);
    }
  }
  const cleanUrl = `https://${expectedHost}${pathname === "/" ? "/index.html" : pathname}`;
  const assetRequest = new Request(cleanUrl, {
    method,
    headers: forwardHeaders,
  });

  let assetResponse: Response;
  try {
    assetResponse = await env.ASSETS.fetch(assetRequest);
  } catch {
    return errorResponse(method, 502, "Bad Gateway");
  }
  const mime = assetResponse.headers.get("content-type")?.split(";")[0].trim().toLowerCase();
  if (pathname !== "/" && mime === "text/html") {
    return errorResponse(method, 404, "Not Found");
  }
  if (assetResponse.status !== 200 && assetResponse.status !== 304) {
    return errorResponse(method, 404, "Not Found");
  }

  const outHeaders = new Headers();
  outHeaders.set("Content-Type", entry.contentType);
  outHeaders.set(
    "Cache-Control",
    pathname === "/"
      ? PAGE_CACHE_CONTROL
      : entry.immutable && HASHED_ASSET.test(pathname) ? "public, max-age=31536000, immutable" : "no-cache",
  );
  for (const preserved of ["etag", "content-encoding", "vary", "last-modified"]) {
    const val = assetResponse.headers.get(preserved);
    if (val !== null) {
      outHeaders.set(preserved, val);
    }
  }
  applySecurityHeaders(outHeaders);

  const body = method === "HEAD" || assetResponse.status === 304 ? null : assetResponse.body;
  return new Response(body, {
    status: assetResponse.status,
    headers: outHeaders,
  });
}

export default {
  fetch: handleRequest,
};
