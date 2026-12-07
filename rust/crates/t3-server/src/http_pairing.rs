//! Browser pairing and session cookie routes (`apps/server/src/auth/http.ts`):
//! `POST /api/auth/browser-session`, `POST /api/auth/pairing-token` and
//! `POST /api/auth/pairing-links/revoke`.

use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::Deserialize;
use serde_json::{Value, json};
use t3_contracts::DateTimeUtc;
use t3_contracts::TrimmedNonEmptyString;
use t3_contracts::auth::{
    AUTH_STANDARD_CLIENT_SCOPES, AuthBrowserSessionRequest, AuthBrowserSessionResult,
    AuthEnvironmentScope, AuthGrantScope, AuthMcpClientAccess, ServerAuthSessionMethod,
    auth_scope_response, mcp_client_scopes,
};
use t3_rpc::auth::{
    MCP_APPROVAL_SUBJECT_PREFIX, ONE_TIME_TOKEN_SUBJECT, PAIRING_CREDENTIAL_TTL_MS,
};
use t3_rpc::http_types::EnvironmentAuthInvalidReason;
use t3_rpc::ws::RpcState;

use crate::http::{
    MAX_REQUEST_BODY_BYTES, auth_invalid, authenticated, bad_request, credential_headers,
    internal_error, json_response, now_ms, require_json, scope_required,
};

/// The `POST /api/auth/browser-session` route.
pub const AUTH_BROWSER_SESSION_PATH: &str = "/api/auth/browser-session";
/// The `POST /api/auth/pairing-token` route.
pub const AUTH_PAIRING_TOKEN_PATH: &str = "/api/auth/pairing-token";
/// The `POST /api/auth/pairing-links/revoke` route.
pub const AUTH_REVOKE_PAIRING_LINK_PATH: &str = "/api/auth/pairing-links/revoke";

/// What the pairing routes share.
#[derive(Clone)]
struct PairingState {
    /// The auth store that mints and spends the credentials.
    rpc: RpcState,
}

/// The `POST /api/auth/pairing-token` payload: TS `AuthCreatePairingCredentialInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PairingTokenPayload {
    /// The scopes the minted credential may carry; `None` takes the standard scopes.
    #[serde(default)]
    scopes: Option<Vec<AuthGrantScope>>,
    /// The label the listing shows.
    #[serde(default)]
    label: Option<TrimmedNonEmptyString>,
    /// An agent access level; its `mcpClientScopes` replace `scopes`.
    #[serde(default)]
    access: Option<AuthMcpClientAccess>,
    /// Only `peer-link`, and only together with `access`.
    #[serde(default)]
    purpose: Option<PairingPurpose>,
}

/// The one `purpose` the pairing route accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
enum PairingPurpose {
    /// A code that links a peer environment at an access level.
    #[serde(rename = "peer-link")]
    PeerLink,
}

/// The `POST /api/auth/pairing-links/revoke` payload: `AuthRevokePairingLinkInput`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokePairingLinkPayload {
    /// The pairing link id to revoke.
    id: TrimmedNonEmptyString,
}

/// The pairing and browser-session routes.
pub fn routes(rpc: RpcState) -> axum::Router {
    axum::Router::new()
        .route(AUTH_BROWSER_SESSION_PATH, post(browser_session))
        .route(AUTH_PAIRING_TOKEN_PATH, post(pairing_token))
        .route(AUTH_REVOKE_PAIRING_LINK_PATH, post(revoke_pairing_link))
        .with_state(PairingState { rpc })
}

