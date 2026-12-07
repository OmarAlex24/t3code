//! Serves the built `apps/web/dist` directory `--web-dist` names: canonical path containment,
//! MIME types, SPA fallback to `index.html` and cache headers.
//!
//! SCAFFOLD: `fallback` is the router fallback `http::app` installs; the lane fills it in.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::handlers::ServerContext;

/// The router fallback: a static file, the SPA `index.html`, or `404`.
pub async fn fallback(State(ctx): State<Arc<ServerContext>>, request: Request) -> Response {
    let _ = (ctx, request);
    StatusCode::NOT_FOUND.into_response()
}
