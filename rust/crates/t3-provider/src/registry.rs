//! Provider instances this server serves, keyed by instance id.

use std::collections::BTreeMap;

/// The `Replay (dev)` instance id (`ProviderInstanceRegistryHydration.ts`).
pub const DEV_REPLAY_INSTANCE_ID: &str = "devReplay";

/// The driver kind TS gives the `Replay (dev)` instance.
pub const DEV_REPLAY_DRIVER: &str = "acpRegistry";

/// The instance-id to driver-kind map the reducer's `ReducerContext::provider_drivers` reads.
#[must_use]
pub fn provider_drivers() -> BTreeMap<String, String> {
    BTreeMap::from([(
        DEV_REPLAY_INSTANCE_ID.to_owned(),
        DEV_REPLAY_DRIVER.to_owned(),
    )])
}
