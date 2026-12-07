//! The core HTTP routes of the `t3-server` binary: the desktop readiness proof and the
//! environment descriptor (lane F1-09B).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use t3_shared::crypto::desktop_readiness_proof::{
    DESKTOP_READINESS_CHALLENGE_PARAM, DESKTOP_READINESS_PROOF_PATH, desktop_readiness_proof,
};

use crate::bootstrap::challenge_too_long;
use crate::handlers::ServerContext;

/// The environment descriptor route.
pub const ENVIRONMENT_DESCRIPTOR_PATH: &str = "/.well-known/t3/environment";
/// The largest request body every route accepts.
pub const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;

/// What the HTTP routes share.
#[derive(Clone)]
struct AppState {
    ctx: Arc<ServerContext>,
}

/// The app: the readiness proof, the environment descriptor, the RPC transport routes, then the
/// body limit and the browser API CORS layer over the whole router.
pub fn app(ctx: Arc<ServerContext>, rpc: t3_rpc::ws::RpcState) -> axum::Router {
    let state = AppState { ctx };
    let router = axum::Router::new()
        .route(DESKTOP_READINESS_PROOF_PATH, get(readiness_proof))
        .route(ENVIRONMENT_DESCRIPTOR_PATH, get(environment_descriptor))
        .with_state(state)
        .merge(t3_rpc::ws::rpc_routes(rpc));
    let router = router.layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES));
    t3_rpc::cors::with_browser_api_cors(router)
}

/// `layerDesktopReadinessProofRoute`: the proof only for a launch that was handed a secret.
async fn readiness_proof(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let Some(secret) = state
        .ctx
        .desktop_readiness_secret
        .as_deref()
        .filter(|secret| !secret.is_empty())
    else {
        return not_found();
    };
    let Some(challenge) = params
        .get(DESKTOP_READINESS_CHALLENGE_PARAM)
        .filter(|c| !c.is_empty())
    else {
        return not_found();
    };
    if challenge_too_long(challenge) {
        return not_found();
    }
    match desktop_readiness_proof(secret, challenge) {
        Ok(proof) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "text/plain")],
            proof,
        )
            .into_response(),
        Err(_) => not_found(),
    }
}

