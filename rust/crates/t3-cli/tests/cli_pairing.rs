//! The CLI pairing flow end to end: pair → cookie → WebSocket → static serving.

use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Request;
use hyper::client::conn::http1;
use hyper::header::{COOKIE, HOST, HeaderName, SET_COOKIE};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpStream;

/// The binary under test.
const BIN: &str = env!("CARGO_BIN_EXE_t3-cli");

/// How long to wait for the server to accept connections.
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// A served fixture: the running server, its T3 home and its web dist.
struct Fixture {
    child: Child,
    addr: SocketAddr,
    _home: tempfile::TempDir,
    _dist: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One free loopback port, bound and released again.
fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("case the free port");
    listener.local_addr().expect("case the free port").port()
}

/// Runs the CLI and returns `(success, stdout, stderr)`.
fn run(args: &[&str]) -> (bool, String, String) {
    let output = Command::new(BIN)
        .args(args)
        .output()
        .expect("case the command");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Issues a pairing credential through the CLI and returns the token.
fn pair_token(home: &Path, base_url: &str) -> String {
    let (success, stdout, stderr) = run(&[
        "pair",
        "--t3-home",
        &home.display().to_string(),
        "--base-url",
        base_url,
    ]);
    assert!(success, "case the pair command: {stderr}");
    let line = stdout
        .lines()
        .find(|line| line.starts_with("Token: "))
        .unwrap_or_else(|| panic!("case the pair output, got {stdout}"));
    line["Token: ".len()..].trim().to_owned()
}

/// Starts the server against `home`, serving `dist` on `port`.
fn start_server(home: &Path, dist: &Path, port: u16) -> Child {
    Command::new(BIN)
        .args([
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--t3-home",
            &home.display().to_string(),
            "--web-dist",
            &dist.display().to_string(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("case the server spawn")
}

/// Waits until the environment descriptor answers, failing early if the server died.
async fn wait_ready(child: &mut Child, addr: SocketAddr) {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().expect("case the server poll") {
            panic!("case the server exited early: {status}");
        }
        if let Ok((status, _, _)) =
            http_request(addr, "GET", "/.well-known/t3/environment", &[], None).await
            && status == hyper::StatusCode::OK
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "case the server readiness at {addr}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// One plain HTTP/1.1 request over a fresh connection.
async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(HeaderName, String)],
    body: Option<String>,
) -> Result<(hyper::StatusCode, hyper::HeaderMap, String), Box<dyn std::error::Error + Send + Sync>>
{
    let stream = TcpStream::connect(addr).await?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = http1::handshake(io).await?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("http://{addr}{path}"))
        .header(HOST, addr.to_string());
    for (name, value) in headers {
        builder = builder.header(name.clone(), value.clone());
    }
    let payload: Full<Bytes> = match body {
        Some(text) => Full::from(Bytes::from(text)),
        None => Full::from(Bytes::new()),
    };
    let request = builder.body(payload).expect("case the request");
    let response = sender.send_request(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let collected = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        headers,
        String::from_utf8_lossy(&collected).into_owned(),
    ))
}

/// A home holding a small built web app.
fn fixture_dirs() -> (tempfile::TempDir, tempfile::TempDir) {
    let home = tempfile::tempdir().expect("case the home");
    let dist = tempfile::tempdir().expect("case the dist");
    std::fs::write(
        dist.path().join("index.html"),
        b"<!doctype html><title>T3 Code</title>",
    )
    .expect("case the index");
    std::fs::create_dir_all(dist.path().join("assets")).expect("case the assets dir");
    std::fs::write(
        dist.path().join("assets/app-abc12345.js"),
        b"console.log(1)",
    )
    .expect("case the app");
    // Like TS, only files the Vite build manifest lists are immutable.
    std::fs::create_dir_all(dist.path().join(".vite")).expect("case the vite dir");
    std::fs::write(
        dist.path().join(".vite/manifest.json"),
        br#"{"index.html":{"file":"assets/app-abc12345.js"}}"#,
    )
    .expect("case the manifest");
    (home, dist)
}

/// Starts a served fixture: the T3 home, the web dist, a pairing credential and the server.
async fn served_fixture() -> (Fixture, String) {
    let (home_dir, dist) = fixture_dirs();
    let home = home_dir.path().join("t3-home");
    std::fs::create_dir_all(&home).expect("case the t3 home");
    let port = free_port();
    let base_url = format!("http://127.0.0.1:{port}");

    // The credential exists before the server: both sides share the T3 home's store.
    let credential = pair_token(&home, &base_url);
    assert_eq!(
        credential.chars().count(),
        12,
        "case the pairing credential, got {credential}"
    );

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut child = start_server(&home, dist.path(), port);
    if let Some(status) = child.try_wait().expect("case the server poll") {
        panic!("case the server exited early: {status}");
    }
    let mut fixture = Fixture {
        child,
        addr,
        _home: home_dir,
        _dist: dist,
    };
    wait_ready(&mut fixture.child, fixture.addr).await;
    (fixture, credential)
}

/// The cookie's name, asserted to follow TS `resolveSessionCookieName` for a loopback web
/// server: `t3_session_<port>_<12 hex>`.
fn session_cookie_name(cookie: &str, port: u16) -> String {
    let (name, _) = cookie.split_once('=').expect("case the cookie pair");
    let prefix = format!("t3_session_{port}_");
    assert!(
        name.starts_with(&prefix) && name.len() == prefix.len() + 12,
        "case the cookie name, got {cookie}"
    );
    name.to_owned()
}

#[tokio::test]
async fn the_pair_flow_serves_cookies_and_websockets() {
    let (fixture, credential) = served_fixture().await;
    let port = fixture.addr.port();

    // 1. The pairing credential exchanges for a session cookie.
    let exchange = || async {
        http_request(
            fixture.addr,
            "POST",
            "/api/auth/browser-session",
            &[(hyper::header::CONTENT_TYPE, "application/json".to_owned())],
            Some(format!("{{\"credential\": \"{credential}\"}}")),
        )
        .await
        .expect("case the browser session")
    };
    let (status, headers, body) = exchange().await;
    assert_eq!(
        status,
        hyper::StatusCode::OK,
        "case the exchange, got {body}"
    );
    let cookie = headers
        .get(SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_else(|| panic!("case the Set-Cookie header, got {body}"))
        .to_owned();
    let cookie_name = session_cookie_name(&cookie, port);
    assert!(
        cookie.contains("HttpOnly"),
        "case the cookie flags, got {cookie}"
    );
    assert!(
        cookie.contains("SameSite=Lax"),
        "case the cookie flags, got {cookie}"
    );
    let token = cookie[cookie_name.len() + 1..]
        .split(';')
        .next()
        .expect("case the cookie value")
        .to_owned();

    // The credential is single use: the replay is refused.
    let (status, _, body) = exchange().await;
    assert_eq!(
        status,
        hyper::StatusCode::UNAUTHORIZED,
        "case the replayed credential, got {body}"
    );

    // 2. The cookie alone authenticates the session route.
    let (status, _, body) = http_request(
        fixture.addr,
        "GET",
        "/api/auth/session",
        &[(COOKIE, format!("{cookie_name}={token}"))],
        None,
    )
    .await
    .expect("case the session route");
    assert_eq!(status, hyper::StatusCode::OK, "case the session route");
    let parsed: Value = serde_json::from_str(&body).expect("case the session route");
    assert_eq!(
        parsed["authenticated"],
        json!(true),
        "case the session route, got {body}"
    );
    assert!(
        parsed["sessionId"].is_string(),
        "case the session route, got {body}"
    );

    // 3. The WebSocket upgrades with the cookie, and refuses without it.
    let request = Request::builder()
        .uri(format!("ws://127.0.0.1:{port}/ws?orchestrationProtocol=2"))
        .header(HOST, format!("127.0.0.1:{port}"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", handshake_key())
        .header(COOKIE, format!("{cookie_name}={token}"))
        .body(())
        .expect("case the ws request");
    let stream = TcpStream::connect(fixture.addr)
        .await
        .expect("case the ws connect");
    let (socket, response) = tokio_tungstenite::client_async(request, stream)
        .await
        .expect("case the ws upgrade");
    assert_eq!(
        response.status(),
        hyper::StatusCode::SWITCHING_PROTOCOLS,
        "case the ws upgrade, got {}",
        response.status()
    );
    drop(socket);
    let refused = tokio_tungstenite::connect_async(format!(
        "ws://127.0.0.1:{port}/ws?orchestrationProtocol=2"
    ))
    .await;
    assert!(
        refused.is_err(),
        "case the cookie-less websocket, got {:?}",
        refused.map(|(_, response)| response.status())
    );
}

#[tokio::test]
async fn the_static_router_serves_the_built_app_and_keeps_the_api_private() {
    let (fixture, _) = served_fixture().await;

    // The static router serves the built app and keeps the API space private.
    let (status, headers, body) = http_request(fixture.addr, "GET", "/", &[], None)
        .await
        .expect("case the root");
    assert_eq!(status, hyper::StatusCode::OK, "case the root");
    assert!(body.contains("T3 Code"), "case the root, got {body}");
    assert_eq!(
        headers
            .get("x-frame-options")
            .and_then(|value| value.to_str().ok()),
        Some("DENY"),
        "case the root framing"
    );

    let (status, headers, _) =
        http_request(fixture.addr, "GET", "/assets/app-abc12345.js", &[], None)
            .await
            .expect("case the asset");
    assert_eq!(status, hyper::StatusCode::OK, "case the asset");
    assert!(
        headers
            .get(hyper::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("immutable")),
        "case the asset cache headers"
    );

    let (status, _, body) = http_request(fixture.addr, "GET", "/browser/route", &[], None)
        .await
        .expect("case the spa route");
    assert_eq!(status, hyper::StatusCode::OK, "case the spa route");
    assert!(body.contains("T3 Code"), "case the spa route, got {body}");

    let (status, _, _) = http_request(fixture.addr, "GET", "/api/unknown", &[], None)
        .await
        .expect("case the api 404");
    assert_eq!(
        status,
        hyper::StatusCode::NOT_FOUND,
        "case the api 404, got {status}"
    );

    let (status, _, _) = http_request(fixture.addr, "POST", "/", &[], Some(String::new()))
        .await
        .expect("case the post");
    assert_ne!(status, hyper::StatusCode::OK, "case the post, got {status}");
}

/// The base64 of 16 distinct pseudo-random bytes, the WebSocket handshake key.
fn handshake_key() -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_nanos()).unwrap_or(0)
        });
    let mut state = seed ^ 0x5DEE_CE66_D15D_8E51;
    let mut bytes = [0_u8; 16];
    for byte in &mut bytes {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *byte = u8::try_from((state >> 33) & 0xFF).unwrap_or(0);
    }
    let mut out = String::with_capacity(24);
    for chunk in bytes.chunks(3) {
        let padded = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let group =
            (u32::from(padded[0]) << 16) | (u32::from(padded[1]) << 8) | u32::from(padded[2]);
        out.push(ALPHABET[((group >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((group >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((group >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(group & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[tokio::test]
async fn the_session_issue_command_prints_a_token() {
    let home_dir = tempfile::tempdir().expect("case the home");
    let home = home_dir.path().join("t3-home");
    std::fs::create_dir_all(&home).expect("case the t3 home");

    // `auth session issue --token-only` prints the bare token.
    let (success, stdout, stderr) = run(&[
        "auth",
        "session",
        "issue",
        "--t3-home",
        &home.display().to_string(),
        "--scope",
        "orchestration:read",
        "--token-only",
    ]);
    assert!(success, "case the session issue: {stderr}");
    assert!(
        !stdout.trim().is_empty(),
        "case the session issue, got {stdout}"
    );
}

#[tokio::test]
async fn the_auth_subcommands_issue_list_and_revoke_credentials() {
    let home_dir = tempfile::tempdir().expect("case the home");
    let home = home_dir.path().join("t3-home");
    std::fs::create_dir_all(&home).expect("case the t3 home");

    // `auth pairing create --json` prints the credential record.
    let (success, stdout, stderr) = run(&[
        "auth",
        "pairing",
        "create",
        "--t3-home",
        &home.display().to_string(),
        "--label",
        "laptop",
        "--ttl",
        "5m",
        "--base-url",
        "http://127.0.0.1:3773",
        "--json",
    ]);
    assert!(success, "case the pairing create: {stderr}");
    let created: Value = serde_json::from_str(&stdout).expect("case the pairing create");
    let id = created["id"]
        .as_str()
        .expect("case the pairing create id")
        .to_owned();
    let credential = created["credential"]
        .as_str()
        .expect("case the pairing create credential")
        .to_owned();
    assert_eq!(credential.chars().count(), 12, "case the credential");
    assert_eq!(created["label"], json!("laptop"), "case the pairing create");
    assert_eq!(
        created["pairUrl"],
        json!(format!("http://127.0.0.1:3773/pair#token={credential}")),
        "case the pairing create"
    );
    assert!(
        created["scopes"]
            .as_array()
            .is_some_and(|scopes| !scopes.is_empty()),
        "case the pairing create scopes, got {created}"
    );

    // `auth pairing list` shows the credential without spending it.
    let (success, stdout, stderr) = run(&[
        "auth",
        "pairing",
        "list",
        "--t3-home",
        &home.display().to_string(),
    ]);
    assert!(success, "case the pairing list: {stderr}");
    assert!(
        stdout.contains(&id) && stdout.contains("(laptop)"),
        "case the pairing list, got {stdout}"
    );
    assert!(
        !stdout.contains(&credential),
        "case the pairing list hides the credential, got {stdout}"
    );

    // `auth pairing revoke` spends the id, and the list empties afterwards.
    let (success, stdout, stderr) = run(&[
        "auth",
        "pairing",
        "revoke",
        &id,
        "--t3-home",
        &home.display().to_string(),
    ]);
    assert!(success, "case the pairing revoke: {stderr}");
    assert!(
        stdout.contains(&format!("Revoked pairing credential {id}.")),
        "case the pairing revoke, got {stdout}"
    );
    let (success, stdout, stderr) = run(&[
        "auth",
        "pairing",
        "list",
        "--t3-home",
        &home.display().to_string(),
    ]);
    assert!(success, "case the empty list: {stderr}");
    assert!(
        stdout.contains("No active pairing credentials."),
        "case the empty list, got {stdout}"
    );

    // A second revoke of the same id answers the not-found form.
    let (success, stdout, _) = run(&[
        "auth",
        "pairing",
        "revoke",
        &id,
        "--t3-home",
        &home.display().to_string(),
    ]);
    assert!(success, "case the second revoke");
    assert!(
        stdout.contains(&format!("No active pairing credential found for {id}.")),
        "case the second revoke, got {stdout}"
    );
}

#[test]
fn the_version_flag_and_usage_errors_work() {
    let (success, stdout, _) = run(&["--version"]);
    assert!(success, "case the version flag");
    assert!(
        stdout.trim() == t3_server::SERVER_VERSION,
        "case the version flag, got {stdout}"
    );

    // A bare `pair` discovers the user's real T3 home, so tests only exercise usage errors.
    let (success, _, stderr) = run(&["pair", "--ttl"]);
    assert!(!success, "case pair with a dangling flag");
    assert!(
        stderr.contains("usage"),
        "case pair with a dangling flag, got {stderr}"
    );

    let (success, _, stderr) = run(&["auth", "pairing", "revoke"]);
    assert!(!success, "case revoke without an id");
    assert!(
        stderr.contains("usage"),
        "case revoke without an id, got {stderr}"
    );
}
