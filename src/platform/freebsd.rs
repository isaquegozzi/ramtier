//! FreeBSD backend blueprint.
//!
//! FreeBSD currently lacks a native in-RAM compressed swap subsystem (zram/zswap equivalent)
//! in the base system. This module establishes the `MemoryPlatform` entry point for
//! FreeBSD telemetry (`sysctl vm.stats.*`, `swapinfo`, ZFS ARC stats) and future
//! compressed `md(4)` / VM-compressor integration. See `docs/CROSS_OS_RFC.md`.

#[cfg(target_os = "freebsd")]
use crate::model::{ActionOutcome, SystemMemorySnapshot, TierAction};
#[cfg(target_os = "freebsd")]
use crate::platform::MemoryPlatform;

#[cfg(target_os = "freebsd")]
pub struct FreeBsdPlatform;

#[cfg(target_os = "freebsd")]
impl MemoryPlatform for FreeBsdPlatform {
    fn snapshot(&self) -> Result<SystemMemorySnapshot, String> {
        Err("FreeBSD telemetry backend is a blueprint (see docs/CROSS_OS_RFC.md)".to_string())
    }

    fn apply(&self, action: &TierAction, _dry_run: bool) -> ActionOutcome {
        ActionOutcome {
            action: action.clone(),
            applied: false,
            message: "FreeBSD native RAM compression backend not yet implemented".to_string(),
        }
    }
}
