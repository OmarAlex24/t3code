//! Browser API CORS: the packaged TS server's `layerBrowserApiCors` wildcard policy
//! (`apps/server/src/http.ts`, `apps/server/src/httpCors.ts`), applied to every route but MCP.

use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// `browserApiCorsAllowedMethods`, joined the way Effect's `HttpMiddleware.cors` joins them.
pub const ALLOWED_METHODS: &str = "GET, POST, OPTIONS";
/// `browserApiCorsAllowedHeaders`, joined the way Effect's `HttpMiddleware.cors` joins them.
pub const ALLOWED_HEADERS: &str =
    "authorization,b3,traceparent,content-type,dpop,x-t3-orchestration-protocol";
/// The preflight cache lifetime the TS server advertises, in seconds.
pub const MAX_AGE_SECONDS: &str = "600";
/// `MCP_HTTP_PATH`: MCP refuses browser origins itself, so CORS must not answer for it.
pub const MCP_HTTP_PATH: &str = "/mcp";

fn is_mcp_path(path: &str) -> bool {
    path == MCP_HTTP_PATH
        || path
            .strip_prefix(MCP_HTTP_PATH)
            .is_some_and(|rest| rest.starts_with("/up/"))
}

/// The middleware: `OPTIONS` gets a 204 preflight, every other response gets
/// `Access-Control-Allow-Origin: *`. Credentials are never allowed, like a packaged TS server.
pub async fn browser_api_cors(request: Request, next: Next) -> Response {
    if is_mcp_path(request.uri().path()) {
        return next.run(request).await;
    }
    if request.method() == Method::OPTIONS {
        return (
            StatusCode::NO_CONTENT,
            [
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
                (header::ACCESS_CONTROL_ALLOW_METHODS, ALLOWED_METHODS),
                (header::ACCESS_CONTROL_MAX_AGE, MAX_AGE_SECONDS),
                (header::ACCESS_CONTROL_ALLOW_HEADERS, ALLOWED_HEADERS),
            ],
        )
            .into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

/// Wraps `router` (including its fallback) with [`browser_api_cors`].
pub fn with_browser_api_cors(router: axum::Router) -> axum::Router {
    router.layer(axum::middleware::from_fn(browser_api_cors))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::routing::post;

    use super::*;

    async fn send(method: Method, path: &str) -> Response {
        let router = with_browser_api_cors(
            axum::Router::new()
                .route("/oauth/token", post(|| async { "ok" }))
                .route("/mcp", post(|| async { "mcp" })),
        );
        tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .method(method)
                .uri(path)
                .header(header::ORIGIN, "https://app.t3.codes")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response")
    }

    fn header_text<'a>(response: &'a Response, name: &header::HeaderName) -> Option<&'a str> {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
    }

    #[tokio::test]
    async fn preflight_and_simple_responses_follow_the_ts_wildcard_policy() {
        let preflight = send(Method::OPTIONS, "/oauth/token").await;
        assert_eq!(preflight.status(), StatusCode::NO_CONTENT, "case preflight");
        for (name, expected) in [
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            (header::ACCESS_CONTROL_ALLOW_METHODS, ALLOWED_METHODS),
            (header::ACCESS_CONTROL_MAX_AGE, MAX_AGE_SECONDS),
            (header::ACCESS_CONTROL_ALLOW_HEADERS, ALLOWED_HEADERS),
        ] {
            assert_eq!(
                header_text(&preflight, &name),
                Some(expected),
                "case preflight {name}"
            );
        }
        assert!(
            preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
                .is_none(),
            "case no credentials"
        );

        let simple = send(Method::POST, "/oauth/token").await;
        assert_eq!(simple.status(), StatusCode::OK, "case simple status");
        assert_eq!(
            header_text(&simple, &header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some("*"),
            "case simple origin"
        );

        let fallback = send(Method::GET, "/nope").await;
        assert_eq!(fallback.status(), StatusCode::NOT_FOUND, "case fallback");
        assert_eq!(
            header_text(&fallback, &header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some("*"),
            "case fallback origin"
        );

        let mcp = send(Method::POST, "/mcp").await;
        assert!(
            mcp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "case mcp is left alone"
        );
    }
}
