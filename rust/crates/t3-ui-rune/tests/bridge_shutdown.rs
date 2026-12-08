//! A window's bridge owns the `t3-server` it starts: dropping the bridge stops the server and
//! reaps it before returning, so closing the window never leaves an orphan.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use t3_client_runtime::StoreHandle;
use t3_client_runtime::store::ConnectionStatus;
use t3_ui_rune::bridge::{self, Target};

/// The pids of this process's live (or unreaped) children named `t3-server`.
fn server_children() -> Vec<u32> {
    let me = std::process::id();
    let mut children = Vec::new();
    for entry in std::fs::read_dir("/proc").expect("procfs").flatten() {
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // `pid (comm) state ppid ...`; comm may hold spaces, so split after its closing paren.
        let Some((head, rest)) = stat.rsplit_once(") ") else {
            continue;
        };
        let comm = head.split_once(" (").map_or("", |(_, comm)| comm);
        let ppid = rest
            .split_whitespace()
            .nth(1)
            .and_then(|ppid| ppid.parse::<u32>().ok());
        if comm == "t3-server" && ppid == Some(me) {
            children.push(
                head.split_once(' ')
                    .map_or(0, |(pid, _)| pid.parse().unwrap_or(0)),
            );
        }
    }
    children
}

#[cfg(target_os = "linux")]
#[test]
fn dropping_the_bridge_stops_its_local_server() {
    let t3_home = tempfile::tempdir().expect("a scratch t3Home");
    let store = StoreHandle::new();
    let (link, guard) = bridge::start(
        Target::Local {
            binary: common::server_binary(),
            t3_home: t3_home.path().join("t3home"),
        },
        &store,
        Arc::new(Mutex::new(None)),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let mut revisions = store.subscribe();
    runtime
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(60), async {
                while store.read(t3_client_runtime::ClientStore::connection)
                    != ConnectionStatus::Live
                {
                    revisions.changed().await.expect("the store lives");
                }
            })
            .await
        })
        .expect("the window's server goes live");
    let running = server_children();
    assert_eq!(running.len(), 1, "one t3-server child: {running:?}");

    drop(guard);
    assert_eq!(
        server_children(),
        Vec::<u32>::new(),
        "the server is stopped and reaped once the bridge is dropped"
    );
    assert!(
        link.commands.is_closed(),
        "the runtime thread is gone, so nothing receives commands"
    );
}
