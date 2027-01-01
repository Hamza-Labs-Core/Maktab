//! The web editor on the address of its own region, so that pages, API and sockets share one
//! origin. The pages are a pack that `workers/edge-gateway/scripts/stage-release.ts` made for
//! this host. It is read and checked once, as the server starts: a pack that is made for
//! another host, without sharing, or that is changed in any file stops the start.
//!
//! Like the Worker of the anonymous preview (`workers/edge-gateway/src/shell.ts`), it answers
//! only for listed files, reads no cookie and never repeats what was asked.

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const PAGE: &str = "/";
const MANIFEST: &str = "/manifest.json";
const ASSETS: &str = "/assets/";
/// Where the page names the digest of the manifest, before that is known.
const SLOT: &str = "{{manifest-sha256}}";

/// The policy of the preview, word for word. `connect-src 'self'` takes in the sockets of the
/// same origin.
const CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; connect-src 'self'; font-src 'self'; style-src 'self'; img-src 'self' blob:; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
const TEXT: &str = "text/plain; charset=utf-8";
/// What an asset may be. HTML is not among it: the page is the only document.
const KINDS: [&str; 7] = [
    "text/css; charset=utf-8",
    "text/javascript; charset=utf-8",
    "application/wasm",
    "application/octet-stream",
    "font/woff2",
    "image/svg+xml",
    TEXT,
];

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    host: String,
    #[serde(default)]
    live: bool,
    /// The digest of the page with `SLOT` in it. The page names the digest of the manifest, so
    /// the manifest cannot name that of the finished page.
    #[serde(default, rename = "pageSha256")]
    page_sha256: Option<String>,
    assets: BTreeMap<String, Asset>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asset {
    content_type: String,
    sha256: Option<String>,
}

struct File {
    kind: &'static str,
    cache: &'static str,
    etag: String,
    body: Bytes,
}

pub struct Pages(HashMap<String, File>);

fn digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(64);
    for byte in maktab_crypto::sha256(bytes) {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// `/assets/<stem>.<12 hex>.<ext>`: the name of a file that never changes. It has no way out of
/// its folder.
fn pinned(path: &str) -> Option<&str> {
    let mut parts = path.strip_prefix(ASSETS)?.split('.');
    let (stem, hash, ext) = (parts.next()?, parts.next()?, parts.next()?);
    let plain = |text: &str, more: &[u8]| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || more.contains(&b))
    };
    let hex = |text: &str| {
        text.len() == 12 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    (parts.next().is_none() && plain(stem, b"-_") && hex(hash) && plain(ext, b"")).then_some(hash)
}