/// `POST /api/auth/browser-session`: spends a pairing credential for a session cookie token.
async fn browser_session(State(state): State<PairingState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if let Err(response) = require_json(&parts.headers) {
        return response;
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_REQUEST_BODY_BYTES).await else {
        return internal_error();
    };
    let Ok(payload) = serde_json::from_slice::<AuthBrowserSessionRequest>(&bytes) else {
        return bad_request("the browser session payload");
    };
    // TS `replaceSessionId`: pairing again from a browser that holds a session replaces it.
    let previous = match authenticated(&state.rpc.auth, parts.headers.clone()).await {
        Ok((session, ServerAuthSessionMethod::BrowserSessionCookie)) => {
            Some(session.session_id.clone())
        }
        _ => None,
    };
    let issued = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        let issued = auth.create_browser_session(payload.credential.as_ref(), now_ms())?;
        if let Some(previous) = previous {
            auth.revoke_session_at(&previous, now_ms())?;
        }
        Ok::<_, t3_rpc::auth::AuthError>(issued)
    })
    .await;
    let issued = match issued {
        Some(Ok(issued)) => issued,
        Some(Err(_)) => return auth_invalid(EnvironmentAuthInvalidReason::InvalidCredential),
        None => return internal_error(),
    };
    let Some(expires_at) = DateTimeUtc::from_epoch_millis(issued.session.expires_at_ms).ok() else {
        return internal_error();
    };
    let scope_response = auth_scope_response(&issued.session.scopes);
    let body = AuthBrowserSessionResult {
        authenticated: true,
        scopes: scope_response.scopes,
        permissions: Some(scope_response.permissions),
        session_method: t3_contracts::auth::ServerAuthSessionMethod::BrowserSessionCookie,
        expires_at,
    };
    let Ok(body) = serde_json::to_value(body) else {
        return internal_error();
    };
    let cookie_name = state.rpc.auth.browser_policy().cookie_name.as_str();
    // TS `requestUrl`: only the exact `X-Forwarded-Proto: https` marks a TLS-terminating proxy.
    let secure = parts
        .uri
        .scheme_str()
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https"))
        || parts
            .headers
            .get("x-forwarded-proto")
            .is_some_and(|value| value.as_bytes() == b"https");
    let Some(cookie) = session_cookie_header(
        cookie_name,
        &issued.access_token,
        issued.session.expires_at_ms,
        secure,
    ) else {
        return internal_error();
    };
    let Ok(cookie_value) = header::HeaderValue::from_str(&cookie) else {
        return internal_error();
    };
    let mut response = (StatusCode::OK, axum::Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, cookie_value);
    credential_headers(&mut response);
    response
}

/// `POST /api/auth/pairing-token`: mints a one-time pairing credential for the caller.
async fn pairing_token(State(state): State<PairingState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let (session, _method) = match authenticated(&state.rpc.auth, parts.headers.clone()).await {
        Ok(authenticated) => authenticated,
        Err(response) => return response,
    };
    if !session.scopes.contains(&AuthEnvironmentScope::AccessWrite) {
        return scope_required(AuthEnvironmentScope::AccessWrite);
    }
    if let Err(response) = require_json(&parts.headers) {
        return response;
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_REQUEST_BODY_BYTES).await else {
        return internal_error();
    };
    let Ok(payload) = serde_json::from_slice::<PairingTokenPayload>(&bytes) else {
        return bad_request("the pairing token payload");
    };
    if payload.purpose.is_some() && payload.access.is_none() {
        return bad_request("the pairing token payload");
    }
    // TS `issuePairingCredential`: an access level's scopes win over `scopes`.
    let delegated: Vec<AuthEnvironmentScope> = match (payload.access, payload.scopes) {
        (Some(access), _) => mcp_client_scopes(access),
        (None, None) => AUTH_STANDARD_CLIENT_SCOPES.to_vec(),
        // A grant scope is an environment scope minus `review:write`, so the same text decodes.
        (None, Some(scopes)) => scopes
            .iter()
            .filter_map(|scope| {
                serde_json::from_value::<AuthEnvironmentScope>(serde_json::to_value(*scope).ok()?)
                    .ok()
            })
            .collect(),
    };
    if delegated.is_empty()
        || delegated
            .iter()
            .enumerate()
            .any(|(index, scope)| delegated[..index].contains(scope))
    {
        return bad_request("invalid_scope");
    }
    if let Some(missing) = delegated
        .iter()
        .find(|scope| !session.scopes.contains(scope))
    {
        return scope_required(*missing);
    }
    let subject = match (payload.purpose, payload.access) {
        (Some(PairingPurpose::PeerLink), Some(access)) => {
            let Ok(Value::String(level)) = serde_json::to_value(access) else {
                return internal_error();
            };
            // TS `PEER_LINK_PAIRING_SUBJECT_PREFIX`.
            format!("{MCP_APPROVAL_SUBJECT_PREFIX}peer-link:{level}")
        }
        _ => ONE_TIME_TOKEN_SUBJECT.to_owned(),
    };
    let label = payload.label.map(|label| label.as_ref().to_owned());
    let issued = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        auth.issue_pairing_credential(
            &delegated,
            PAIRING_CREDENTIAL_TTL_MS,
            label,
            &subject,
            now_ms(),
        )
    })
    .await;
    let Some(issued) = issued else {
        return internal_error();
    };
    match issued {
        Ok(link) => {
            let mut body = serde_json::Map::new();
            body.insert("id".to_owned(), json!(link.id));
            body.insert("credential".to_owned(), json!(link.credential));
            if let Some(label) = &link.label {
                body.insert("label".to_owned(), json!(label));
            }
            let Ok(expires_at) = DateTimeUtc::from_epoch_millis(link.expires_at_ms) else {
                return internal_error();
            };
            body.insert("expiresAt".to_owned(), json!(expires_at.to_iso_string()));
            if let Some(access) = payload.access {
                body.insert("access".to_owned(), json!(access));
            }
            if payload.purpose == Some(PairingPurpose::PeerLink) {
                body.insert("purpose".to_owned(), json!("peer-link"));
            }
            json_response(Value::Object(body))
        }
        Err(_) => internal_error(),
    }
}

