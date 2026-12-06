pub mod hyprland;
pub mod linux;

use crate::model::{ActionOutcome, SystemMemorySnapshot, TierAction};

/// Platform abstraction decoupling tiered memory policies from OS internals.
/// Linux is implemented today; FreeBSD or Redox OS backends can implement this trait.
pub trait MemoryPlatform {
    fn snapshot(&self) -> Result<SystemMemorySnapshot, String>;
    fn apply(&self, action: &TierAction, dry_run: bool) -> ActionOutcome;
}