impl Pages {
    /// Reads the pack of `host`. The page names the digest of the manifest, and the manifest
    /// that of every other file, as the browser checks it again, and of the page itself.
    pub fn load(dir: &Path, host: &str) -> Result<Self, &'static str> {
        let read = |name: &str| std::fs::read(dir.join(name));
        let listed = read("manifest.json").map_err(|_| "has no readable manifest.json")?;
        let manifest: Manifest =
            serde_json::from_slice(&listed).map_err(|_| "has a manifest.json that is not valid")?;
        if manifest.schema != 1 {
            return Err("has a manifest.json that is not valid");
        }
        if manifest.host != host {
            return Err("holds a web editor that was staged for another host");
        }
        if !manifest.live {
            return Err("holds a web editor that was staged without sharing");
        }
        let page = read("index.html").map_err(|_| "has no readable index.html")?;
        let pin = digest(&listed);
        let names = format!("name=\"maktab-manifest-sha256\" content=\"{pin}\"");
        let html = std::str::from_utf8(&page)
            .ok()
            .filter(|html| html.contains(&names))
            .ok_or("has an index.html that belongs to another manifest.json")?;
        // The name alone says nothing about the rest: the page may be cut off after it.
        let staged = digest(html.replacen(&pin, SLOT, 1).as_bytes());
        if manifest.page_sha256.as_deref() != Some(staged.as_str()) {
            return Err("has an index.html that is not the one in its manifest.json");
        }
        let mut files = HashMap::new();
        for (path, asset) in &manifest.assets {
            if path == PAGE || path == MANIFEST {
                continue;
            }
            const CHANGED: &str = "has a file that is missing or not the one in its manifest.json";
            let kind = KINDS
                .into_iter()
                .find(|kind| *kind == asset.content_type)
                .ok_or("has a kind of file that is not served")?;
            let short = pinned(path).ok_or("lists a file under a name that is not served")?;
            let body = read(&path[1..]).map_err(|_| CHANGED)?;
            let found = digest(&body);
            if asset.sha256.as_deref() != Some(found.as_str()) || !found.starts_with(short) {
                return Err(CHANGED);
            }
            files.insert(
                path.clone(),
                File {
                    kind,
                    cache: "public, max-age=31536000, immutable",
                    etag: format!("\"{found}\""),
                    body: body.into(),
                },
            );
        }
        files.insert(
            PAGE.into(),
            File {
                kind: "text/html; charset=utf-8",
                // Nothing on the way may add a script to it or keep an old one.
                cache: "public, no-cache, no-transform",
                etag: format!("\"{}\"", digest(&page)),
                body: page.into(),
            },
        );
        files.insert(
            MANIFEST.into(),
            File {
                kind: "application/json; charset=utf-8",
                cache: "no-cache",
                etag: format!("\"{pin}\""),
                body: listed.into(),
            },
        );
        Ok(Self(files))
    }

    /// The answer for a path of the editor, and `None` for every other one. The caller has
    /// checked the host.
    pub fn answer(
        &self,
        method: &Method,
        path: &str,
        query: bool,
        headers: &HeaderMap,
    ) -> Option<Response> {
        if path != PAGE && path != MANIFEST && !path.starts_with(ASSETS) {
            return None;
        }
        let head = method == Method::HEAD;
        if !head && method != Method::GET {
            let mut refused = refuse(head, StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
            refused
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            return Some(refused);
        }
        if headers.contains_key(header::AUTHORIZATION)
            || headers.contains_key(header::PROXY_AUTHORIZATION)
        {
            return Some(refuse(head, StatusCode::FORBIDDEN, "Forbidden"));
        }
        if query {
            return Some(refuse(head, StatusCode::BAD_REQUEST, "Bad Request"));
        }
        let Some(file) = self.0.get(path) else {
            return Some(refuse(head, StatusCode::NOT_FOUND, "Not Found"));
        };
        let known = headers
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(|tag| tag.trim().trim_start_matches("W/"))
            .any(|tag| tag == "*" || tag == file.etag);
        let (status, body) = match (known, head) {
            (true, _) => (StatusCode::NOT_MODIFIED, Body::empty()),
            (false, true) => (StatusCode::OK, Body::empty()),
            (false, false) => (StatusCode::OK, Body::from(file.body.clone())),
        };
        let mut response = build(status, file.kind, file.cache, body);
        let fields = response.headers_mut();
        if let Ok(tag) = HeaderValue::from_str(&file.etag) {
            fields.insert(header::ETAG, tag);
        }
        if !known {
            fields.insert(header::CONTENT_LENGTH, file.body.len().into());
        }
        Some(response)
    }
}

fn refuse(head: bool, status: StatusCode, said: &'static str) -> Response {
    let body = if head { Body::empty() } else { said.into() };
    build(status, TEXT, "no-store", body)
}