/// The `ExecutionEnvironmentDescriptor` a client probes before it pairs.
async fn environment_descriptor(State(state): State<AppState>) -> Response {
    match serde_json::to_value(state.ctx.descriptor()) {
        Ok(value) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            value.to_string(),
        )
            .into_response(),
        Err(_) => not_found(),
    }
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, HeaderMap::new()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use t3_contracts::EnvironmentId;
    use t3_contracts::base::WireString as _;
    use t3_shared::crypto::desktop_readiness_proof::DESKTOP_READINESS_CHALLENGE_MAX_LENGTH;
    use t3_shared::crypto::desktop_readiness_proof::is_valid_desktop_readiness_proof;

    fn test_context(secret: Option<&str>) -> Arc<ServerContext> {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = Arc::new(
            t3_sqlite::pool::SqlitePool::open(dir.path().join("statev2.sqlite"), 1)
                .expect("open state database"),
        );
        let inputs = crate::handlers::ConfigInputs {
            environment_id: EnvironmentId::decode("env-1").expect("environment id"),
            host: "127.0.0.1".to_owned(),
            desktop: false,
            cwd: "/tmp/t3".to_owned(),
            keybindings_config_path: dir.path().join("keybindings.json"),
            logs_dir: dir.path().join("logs"),
            database_migration: Some(7),
        };
        Arc::new(ServerContext {
            pool,
            config: crate::handlers::build_server_config(&inputs).expect("server config"),
            paths: crate::bootstrap::derive_server_paths(dir.path()),
            desktop_readiness_secret: secret.map(str::to_owned),
            shell_bus: Arc::new(crate::shell_bus::ShellBus::new()),
        })
    }

    fn rpc_state() -> t3_rpc::ws::RpcState {
        t3_rpc::ws::RpcState {
            auth: Arc::new(
                t3_rpc::auth::AuthStore::new(t3_rpc::auth::AuthConfig::default())
                    .expect("auth store"),
            ),
            router: Arc::new(t3_rpc::server::RpcRouter::new()),
        }
    }

    async fn get(secret: Option<&str>, path: &str) -> (StatusCode, String) {
        let router = app(test_context(secret), rpc_state());
        let response = tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .uri(path)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (status, String::from_utf8_lossy(&body).to_string())
    }

    fn proof_uri(challenge: &str) -> String {
        format!("{DESKTOP_READINESS_PROOF_PATH}?{DESKTOP_READINESS_CHALLENGE_PARAM}={challenge}")
    }

    #[tokio::test]
    async fn the_readiness_proof_answers_only_with_a_secret_and_a_valid_challenge() {
        let challenge = "abc";
        let (status, body) = get(Some("secret"), &proof_uri(challenge)).await;
        assert_eq!(status, StatusCode::OK, "case proof status");
        assert!(
            is_valid_desktop_readiness_proof("secret", challenge, &body),
            "case the proof is valid, got {body}"
        );

        let (status, body) = get(Some("secret"), DESKTOP_READINESS_PROOF_PATH).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case missing challenge");
        assert!(body.is_empty(), "case the 404 body is empty");

        let long = "a".repeat(DESKTOP_READINESS_CHALLENGE_MAX_LENGTH + 1);
        let (status, _) = get(Some("secret"), &proof_uri(&long)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case a 129-unit challenge");

        let (status, _) = get(Some("secret"), &proof_uri("")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case an empty challenge");

        let (status, _) = get(None, &proof_uri(challenge)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case no readiness secret");
    }

    #[tokio::test]
    async fn the_environment_descriptor_decodes_and_unknown_paths_are_not_found() {
        let (status, body) = get(Some("secret"), ENVIRONMENT_DESCRIPTOR_PATH).await;
        assert_eq!(status, StatusCode::OK, "case descriptor status");
        let decoded: t3_contracts::environment::ExecutionEnvironmentDescriptor =
            serde_json::from_str(&body).expect("descriptor decodes");
        assert_eq!(
            decoded.environment_id.as_str(),
            "env-1",
            "case descriptor environment id"
        );
        let (status, _) = get(Some("secret"), "/nope").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "case unknown path");
    }

    async fn send(method: axum::http::Method, path: &str, body: Body) -> axum::response::Response {
        let router = app(test_context(Some("secret")), rpc_state());
        tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .method(method)
                .uri(path)
                .body(body)
                .expect("request"),
        )
        .await
        .expect("response")
    }

    async fn send_with_length(path: &str, length: u64, body: Vec<u8>) -> axum::response::Response {
        let router = app(test_context(Some("secret")), rpc_state());
        tower::ServiceExt::oneshot(
            router,
            axum::http::Request::builder()
                .method(axum::http::Method::POST)
                .uri(path)
                .header(axum::http::header::CONTENT_LENGTH, length)
                .header(
                    axum::http::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(Body::from(body))
                .expect("request"),
        )
        .await
        .expect("response")
    }

    #[tokio::test]
    async fn cors_covers_every_route_and_the_body_limit_answers_413() {
        let preflight = send(axum::http::Method::OPTIONS, "/oauth/token", Body::empty()).await;
        assert_eq!(
            preflight.status(),
            StatusCode::NO_CONTENT,
            "case the oauth preflight"
        );
        assert_eq!(
            preflight
                .headers()
                .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("*"),
            "case the oauth preflight origin"
        );

        let descriptor = send(
            axum::http::Method::GET,
            ENVIRONMENT_DESCRIPTOR_PATH,
            Body::empty(),
        )
        .await;
        assert_eq!(
            descriptor.status(),
            StatusCode::OK,
            "case the descriptor status"
        );
        assert_eq!(
            descriptor
                .headers()
                .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("*"),
            "case the descriptor origin"
        );

        let fallback = send(axum::http::Method::GET, "/nope", Body::empty()).await;
        assert_eq!(
            fallback
                .headers()
                .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("*"),
            "case the unknown path origin"
        );

        let oversized = send_with_length(
            "/oauth/token",
            MAX_REQUEST_BODY_BYTES as u64 * 2,
            vec![b'x'; MAX_REQUEST_BODY_BYTES * 2],
        )
        .await;
        assert_eq!(
            oversized.status(),
            StatusCode::PAYLOAD_TOO_LARGE,
            "case a 2 MiB body"
        );
    }
}
