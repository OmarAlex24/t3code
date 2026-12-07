//! Provider runtime: the driver-neutral turn interface, the `Replay (dev)` driver, the
//! EffectWorker bridge and the shared ACP JSON-RPC 2.0 stdio engine.

pub mod acp;
pub mod bridge;
pub mod drivers;
pub mod events;
pub mod registry;
pub mod replay;
pub mod traits;