fn build(status: StatusCode, kind: &'static str, cache: &'static str, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    for (name, value) in [
        (header::CONTENT_TYPE, kind),
        (header::CACHE_CONTROL, cache),
        (header::CONTENT_SECURITY_POLICY, CSP),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::HeaderName::from_static("x-robots-tag"), "noindex"),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub const HOST: &str = "eu.maktab.qa.hamzalabs.dev";
    const SCRIPT: &str = "export {};";

    fn script() -> String {
        format!("/assets/launcher.{}.js", &digest(SCRIPT.as_bytes())[..12])
    }

    const HTML: &str = "<!DOCTYPE html>\n<meta name=\"maktab-manifest-sha256\" content=\"{{manifest-sha256}}\">\n<script type=\"module\" src=\"/assets/launcher.js\"></script>\n</html>\n";

    /// A pack as `stage-release.ts` writes it, with one script.
    pub fn pack(dir: &Path, change: impl FnOnce(&mut serde_json::Value)) {
        let mut manifest = json!({"schema":1,"release":"test","protocolVersion":1,"host":HOST,
            "live":true,"pageSha256":digest(HTML.as_bytes()),"launcher":[script()],"assets":{
                "/":{"contentType":"text/html; charset=utf-8","immutable":false},
                "/manifest.json":{"contentType":"application/json; charset=utf-8","immutable":false},
                script():{"contentType":"text/javascript; charset=utf-8","immutable":true,
                    "sha256":digest(SCRIPT.as_bytes())}}});
        change(&mut manifest);
        let listed = manifest.to_string();
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join(&script()[1..]), SCRIPT).unwrap();
        std::fs::write(dir.join("manifest.json"), &listed).unwrap();
        let pin = digest(listed.as_bytes());
        std::fs::write(dir.join("index.html"), HTML.replace(SLOT, &pin)).unwrap();
    }

    #[test]
    fn the_whole_page_is_the_staged_one() {
        let dir = tempfile::tempdir().unwrap();
        let load = || Pages::load(dir.path(), HOST).err();
        let page = dir.path().join("index.html");
        pack(dir.path(), |_| {});
        assert_eq!(load(), None);
        let whole = std::fs::read_to_string(&page).unwrap();
        let named = whole.find("\">\n<script").unwrap() + 2;
        let pin = digest(&std::fs::read(dir.path().join("manifest.json")).unwrap());
        // All of these still name the right manifest.
        for other in [
            whole[..named].to_owned(),
            whole[..whole.len() - 1].to_owned(),
            whole.replace("launcher.js", "launcher.mjs"),
            format!("{whole}<script src=\"/assets/other.js\"></script>"),
            format!("{whole}{pin}"),
            format!("{whole}{SLOT}"),
        ] {
            std::fs::write(&page, other).unwrap();
            assert!(load().is_some_and(|why| why.contains("not the one in its manifest")));
        }
        std::fs::write(&page, &whole).unwrap();
        assert_eq!(load(), None);
        // A pack that was staged before there was this digest, and one with another.
        let changes: [fn(&mut serde_json::Value); 2] = [
            |m| {
                m.as_object_mut().unwrap().remove("pageSha256");
            },
            |m| m["pageSha256"] = json!(digest(b"other")),
        ];
        for change in changes {
            pack(dir.path(), change);
            assert!(load().is_some_and(|why| why.contains("not the one in its manifest")));
        }
    }

    fn header<'a>(response: &'a Response, name: &str) -> &'a str {
        response
            .headers()
            .get(name)
            .map_or("", |v| v.to_str().unwrap())
    }

    #[test]
    fn the_policy_is_the_one_of_the_preview() {
        let preview = include_str!("../../../../../workers/edge-gateway/public/_headers");
        let policy = format!("Content-Security-Policy: {CSP}");
        assert!(preview.lines().any(|line| line.trim() == policy));
    }

    #[test]
    fn only_a_whole_pack_for_this_host_with_sharing_is_taken() {
        type Change = fn(&mut serde_json::Value);
        let changes: [(Change, &str); 7] = [
            (
                |m| m["host"] = json!("app.maktab.hamzalabs.dev"),
                "another host",
            ),
            (
                |m| m["host"] = json!("us.maktab.qa.hamzalabs.dev"),
                "another host",
            ),
            (|m| m["live"] = json!(false), "without sharing"),
            (
                |m| {
                    m.as_object_mut().unwrap().remove("live");
                },
                "without sharing",
            ),
            (
                |m| m["assets"][script()]["sha256"] = json!("00"),
                "not the one",
            ),
            (
                |m| m["assets"][script()]["contentType"] = json!("text/html"),
                "kind of file",
            ),
            (
                |m| {
                    m["assets"]["/assets/../secret.txt"] =
                        json!({"contentType":"text/plain; charset=utf-8","sha256":"00"});
                },
                "name that is not served",
            ),
        ];
        for (change, why) in changes {
            let dir = tempfile::tempdir().unwrap();
            pack(dir.path(), change);
            let found = Pages::load(dir.path(), HOST).err().unwrap();
            assert!(found.contains(why), "{found}");
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(Pages::load(dir.path(), HOST).is_err(), "an empty folder");
        pack(dir.path(), |_| {});
        assert!(Pages::load(dir.path(), HOST).is_ok());
        // Changed after it was staged: a file, the manifest under the page, or a file is gone.
        std::fs::write(dir.path().join(&script()[1..]), "alert(1)").unwrap();
        assert!(Pages::load(dir.path(), HOST).is_err());
        std::fs::remove_file(dir.path().join(&script()[1..])).unwrap();
        assert!(Pages::load(dir.path(), HOST).is_err());
        pack(dir.path(), |_| {});
        let listed = std::fs::read_to_string(dir.path().join("manifest.json")).unwrap();
        std::fs::write(dir.path().join("manifest.json"), listed + "\n").unwrap();
        assert!(Pages::load(dir.path(), HOST).is_err());
    }

    #[tokio::test]
    async fn pages_and_assets_are_served_as_the_preview_serves_them() {
        let dir = tempfile::tempdir().unwrap();
        pack(dir.path(), |_| {});
        let pages = Pages::load(dir.path(), HOST).unwrap();
        // What is on the disk later does not matter.
        std::fs::remove_dir_all(dir.path()).unwrap();
        let none = HeaderMap::new();
        for (path, kind, cache) in [
            (
                "/",
                "text/html; charset=utf-8",
                "public, no-cache, no-transform",
            ),
            (
                "/manifest.json",
                "application/json; charset=utf-8",
                "no-cache",
            ),
            (
                script().as_str(),
                "text/javascript; charset=utf-8",
                "public, max-age=31536000, immutable",
            ),
        ] {
            let got = pages.answer(&Method::GET, path, false, &none).unwrap();
            assert_eq!(got.status(), 200, "{path}");
            assert_eq!(header(&got, "content-type"), kind);
            assert_eq!(header(&got, "cache-control"), cache);
            guarded(&got);
            let length = header(&got, "content-length").to_owned();
            let tag = header(&got, "etag").to_owned();
            let body = axum::body::to_bytes(got.into_body(), 10_000).await.unwrap();
            assert_eq!(length, body.len().to_string());

            let got = pages.answer(&Method::HEAD, path, false, &none).unwrap();
            assert_eq!((got.status().as_u16(), header(&got, "etag")), (200, &*tag));
            assert_eq!(header(&got, "content-length"), length);
            let body = axum::body::to_bytes(got.into_body(), 10_000).await.unwrap();
            assert!(body.is_empty());

            let mut known = HeaderMap::new();
            known.insert("if-none-match", format!("\"x\", W/{tag}").parse().unwrap());
            let got = pages.answer(&Method::GET, path, false, &known).unwrap();
            assert_eq!(got.status(), 304);
            guarded(&got);
        }
    }

    fn guarded(response: &Response) {
        assert_eq!(header(response, "content-security-policy"), CSP);
        assert_eq!(header(response, "referrer-policy"), "no-referrer");
        assert_eq!(header(response, "x-content-type-options"), "nosniff");
        assert_eq!(header(response, "x-robots-tag"), "noindex");
        assert_eq!(header(response, "set-cookie"), "");
    }

    #[tokio::test]
    async fn everything_else_is_refused_without_repeating_it() {
        let dir = tempfile::tempdir().unwrap();
        pack(dir.path(), |_| {});
        let pages = Pages::load(dir.path(), HOST).unwrap();
        let none = HeaderMap::new();
        let mut bearer = HeaderMap::new();
        bearer.insert("authorization", "Bearer canary".parse().unwrap());
        for (method, path, query, headers, status) in [
            (Method::POST, "/", false, &none, 405),
            (Method::DELETE, "/manifest.json", false, &none, 405),
            (Method::GET, "/", false, &bearer, 403),
            (Method::GET, "/", true, &none, 400),
            (Method::GET, "/assets/canary.js", false, &none, 404),
            (Method::GET, "/assets/../manifest.json", false, &none, 404),
            (Method::GET, "/assets/%2e%2e/canary", false, &none, 404),
        ] {
            let got = pages.answer(&method, path, query, headers).unwrap();
            assert_eq!(got.status(), status, "{method} {path}");
            assert_eq!(header(&got, "cache-control"), "no-store");
            assert_eq!(header(&got, "content-type"), TEXT);
            guarded(&got);
            let body = axum::body::to_bytes(got.into_body(), 10_000).await.unwrap();
            assert!(!String::from_utf8_lossy(&body).contains("canary"));
        }
        // These belong to the routes of the region, or to nobody.
        for path in [
            "/v1/live",
            "/s/canary",
            "/auth/session",
            "/sign/x",
            "/index.html",
            "/livez",
            "/assets",
            "/other",
        ] {
            let got = pages.answer(&Method::GET, path, false, &none);
            assert!(got.is_none(), "{path}");
        }
    }
}
