//! Native T3 Code client runtime: the Effect RPC v4.2 WebSocket client of `t3-server`, the
//! reactive [`store::ClientStore`] it feeds, and the [`view_model::AppViewModel`] native UIs
//! render.

pub mod ansi;
pub mod auth;
pub mod client;
pub mod commands;
pub mod config_stream;
pub mod context_references;
pub mod editors;
pub mod error;
pub mod linked_thread;
pub mod local_server;
pub mod paired_session;
pub mod peer_links;
pub mod project_files;
pub mod project_scripts;
pub mod provider_settings;
pub mod rpc;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod store;
pub mod sync;
#[cfg(test)]
pub(crate) mod test_fixtures;
pub mod usage_limits;
pub mod utility_rpc;
pub mod view_model;
pub mod wire;

pub use client::T3Client;
pub use error::ClientError;
pub use linked_thread::{
    ClientPairing, LinkedThreadFailure, LinkedThreadOpen, LinkedThreadReadErrorKind,
    LinkedThreadSnapshot, LinkedThreadState, LinkedThreadTarget,
};
pub use store::{ClientStore, StoreHandle};
pub use view_model::{AppViewModel, UiState};
