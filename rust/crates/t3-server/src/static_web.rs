//! Serves the built `apps/web/dist` directory `--web-dist` names: canonical path containment,
//! MIME types, SPA fallback to `index.html` and cache headers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::handlers::ServerContext;

/// The SPA entry the fallback serves for extension-less paths.
const SPA_ENTRY: &str = "index.html";
/// The cache lifetime hashed asset bundles keep: one year in seconds.
const IMMUTABLE_MAX_AGE: &str = "31536000";
/// The path prefixes that never fall back to the SPA.
const RESERVED_PREFIXES: [&str; 5] = ["/api", "/ws", "/mcp", "/oauth", "/.well-known"];

/// The router fallback: a static file, the SPA `index.html`, or `404`. Every filesystem call
/// runs on the blocking pool.
pub async fn fallback(State(ctx): State<Arc<ServerContext>>, request: Request) -> Response {
    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return not_found();
    }
    let Some(dist) = ctx.web_dist.clone() else {
        return not_found();
    };
    let Some(decoded) = percent_decode(request.uri().path()) else {
        return not_found();
    };
    let Some(segments) = path_segments(&decoded) else {
        return not_found();
    };
    tokio::task::spawn_blocking(move || resolve(&dist, &segments, &method))
        .await
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "").into_response())
}

/// Resolves the normalized `segments` under the canonical `dist` root.
fn resolve(dist: &Path, segments: &[String], method: &Method) -> Response {
    let Ok(root) = std::fs::canonicalize(dist) else {
        return not_found();
    };
    if segments.is_empty() {
        return serve_index(&root, method);
    }
    let relative: PathBuf = segments.iter().collect();
    match std::fs::canonicalize(root.join(&relative)) {
        Ok(target) if target.starts_with(&root) && target != root => {
            if target.is_dir() {
                return not_found();
            }
            let immutable = is_immutable_asset(&root, &target);
            serve_file(&target, immutable, method)
        }
        // A symlink out of the root is never served and never becomes the SPA page.
        Ok(_) => not_found(),
        Err(_) => {
            let normalized = format!("/{}", segments.join("/"));
            if is_reserved(&normalized) || last_segment_has_extension(&normalized) {
                return not_found();
            }
            serve_index(&root, method)
        }
    }
}

/// Serves `index.html` only when it resolves inside the root.
fn serve_index(root: &Path, method: &Method) -> Response {
    match std::fs::canonicalize(root.join(SPA_ENTRY)) {
        Ok(index) if index.starts_with(root) && index.is_file() => {
            serve_file(&index, false, method)
        }
        _ => not_found(),
    }
}

/// TS `http.ts`: immutable only for a non-HTML `assets/<name>-<8 hash chars>.<ext>` file the Vite
/// build manifest names; a hash-like name alone is not enough.
fn is_immutable_asset(root: &Path, target: &Path) -> bool {
    let Ok(relative) = target.strip_prefix(root) else {
        return false;
    };
    let relative = relative
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    !content_type(target).starts_with("text/html")
        && has_hashed_asset_name(&relative)
        && build_manifest_files(root).contains(&relative)
}

/// `/^assets\/.+-[\w-]{8}\.[^/]+$/`.
fn has_hashed_asset_name(relative: &str) -> bool {
    let Some(tail) = relative.strip_prefix("assets/") else {
        return false;
    };
    let bytes = tail.as_bytes();
    bytes.iter().enumerate().any(|(dash, &byte)| {
        let hash = dash + 1..dash + 9;
        byte == b'-'
            && dash > 0
            && bytes.get(hash.clone()).is_some_and(|hash| {
                hash.iter()
                    .all(|&char| char.is_ascii_alphanumeric() || char == b'_' || char == b'-')
            })
            && bytes.get(dash + 9) == Some(&b'.')
            && bytes
                .get(dash + 10..)
                .is_some_and(|ext| !ext.is_empty() && !ext.contains(&b'/'))
    })
}

