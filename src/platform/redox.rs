//! Redox OS backend blueprint.
//!
//! Redox OS is a Rust microkernel OS without a native RAM compression subsystem yet.
//! Because `ramtier` is written in zero-dependency Rust with a clean `MemoryPlatform` trait,
//! its tiering policy and compression-ratio heuristics can map cleanly to a future Redox
//! compressed-page scheme (`memcomp:`). See `docs/CROSS_OS_RFC.md`.

#[cfg(target_os = "redox")]
use crate::model::{ActionOutcome, SystemMemorySnapshot, TierAction};
#[cfg(target_os = "redox")]
use crate::platform::MemoryPlatform;

#[cfg(target_os = "redox")]
pub struct RedoxPlatform;

#[cfg(target_os = "redox")]
impl MemoryPlatform for RedoxPlatform {
    fn snapshot(&self) -> Result<SystemMemorySnapshot, String> {
        Err("Redox OS telemetry backend is a blueprint (see docs/CROSS_OS_RFC.md)".to_string())
    }

    fn apply(&self, action: &TierAction, _dry_run: bool) -> ActionOutcome {
        ActionOutcome {
            action: action.clone(),
            applied: false,
            message: "Redox OS compressed-page scheme not yet implemented".to_string(),
        }
    }
}
