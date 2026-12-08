//! `t3 pair` fails closed: a runtime record whose origin does not answer a valid T3 environment
//! descriptor pairs with nothing and writes no pairing link.

use std::net::SocketAddr;

use std::path::Path;
use std::process::Command;

use serde_json::json;

/// The binary under test.
const BIN: &str = env!("CARGO_BIN_EXE_t3-cli");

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

/// A local server answering `{"hello":"world"}` on the environment route, which is not a
/// descriptor.
async fn not_a_t3_server(body: String) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("case the bind");
    let address = listener.local_addr().expect("case the address");
    let handle = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let mut buffer = [0u8; 2048];
        let _ = socket.read(&mut buffer).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: application/json\r\n\r\n",
            body.len()
        );
        let _ = socket.write_all(head.as_bytes()).await;
        let _ = socket.write_all(body.as_bytes()).await;
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    });
    (address, handle)
}

/// Writes a runtime record for `pid` pointing at `origin`, the shape a running server leaves.
fn write_runtime_record(home: &Path, pid: i32, origin: &str) -> std::path::PathBuf {
    let paths = t3_server::bootstrap::derive_server_paths(home);
    let state_path = t3_server::runtime_state::runtime_state_path(&paths.state_dir);
    std::fs::create_dir_all(paths.state_dir).expect("case the state dir");
    std::fs::write(
        &state_path,
        format!(
            "{}\n",
            json!({
                "version": 1,
                "pid": pid,
                "host": "127.0.0.1",
                "privateNetworkOnly": true,
                "port": 3773,
                "origin": origin,
                "startedAt": "2026-01-01T00:00:00.000Z",
            })
        ),
    )
    .expect("case the runtime record");
    state_path
}

/// The number of rows in the pairing-link table, or `None` when no database exists at all.
fn pairing_link_rows(home: &Path) -> Option<i64> {
    let paths = t3_server::bootstrap::derive_server_paths(home);
    if !paths.db_path.exists() {
        return None;
    }
    let pool = t3_sqlite::pool::SqlitePool::open_read_only(paths.db_path.clone())
        .expect("case the read-only pool");
    let handle = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("case the runtime");
    Some(
        handle
            .block_on(pool.read(|connection| {
                let rows: Result<i64, _> =
                    connection.query_row("SELECT COUNT(*) FROM auth_pairing_links", [], |row| {
                        row.get::<_, i64>(0)
                    });
                Ok(rows?)
            }))
            .expect("case the count"),
    )
}

/// A record whose origin answers a 200 that is not a descriptor pairs with nothing.
#[tokio::test]
async fn a_origin_that_is_not_a_descriptor_pairs_with_nothing() {
    let (address, server) = not_a_t3_server(String::from(r#"{"hello":"world"}"#)).await;
    let home = tempfile::tempdir().expect("case the home");
    let origin = format!("http://{address}");
    let state_path = write_runtime_record(home.path(), std::process::id().cast_signed(), &origin);
    let (success, stdout, stderr) = run(&["pair", "--t3-home", &home.path().display().to_string()]);
    assert!(
        !success,
        "case the pair command fails, got stdout {stdout} stderr {stderr}"
    );
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("No running T3 Code server found"),
        "case the no-running-server wording, got {combined}"
    );
    assert!(
        combined.contains(&state_path.display().to_string()),
        "case the checked path is named, got {combined}"
    );
    assert_eq!(
        pairing_link_rows(home.path()).unwrap_or(0),
        0,
        "case no pairing link is written"
    );
    server.abort();
}

/// A record whose pid is dead is skipped even when its port answers.
#[tokio::test]
async fn a_dead_pid_pairs_with_nothing() {
    let (address, server) = not_a_t3_server(String::from(
        r#"{"environmentId":"env-1","label":"Ghost","serverVersion":"0.0.0"}"#,
    ))
    .await;
    let home = tempfile::tempdir().expect("case the home");
    let origin = format!("http://{address}");
    // A pid no process answers: the port may belong to somebody else now.
    write_runtime_record(home.path(), 999_999, &origin);
    let (success, stdout, stderr) = run(&["pair", "--t3-home", &home.path().display().to_string()]);
    assert!(
        !success,
        "case the pair command fails, got stdout {stdout} stderr {stderr}"
    );
    assert!(
        format!("{stdout}{stderr}").contains("No running T3 Code server found"),
        "case the no-running-server wording"
    );
    assert_eq!(
        pairing_link_rows(home.path()).unwrap_or(0),
        0,
        "case no pairing link is written"
    );
    server.abort();
}