/// The files `.vite/manifest.json` lists (`file`, `css`, `assets`), cached per root like TS's
/// startup load; an unreadable manifest lists nothing.
fn build_manifest_files(root: &Path) -> Arc<HashSet<String>> {
    static CACHE: Mutex<Option<(PathBuf, Arc<HashSet<String>>)>> = Mutex::new(None);
    if let Some((cached_root, files)) = CACHE.lock().ok().and_then(|cache| cache.clone())
        && cached_root == root
    {
        return files;
    }
    let files: HashSet<String> = std::fs::read(root.join(".vite/manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|manifest| manifest.as_object().cloned())
        .map(|entries| {
            entries
                .values()
                .flat_map(|entry| {
                    let file = entry.get("file").and_then(serde_json::Value::as_str);
                    let lists = ["css", "assets"].into_iter().flat_map(|key| {
                        entry
                            .get(key)
                            .and_then(serde_json::Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(serde_json::Value::as_str)
                    });
                    file.into_iter()
                        .chain(lists)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .collect()
        })
        .unwrap_or_default();
    let files = Arc::new(files);
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((root.to_path_buf(), Arc::clone(&files)));
    }
    files
}

/// True when `normalized` names a reserved API prefix rather than a browser route.
fn is_reserved(normalized: &str) -> bool {
    RESERVED_PREFIXES.iter().any(|prefix| {
        normalized == *prefix
            || normalized
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// True when the last path segment carries a file extension, like `.js` or `.html`.
fn last_segment_has_extension(decoded: &str) -> bool {
    let last = decoded.rsplit('/').next().unwrap_or(decoded);
    last.rsplit_once('.')
        .is_some_and(|(_, extension)| !extension.is_empty())
}

/// Percent-decodes the request path; `None` for an invalid escape or invalid UTF-8.
fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let high = (bytes[index + 1] as char).to_digit(16)?;
                let low = (bytes[index + 2] as char).to_digit(16)?;
                // Both digits are at most 15, so the byte always fits.
                decoded.push(u8::try_from(high * 16 + low).ok()?);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

/// The decoded path's segments with `//` and `/./` collapsed; `None` for traversal, NUL bytes or
/// backslashes.
fn path_segments(decoded: &str) -> Option<Vec<String>> {
    if decoded.is_empty() || !decoded.starts_with('/') {
        return None;
    }
    if decoded.contains('\0') || decoded.contains('\\') {
        return None;
    }
    let mut segments = Vec::new();
    for segment in decoded.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        segments.push(segment.to_owned());
    }
    Some(segments)
}

/// Serves `path` with its MIME type and cache headers; `HEAD` keeps the headers.
fn serve_file(path: &Path, immutable: bool, method: &Method) -> Response {
    let Ok(bytes) = std::fs::read(path) else {
        return not_found();
    };
    let content_type = content_type(path);
    let cache_control = if immutable {
        format!("public, max-age={IMMUTABLE_MAX_AGE}, immutable")
    } else {
        "no-cache".to_owned()
    };
    let mut headers = header::HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(cache_control) = HeaderValue::from_str(&cache_control) {
        headers.insert(header::CACHE_CONTROL, cache_control);
    }
    if content_type.starts_with("text/html") {
        // The app can approve agents and start threads in one click, so no other site may frame it.
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        if let Ok(policy) = HeaderValue::from_str("frame-ancestors 'none'") {
            headers.insert(header::CONTENT_SECURITY_POLICY, policy);
        }
    }
    if method == Method::HEAD {
        return (StatusCode::OK, headers).into_response();
    }
    (StatusCode::OK, headers, bytes).into_response()
}

/// The MIME type `path` answers with, following the TS `Mime.getType` defaults.
fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript",
        Some("css") => "text/css",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("json" | "map") => "application/json",
        Some("wasm") => "application/wasm",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("txt") => "text/plain",
        Some("webmanifest") => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, header::HeaderMap::new()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::HeaderMap;
    use http_body_util::BodyExt;
    use std::sync::Arc as StdArc;

    /// A temp dist with an index, an asset, a text file and a symlink escaping the root.
    fn dist() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("dist");
        std::fs::create_dir_all(root.join("assets")).expect("assets dir");
        std::fs::write(root.join("index.html"), "<!doctype html>spa").expect("index");
        std::fs::write(root.join("assets/app-abc12345.js"), "console.log(1)").expect("asset");
        std::fs::write(root.join("assets/custom-abcdefgh.js"), "custom").expect("unlisted");
        std::fs::write(root.join("assets/logo.png"), "png").expect("logo");
        std::fs::write(root.join("assets/sub.html"), "<p>sub</p>").expect("sub html");
        std::fs::create_dir_all(root.join(".vite")).expect("vite dir");
        std::fs::write(
            root.join(".vite/manifest.json"),
            r#"{"index.html":{"file":"assets/app-abc12345.js","assets":["assets/sub.html"]}}"#,
        )
        .expect("manifest");
        std::fs::write(root.join("plain.txt"), "plain").expect("text");
        std::fs::write(dir.path().join("outside.txt"), "secret").expect("outside");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.join("escape.txt"))
                .expect("symlink");
            std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.join("escape_noext"))
                .expect("extensionless symlink");
        }
        (dir, root)
    }

    fn context_with(root: PathBuf) -> Arc<ServerContext> {
        let mut ctx =
            crate::test_support::test_context(&tempfile::tempdir().expect("tempdir").keep());
        Arc::get_mut(&mut ctx).expect("sole owner").web_dist = Some(root);
        ctx
    }

    async fn get(ctx: Arc<ServerContext>, path: &str) -> (StatusCode, String, HeaderMap) {
        let response = fallback(
            State(ctx),
            Request::builder()
                .method(Method::GET)
                .uri(path)
                .body(Body::empty())
                .expect("request"),
        )
        .await;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (status, String::from_utf8_lossy(&bytes).to_string(), headers)
    }

    #[tokio::test]
    async fn files_serve_with_their_mime_types_and_cache_headers() {
        let (_dir, root) = dist();
        let ctx = context_with(root);

        let (status, body, headers) = get(StdArc::clone(&ctx), "/").await;
        assert_eq!(status, StatusCode::OK, "case the root status");
        assert_eq!(body, "<!doctype html>spa", "case the root body");
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/html; charset=utf-8"),
            "case the root content type"
        );
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-cache"),
            "case the root cache header"
        );

        let (status, body, headers) = get(StdArc::clone(&ctx), "/assets/app-abc12345.js").await;
        assert_eq!(status, StatusCode::OK, "case the asset status");
        assert_eq!(body, "console.log(1)", "case the asset body");
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/javascript"),
            "case the asset content type"
        );
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("public, max-age=31536000, immutable"),
            "case the asset cache header"
        );

        let (status, body, _) = get(ctx, "/plain.txt").await;
        assert_eq!(status, StatusCode::OK, "case the text status");
        assert_eq!(body, "plain", "case the text body");
    }

    #[tokio::test]
    async fn traversal_escapes_symlinks_and_reserved_prefixes_are_not_found() {
        let (_dir, root) = dist();
        let ctx = context_with(root);

        for path in [
            "/..%2f..%2fetc/passwd",
            "/%2e%2e/outside.txt",
            "/../outside.txt",
            "/..",
            "/%00",
            "/assets/..%2f..%2foutside.txt",
        ] {
            let (status, body, _) = get(StdArc::clone(&ctx), path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "case {path}");
            assert!(body.is_empty(), "case {path} carries no body");
        }

        // A symlink that canonicalizes outside the root is refused.
        #[cfg(unix)]
        {
            let (status, body, _) = get(StdArc::clone(&ctx), "/escape.txt").await;
            assert_eq!(status, StatusCode::NOT_FOUND, "case the symlink escape");
            assert_ne!(body, "secret", "case the symlink leaks nothing");
        }

        for path in ["/api/nope", "/ws/nope", "/mcp/nope", "/oauth/nope"] {
            let (status, _, _) = get(StdArc::clone(&ctx), path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "case {path}");
        }

        // A missing file with an extension is a 404, not the SPA.
        let (status, _, _) = get(StdArc::clone(&ctx), "/missing.js").await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "case a missing extension file"
        );
    }

    #[tokio::test]
    async fn extension_less_browser_routes_serve_the_spa_entry() {
        let (_dir, root) = dist();
        let ctx = context_with(root);

        for path in ["/settings", "/thread/abc123", "/deep/route/"] {
            let (status, body, headers) = get(StdArc::clone(&ctx), path).await;
            assert_eq!(status, StatusCode::OK, "case {path}");
            assert_eq!(body, "<!doctype html>spa", "case {path} body");
            assert_eq!(
                headers
                    .get(header::CACHE_CONTROL)
                    .and_then(|value| value.to_str().ok()),
                Some("no-cache"),
                "case {path} cache header"
            );
        }

        // Without a dist directory every path is a 404.
        let mut ctx =
            crate::test_support::test_context(&tempfile::tempdir().expect("tempdir").keep());
        Arc::get_mut(&mut ctx).expect("sole owner").web_dist = None;
        let (status, _, _) = get(ctx, "/anything").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case no dist configured");
    }

    #[tokio::test]
    async fn non_get_methods_never_serve_files() {
        let (_dir, root) = dist();
        let ctx = context_with(root);
        for method in [Method::POST, Method::PUT, Method::DELETE] {
            let response = fallback(
                State(StdArc::clone(&ctx)),
                Request::builder()
                    .method(method.clone())
                    .uri("/plain.txt")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "case {method}");
        }
        let response = fallback(
            State(ctx),
            Request::builder()
                .method(Method::HEAD)
                .uri("/plain.txt")
                .body(Body::empty())
                .expect("request"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "case HEAD");
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert!(bytes.is_empty(), "case HEAD carries no body");
    }

    #[test]
    fn percent_decoding_rejects_invalid_escapes() {
        assert_eq!(
            percent_decode("/a%20b"),
            Some("/a b".to_owned()),
            "case a valid escape"
        );
        assert_eq!(percent_decode("/%zz"), None, "case an invalid hex escape");
        assert_eq!(
            percent_decode("/%2"),
            Some("/%2".to_owned()),
            "case a truncated escape stays literal"
        );
        assert_eq!(
            path_segments("/../etc/passwd"),
            None,
            "case a traversal segment"
        );
        assert_eq!(path_segments("/assets\\app.js"), None, "case a backslash");
        assert_eq!(
            path_segments("relative"),
            None,
            "case a missing leading slash"
        );
        assert_eq!(
            path_segments("/a/./b//c"),
            Some(vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]),
            "case dot and empty segments collapse"
        );
    }

    #[test]
    fn only_vite_shaped_hashed_names_can_be_immutable() {
        for (relative, expected) in [
            ("assets/app-abc12345.js", true),
            ("assets/nested/chunk-AbC_-123.css", true),
            ("assets/app-abc123.js", false),
            ("assets/logo.png", false),
            ("assets/-abc12345.js", false),
            ("assets/app-abc12345.", false),
            ("other/app-abc12345.js", false),
        ] {
            assert_eq!(has_hashed_asset_name(relative), expected, "case {relative}");
        }
    }

    #[tokio::test]
    async fn dot_and_double_slash_paths_cannot_reach_the_spa_for_reserved_prefixes() {
        let (_dir, root) = dist();
        let ctx = context_with(root);
        for path in [
            "//api/nonexistent",
            "/./api/nonexistent",
            "/.//mcp/x",
            "//oauth",
        ] {
            let (status, body, _) = get(StdArc::clone(&ctx), path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "case {path}");
            assert!(body.is_empty(), "case {path} is not SPA HTML");
        }
    }

    #[tokio::test]
    async fn immutable_needs_the_build_manifest_and_a_non_html_type() {
        let (_dir, root) = dist();
        let ctx = context_with(root);
        for (path, expected) in [
            (
                "/assets/app-abc12345.js",
                "public, max-age=31536000, immutable",
            ),
            ("/assets/custom-abcdefgh.js", "no-cache"),
            ("/assets/logo.png", "no-cache"),
            ("/assets/sub.html", "no-cache"),
        ] {
            let (status, _, headers) = get(StdArc::clone(&ctx), path).await;
            assert_eq!(status, StatusCode::OK, "case {path} status");
            assert_eq!(
                headers
                    .get(header::CACHE_CONTROL)
                    .and_then(|value| value.to_str().ok()),
                Some(expected),
                "case {path}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinks_out_of_the_root_never_serve_or_become_the_spa() {
        let (dir, root) = dist();
        let ctx = context_with(root.clone());
        let (status, body, _) = get(StdArc::clone(&ctx), "/escape_noext").await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "case the extensionless escape"
        );
        assert!(!body.contains("secret"), "case the escape leaks nothing");

        std::fs::remove_file(root.join("index.html")).expect("drop the index");
        std::fs::write(dir.path().join("outside.html"), "outside secret").expect("outside index");
        std::os::unix::fs::symlink(dir.path().join("outside.html"), root.join("index.html"))
            .expect("index symlink");
        for path in ["/", "/settings/providers"] {
            let (status, body, _) = get(StdArc::clone(&ctx), path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "case {path}");
            assert!(
                !body.contains("outside secret"),
                "case {path} leaks nothing"
            );
        }
    }
}
