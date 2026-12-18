/**
 * Maktab Anonymous Edge Gateway — Cloudflare Worker Static Assets host for
 * `https://maktab.hamzalabs.dev`.
 *
 * Strictly serves ONLY `/` and allowlisted release assets from `ASSETS`.
 * Carries zero session, auth, R2, KV, D1, telemetry, or regional API bindings.
 * Rejects invalid methods, foreign hosts, query parameters, credentials,
 * traversal sequences, and forbidden routes without echoing input, redirecting,
 * or returning HTML fallbacks.
 */

export interface AssetEntry {
  readonly contentType: string;
  readonly immutable: boolean;
}

export interface ReleaseManifest {
  readonly schema: number;
  readonly release: string;
  readonly protocolVersion: number;
  readonly host: string;
  readonly assets: Readonly<Record<string, AssetEntry>>;
}

export interface AssetsBinding {
  fetch(request: Request): Promise<Response>;
}

export interface EdgeEnv {
  readonly ASSETS: AssetsBinding;
  readonly MANIFEST?: ReleaseManifest;
}

export const CANONICAL_HOST = "maktab.hamzalabs.dev";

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

export const DEFAULT_MANIFEST: ReleaseManifest = {
  schema: 1,
  release: "0.1.0-s01-01",
  protocolVersion: 1,
  host: CANONICAL_HOST,
  assets: {
    "/": {
      contentType: "text/html; charset=utf-8",
      immutable: false,
    },
    "/manifest.json": {
      contentType: "application/json; charset=utf-8",
      immutable: false,
    },
    "/assets/style.css": {
      contentType: "text/css; charset=utf-8",
      immutable: true,
    },
    "/assets/maktab-web.js": {
      contentType: "text/javascript; charset=utf-8",
      immutable: true,
    },
    "/assets/maktab-web_bg.wasm": {
      contentType: "application/wasm",
      immutable: true,
    },
    "/assets/fonts/ui-ar-en.woff2": {
      contentType: "font/woff2",
      immutable: true,
    },
    "/assets/packs/base-doc-pack.br": {
      contentType: "application/octet-stream",
      immutable: true,
    },
  },
};

const FORBIDDEN_PREFIXES = ["/s/", "/sign/", "/auth/", "/api/", "/v1/"];

function applySecurityHeaders(headers: Headers): void {
  headers.set("Content-Security-Policy", STRICT_CSP);
  headers.set("Referrer-Policy", "no-referrer");
  headers.set("X-Content-Type-Options", "nosniff");
}

function errorResponse(status: number, body: string, extra?: Record<string, string>): Response {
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
  return new Response(body, { status, headers });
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
    return errorResponse(405, "Method Not Allowed", { Allow: "GET, HEAD" });
  }

  // Reject Authorization or Proxy-Authorization headers on the anonymous static host.
  if (request.headers.has("authorization") || request.headers.has("proxy-authorization")) {
    return errorResponse(403, "Forbidden");
  }

  let parsed: URL;
  try {
    parsed = new URL(request.url);
  } catch {
    return errorResponse(400, "Bad Request");
  }

  const manifest = env.MANIFEST ?? DEFAULT_MANIFEST;
  const expectedHost = manifest.host.toLowerCase();

  // Enforce exact canonical HTTPS host (check both URL host and Host header if present).
  if (
    parsed.protocol !== "https:" ||
    parsed.hostname.toLowerCase() !== expectedHost ||
    (parsed.port !== "" && parsed.port !== "443")
  ) {
    return errorResponse(403, "Forbidden");
  }
  const hostHeader = request.headers.get("host");
  if (hostHeader !== null) {
    const normalizedHeader = hostHeader.trim().toLowerCase();
    if (normalizedHeader !== expectedHost && normalizedHeader !== `${expectedHost}:443`) {
      return errorResponse(403, "Forbidden");
    }
  }

  // Reject URL userinfo credentials or any query/fragment parameters.
  if (parsed.username !== "" || parsed.password !== "") {
    return errorResponse(403, "Forbidden");
  }
  if (parsed.search !== "" || parsed.hash !== "" || hasRawPathOrQueryViolation(request.url)) {
    return errorResponse(400, "Bad Request");
  }

  const pathname = parsed.pathname;
  if (isForbiddenRoute(pathname)) {
    return errorResponse(404, "Not Found");
  }

  if (!Object.prototype.hasOwnProperty.call(manifest.assets, pathname)) {
    return errorResponse(404, "Not Found");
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
  const cleanUrl = `https://${expectedHost}${pathname}`;
  const assetRequest = new Request(cleanUrl, {
    method,
    headers: forwardHeaders,
  });

  const assetResponse = await env.ASSETS.fetch(assetRequest);
  if (assetResponse.status !== 200 && assetResponse.status !== 304) {
    return errorResponse(404, "Not Found");
  }

  const outHeaders = new Headers();
  outHeaders.set("Content-Type", entry.contentType);
  outHeaders.set(
    "Cache-Control",
    entry.immutable ? "public, max-age=31536000, immutable" : "no-cache",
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