/// `POST /api/auth/pairing-links/revoke`: revokes one pairing link by id.
async fn revoke_pairing_link(State(state): State<PairingState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let (session, _method) = match authenticated(&state.rpc.auth, parts.headers.clone()).await {
        Ok(authenticated) => authenticated,
        Err(response) => return response,
    };
    if !session.scopes.contains(&AuthEnvironmentScope::AccessWrite) {
        return scope_required(AuthEnvironmentScope::AccessWrite);
    }
    if let Err(response) = require_json(&parts.headers) {
        return response;
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_REQUEST_BODY_BYTES).await else {
        return internal_error();
    };
    let Ok(payload) = serde_json::from_slice::<RevokePairingLinkPayload>(&bytes) else {
        return bad_request("the pairing revoke payload");
    };
    let revoked = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        auth.revoke_pairing_link(payload.id.as_ref(), now_ms())
    })
    .await;
    let Some(Ok(revoked)) = revoked else {
        return internal_error();
    };
    json_response(json!({ "revoked": revoked }))
}

/// The `Set-Cookie` value for a browser session cookie, with the TS cookie flags.
fn session_cookie_header(
    name: &str,
    token: &str,
    expires_at_ms: i64,
    secure: bool,
) -> Option<String> {
    let expires = http_date(expires_at_ms)?;
    let mut cookie = format!("{name}={token}; Path=/; HttpOnly; SameSite=Lax; Expires={expires}");
    if secure {
        cookie.push_str("; Secure");
    }
    Some(cookie)
}

/// The epoch milliseconds as an RFC 9110 IMF-fixdate, the only cookie expiry format.
fn http_date(epoch_millis: i64) -> Option<String> {
    const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = epoch_millis.div_euclid(86_400_000);
    let millis_of_day = epoch_millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days)?;
    // The Unix epoch was a Thursday, so Monday-started names shift by three.
    let weekday = WEEKDAYS[usize::try_from((days + 3).rem_euclid(7)).unwrap_or(0)];
    let month = MONTHS.get(usize::try_from(month).unwrap_or(1).checked_sub(1)?)?;
    Some(format!(
        "{weekday}, {day:02} {month} {year:04} {:02}:{:02}:{:02} GMT",
        millis_of_day / 3_600_000,
        (millis_of_day / 60_000) % 60,
        (millis_of_day / 1_000) % 60
    ))
}

