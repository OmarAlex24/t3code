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

/// What the HTTP routes share.
#[derive(Clone)]
struct AppState {
    ctx: Arc<ServerContext>,
}

/// The app: the readiness proof, the environment descriptor, then the RPC transport routes.
pub fn app(ctx: Arc<ServerContext>, rpc: t3_rpc::ws::RpcState) -> axum::Router {
    let state = AppState { ctx };
    axum::Router::new()
        .route(DESKTOP_READINESS_PROOF_PATH, get(readiness_proof))
        .route(ENVIRONMENT_DESCRIPTOR_PATH, get(environment_descriptor))
        .with_state(state)
        .merge(t3_rpc::ws::rpc_routes(rpc))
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
    use axum::body::Body;
    use http_body_util::BodyExt;
    use t3_contracts::EnvironmentId;
    use t3_contracts::base::WireString as _;
    use t3_shared::crypto::desktop_readiness_proof::is_valid_desktop_readiness_proof;

    use super::*;
    use t3_shared::crypto::desktop_readiness_proof::DESKTOP_READINESS_CHALLENGE_MAX_LENGTH;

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
        })
    }

    fn rpc_state() -> t3_rpc::ws::RpcState {
        t3_rpc::ws::RpcState {
            auth: Arc::new(t3_rpc::auth::AuthStore::new(
                t3_rpc::auth::AuthConfig::default(),
            )),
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
}