/// The civil date the day number since the Unix epoch names, Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> Option<(i64, u32, u32)> {
    let z = days.checked_add(719_468)?;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_position = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * month_position + 2) / 5 + 1).ok()?;
    let month = u32::try_from(if month_position < 10 {
        month_position + 3
    } else {
        month_position - 9
    })
    .ok()?;
    let year = if month <= 2 { year + 1 } else { year };
    Some((year, month, day))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::ServerContext;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::Arc as StdArc;
    use t3_rpc::auth::{AuthConfig, AuthStore, PAIRING_CODE_ALPHABET, SESSION_TTL_MS};

    fn context() -> StdArc<ServerContext> {
        crate::test_support::test_context(&tempfile::tempdir().expect("tempdir").keep())
    }

    fn store() -> StdArc<AuthStore> {
        StdArc::new(AuthStore::new(AuthConfig::default()).expect("auth store"))
    }

    fn app(auth: StdArc<AuthStore>) -> axum::Router {
        crate::http::app(
            context(),
            RpcState {
                auth,
                router: StdArc::new(t3_rpc::server::RpcRouter::new()),
            },
        )
    }

    async fn post_json(
        router: axum::Router,
        path: &str,
        token: Option<&str>,
        cookie: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value, axum::http::HeaderMap) {
        let mut builder = Request::builder()
            .method(axum::http::Method::POST)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie.to_owned());
        }
        let response = tower::ServiceExt::oneshot(
            router,
            builder.body(Body::from(body.to_string())).expect("request"),
        )
        .await
        .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let value: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("a JSON body")
        };
        (status, value, headers)
    }

    #[tokio::test]
    async fn browser_session_exchanges_a_pairing_credential_for_a_cookie() {
        let auth = store();
        let link = auth
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                Some("phone".to_owned()),
                ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .expect("the credential");
        let (status, body, headers) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_BROWSER_SESSION_PATH,
            None,
            None,
            json!({ "credential": link.credential }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the exchange status");
        assert_eq!(
            body["authenticated"],
            json!(true),
            "case the authenticated flag"
        );
        assert_eq!(
            body["sessionMethod"],
            json!("browser-session-cookie"),
            "case the session method"
        );
        assert!(
            body["scopes"]
                .as_array()
                .is_some_and(|scopes| !scopes.is_empty()),
            "case the granted scopes, got {body}"
        );
        assert!(
            body["expiresAt"].as_str().is_some(),
            "case the expiry, got {body}"
        );
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store"),
            "case the cache-control header"
        );
        assert_eq!(
            headers
                .get(header::PRAGMA)
                .and_then(|value| value.to_str().ok()),
            Some("no-cache"),
            "case the pragma header"
        );
        let cookie = headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .expect("the set-cookie header")
            .to_owned();
        for flag in [
            "t3_session=",
            "Path=/",
            "HttpOnly",
            "SameSite=Lax",
            "Expires=",
        ] {
            assert!(
                cookie.contains(flag),
                "case the cookie flag {flag}, got {cookie}"
            );
        }
        assert!(
            !cookie.contains("Secure"),
            "case a plain request keeps the cookie, got {cookie}"
        );
    }

    #[tokio::test]
    async fn browser_session_refuses_replays_and_unknown_credentials() {
        let auth = store();
        let link = auth
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                Some("phone".to_owned()),
                ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .expect("the credential");

        // The first exchange consumes the credential.
        let (status, _, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_BROWSER_SESSION_PATH,
            None,
            None,
            json!({ "credential": link.credential }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the exchange status");

        // The credential is single-use: the replay fails closed.
        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_BROWSER_SESSION_PATH,
            None,
            None,
            json!({ "credential": link.credential }),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "case the replay status");
        assert_eq!(
            body["reason"],
            json!("invalid_credential"),
            "case the replay reason, got {body}"
        );

        let (status, body, _) = post_json(
            app(auth),
            AUTH_BROWSER_SESSION_PATH,
            None,
            None,
            json!({ "credential": "23456789ABCD" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "case an unknown credential"
        );
        assert_eq!(
            body["reason"],
            json!("invalid_credential"),
            "case the unknown credential reason, got {body}"
        );
    }

    #[tokio::test]
    async fn browser_session_marks_the_cookie_secure_behind_a_tls_proxy() {
        let auth = store();
        let link = auth
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                None,
                ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .expect("the credential");
        // A malformed payload is a bad request, and it does not spend the credential.
        let (status, _, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_BROWSER_SESSION_PATH,
            None,
            None,
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "case a missing credential");
        let response = tower::ServiceExt::oneshot(
            app(StdArc::clone(&auth)),
            Request::builder()
                .method(axum::http::Method::POST)
                .uri(AUTH_BROWSER_SESSION_PATH)
                .header("x-forwarded-proto", "https")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "credential": link.credential }).to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("response");
        assert_eq!(response.status(), StatusCode::OK, "case the proxied status");
        let cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .expect("the set-cookie header");
        assert!(
            cookie.contains("Secure"),
            "case the secure flag, got {cookie}"
        );

        // TS `requestUrl` compares the header exactly: a list or other casing is not TLS.
        for proto in ["https, http", "HTTPS"] {
            let link = auth
                .issue_pairing_credential(
                    AUTH_STANDARD_CLIENT_SCOPES,
                    PAIRING_CREDENTIAL_TTL_MS,
                    None,
                    ONE_TIME_TOKEN_SUBJECT,
                    now_ms(),
                )
                .expect("the credential");
            let response = tower::ServiceExt::oneshot(
                app(StdArc::clone(&auth)),
                Request::builder()
                    .method(axum::http::Method::POST)
                    .uri(AUTH_BROWSER_SESSION_PATH)
                    .header("x-forwarded-proto", proto)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({ "credential": link.credential }).to_string(),
                    ))
                    .expect("request"),
            )
            .await
            .expect("response");
            let cookie = response
                .headers()
                .get(header::SET_COOKIE)
                .and_then(|value| value.to_str().ok())
                .expect("the set-cookie header");
            assert!(!cookie.contains("Secure"), "case {proto}, got {cookie}");
        }
    }

    #[tokio::test]
    async fn mcp_client_credentials_never_become_browser_sessions() {
        let auth = store();
        let link = auth
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                None,
                t3_rpc::auth::MCP_CLIENT_SUBJECT,
                now_ms(),
            )
            .expect("the credential");
        let (status, body, _) = post_json(
            app(auth),
            AUTH_BROWSER_SESSION_PATH,
            None,
            None,
            json!({ "credential": link.credential }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "case the mcp-client exchange"
        );
        assert_eq!(
            body["reason"],
            json!("invalid_credential"),
            "case the refusal reason, got {body}"
        );
    }

    #[tokio::test]
    async fn pairing_token_requires_a_credential_and_the_access_write_scope() {
        let auth = store();
        // No credential at all.
        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_PAIRING_TOKEN_PATH,
            None,
            None,
            json!({}),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "case a missing credential"
        );
        assert_eq!(
            body["reason"],
            json!("missing_credential"),
            "case the reason, got {body}"
        );

        // A session without `access:write` is refused with the scope it lacks.
        let limited = auth
            .issue_session(
                "limited",
                &[AuthEnvironmentScope::OrchestrationRead],
                SESSION_TTL_MS,
                None,
                now_ms(),
            )
            .expect("the limited session");
        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_PAIRING_TOKEN_PATH,
            Some(&limited.access_token),
            None,
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "case a scope-less session");
        assert_eq!(
            body["_tag"],
            json!("EnvironmentScopeRequiredError"),
            "case the scope tag, got {body}"
        );
        assert_eq!(
            body["requiredScope"],
            json!("access:write"),
            "case the required scope, got {body}"
        );

        // A delegated scope the session lacks is refused the same way; the wire maps
        // `relay:configure` to its legacy parent, like `auth_scope_required_response`.
        let full = auth
            .issue_session(
                "full",
                AUTH_STANDARD_CLIENT_SCOPES,
                SESSION_TTL_MS,
                None,
                now_ms(),
            )
            .expect("the full session");
        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_PAIRING_TOKEN_PATH,
            Some(&full.access_token),
            None,
            json!({ "scopes": ["relay:configure"] }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "case a scope the session lacks"
        );
        assert_eq!(
            body["requiredScope"],
            json!("relay:write"),
            "case the legacy scope, got {body}"
        );
        assert_eq!(
            body["requiredPermission"],
            json!("relay:configure"),
            "case the required permission, got {body}"
        );
    }

    #[tokio::test]
    async fn pairing_token_refuses_invalid_scope_lists_and_dpop() {
        let auth = store();
        let full = auth
            .issue_session(
                "full",
                AUTH_STANDARD_CLIENT_SCOPES,
                SESSION_TTL_MS,
                None,
                now_ms(),
            )
            .expect("the full session");

        // Empty and duplicated scope lists are invalid requests.
        for scopes in [
            json!([]),
            json!(["orchestration:read", "orchestration:read"]),
        ] {
            let (status, body, _) = post_json(
                app(StdArc::clone(&auth)),
                AUTH_PAIRING_TOKEN_PATH,
                Some(&full.access_token),
                None,
                json!({ "scopes": scopes }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "case {scopes}");
            assert_eq!(
                body["message"],
                json!("invalid_scope"),
                "case {scopes}, got {body}"
            );
        }

        // A DPoP scheme fails closed even with a valid bearer token behind it.
        let response = tower::ServiceExt::oneshot(
            app(StdArc::clone(&auth)),
            Request::builder()
                .method(axum::http::Method::POST)
                .uri(AUTH_PAIRING_TOKEN_PATH)
                .header(header::AUTHORIZATION, format!("dpop {}", full.access_token))
                .body(Body::from("{}"))
                .expect("request"),
        )
        .await
        .expect("response");
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "case a DPoP scheme"
        );
    }

    fn admin(auth: &AuthStore) -> String {
        auth.issue_session(
            "cli",
            AUTH_STANDARD_CLIENT_SCOPES,
            SESSION_TTL_MS,
            None,
            now_ms(),
        )
        .expect("the session")
        .access_token
    }

    fn stored_scopes(auth: &AuthStore, id: &Value) -> Vec<AuthEnvironmentScope> {
        auth.list_active_pairing_links(now_ms())
            .expect("the links")
            .into_iter()
            .find(|link| Some(link.id.as_str()) == id.as_str())
            .expect("the stored link")
            .scopes
    }

    #[tokio::test]
    async fn pairing_token_access_levels_never_widen_and_unknown_fields_fail() {
        let auth = store();
        let token = admin(&auth);
        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_PAIRING_TOKEN_PATH,
            Some(&token),
            None,
            json!({ "access": "read-only" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case read-only, got {body}");
        assert_eq!(body["access"], json!("read-only"), "case the echoed access");
        assert_eq!(
            stored_scopes(&auth, &body["id"]),
            vec![AuthEnvironmentScope::OrchestrationRead],
            "case read-only scopes"
        );

        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_PAIRING_TOKEN_PATH,
            Some(&token),
            None,
            json!({ "access": "auto", "purpose": "peer-link" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case peer-link, got {body}");
        assert_eq!(
            body["purpose"],
            json!("peer-link"),
            "case the echoed purpose"
        );
        let peer = auth
            .list_active_pairing_links(now_ms())
            .expect("the links")
            .into_iter()
            .find(|link| Some(link.id.as_str()) == body["id"].as_str())
            .expect("the peer link");
        assert_eq!(
            peer.subject, "mcp-approval:peer-link:auto",
            "case the subject"
        );

        for (case, payload) in [
            ("an unknown field", json!({ "scope": "terminal:operate" })),
            ("purpose without access", json!({ "purpose": "peer-link" })),
            (
                "an unknown purpose",
                json!({ "access": "auto", "purpose": "other" }),
            ),
        ] {
            let (status, _, _) = post_json(
                app(StdArc::clone(&auth)),
                AUTH_PAIRING_TOKEN_PATH,
                Some(&token),
                None,
                payload,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "case {case}");
        }

        let plain = Request::builder()
            .method(axum::http::Method::POST)
            .uri(AUTH_PAIRING_TOKEN_PATH)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "text/plain")
            .body(Body::from("{}"))
            .expect("request");
        let response = tower::ServiceExt::oneshot(app(StdArc::clone(&auth)), plain)
            .await
            .expect("response");
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "case text/plain"
        );
    }

    #[tokio::test]
    async fn cross_origin_cookies_cannot_mint_and_re_pairing_replaces_the_cookie() {
        let auth = store();
        let pair = |auth: &AuthStore| {
            auth.issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                None,
                ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .expect("the credential")
            .credential
        };
        let cookie_of = |headers: &axum::http::HeaderMap| {
            headers
                .get(header::SET_COOKIE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(';').next())
                .expect("the cookie")
                .to_owned()
        };
        let (status, _, headers) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_BROWSER_SESSION_PATH,
            None,
            None,
            json!({ "credential": pair(&auth) }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the first pairing");
        let first = cookie_of(&headers);

        let cross = Request::builder()
            .method(axum::http::Method::POST)
            .uri(AUTH_PAIRING_TOKEN_PATH)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, first.clone())
            .header(header::ORIGIN, "https://evil.example")
            .header("sec-fetch-site", "cross-site")
            .header(header::HOST, "127.0.0.1:3773")
            .body(Body::from("{}"))
            .expect("request");
        let response = tower::ServiceExt::oneshot(app(StdArc::clone(&auth)), cross)
            .await
            .expect("response");
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "case cross-origin"
        );

        let (status, _, headers) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_BROWSER_SESSION_PATH,
            None,
            Some(&first),
            json!({ "credential": pair(&auth) }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case re-pairing");
        let second = cookie_of(&headers);
        let token_of = |cookie: &str| cookie.split_once('=').expect("pair").1.to_owned();
        assert!(
            auth.authenticate_cookie(&token_of(&first), now_ms())
                .is_err(),
            "case the replaced cookie"
        );
        assert!(
            auth.authenticate_cookie(&token_of(&second), now_ms())
                .is_ok(),
            "case the new cookie"
        );
    }

    #[tokio::test]
    async fn pairing_token_mints_credentials_and_accepts_the_session_cookie() {
        let auth = store();
        let full = auth
            .issue_session(
                "cli",
                AUTH_STANDARD_CLIENT_SCOPES,
                SESSION_TTL_MS,
                None,
                now_ms(),
            )
            .expect("the session");

        // The default scopes and the label land on the stored link.
        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_PAIRING_TOKEN_PATH,
            Some(&full.access_token),
            None,
            json!({ "label": " my laptop " }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the mint status");
        let credential = body["credential"]
            .as_str()
            .expect("the credential")
            .to_owned();
        assert_eq!(credential.len(), 12, "case the credential length");
        assert!(
            credential
                .chars()
                .all(|char| PAIRING_CODE_ALPHABET.contains(char)),
            "case the credential alphabet, got {credential}"
        );
        assert_eq!(
            body["id"].as_str().expect("the id").len(),
            36,
            "case the uuid id"
        );
        assert_eq!(
            body["label"],
            json!("my laptop"),
            "case the trimmed label, got {body}"
        );
        assert!(
            body["expiresAt"].as_str().is_some(),
            "case the expiry, got {body}"
        );
        let link = auth
            .list_active_pairing_links(now_ms())
            .expect("the links")
            .into_iter()
            .find(|link| link.id == body["id"].as_str().expect("the id"))
            .expect("the stored link");
        assert_eq!(
            link.scopes,
            AUTH_STANDARD_CLIENT_SCOPES.to_vec(),
            "case the delegated scopes"
        );

        // The cookie the browser-session route sets authenticates the same route.
        let link = auth
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                None,
                ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .expect("the credential");
        let (status, _, headers) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_BROWSER_SESSION_PATH,
            None,
            None,
            json!({ "credential": link.credential }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the browser session status");
        let cookie = headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .expect("the set-cookie header")
            .split(';')
            .next()
            .expect("the cookie pair")
            .to_owned();
        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_PAIRING_TOKEN_PATH,
            None,
            Some(&cookie),
            json!({ "scopes": ["orchestration:read"] }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the cookie-authenticated mint");
        assert!(
            body["credential"].as_str().is_some(),
            "case the minted credential, got {body}"
        );
    }

    #[tokio::test]
    async fn pairing_links_revoke_answers_the_revoked_flag() {
        let auth = store();
        let full = auth
            .issue_session(
                "cli",
                AUTH_STANDARD_CLIENT_SCOPES,
                SESSION_TTL_MS,
                None,
                now_ms(),
            )
            .expect("the session");
        let link = auth
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                None,
                ONE_TIME_TOKEN_SUBJECT,
                now_ms(),
            )
            .expect("the credential");

        let (status, _, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_REVOKE_PAIRING_LINK_PATH,
            None,
            None,
            json!({ "id": link.id }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "case a missing credential"
        );

        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_REVOKE_PAIRING_LINK_PATH,
            Some(&full.access_token),
            None,
            json!({ "id": link.id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the revoke status");
        assert_eq!(body["revoked"], json!(true), "case the first revoke");

        let (status, body, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_REVOKE_PAIRING_LINK_PATH,
            Some(&full.access_token),
            None,
            json!({ "id": link.id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "case the second revoke status");
        assert_eq!(body["revoked"], json!(false), "case the second revoke");

        let (status, _, _) = post_json(
            app(StdArc::clone(&auth)),
            AUTH_REVOKE_PAIRING_LINK_PATH,
            Some(&full.access_token),
            None,
            json!({ "id": "  " }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "case a blank id");
    }

    #[test]
    fn http_dates_match_the_rfc_9110_format() {
        assert_eq!(
            http_date(0),
            Some("Thu, 01 Jan 1970 00:00:00 GMT".to_owned()),
            "case the epoch"
        );
        assert_eq!(
            http_date(1_700_000_000_000),
            Some("Tue, 14 Nov 2023 22:13:20 GMT".to_owned()),
            "case a known date"
        );
        // A leap day: 2024-02-29T00:00:00Z is day 19782.
        assert_eq!(
            http_date(19_782 * 86_400_000),
            Some("Thu, 29 Feb 2024 00:00:00 GMT".to_owned()),
            "case the leap day"
        );
    }
}
