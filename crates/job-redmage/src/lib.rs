//! FFXIV Red Mage (`RDM`, ClassJob 35) `JobPlugin` built on `er-ffxiv-core`.
//!
//! W09b Stage 1 implements the formal minimal casting loop (`摇荡系 → 赤闪雷系`), native
//! `Dualcast` (`Trait[216]` / `Status[1249]`), `0..10000` MP pool, Black/White Mana tracking,
//! `W08c` interruption grading + slidecast tail window, `702002 → 702003 → release` animation
//! phase handoff with `Action 712` crystal attachment, and native CN FFXIV AVFX/SCD playback.

pub mod anim;
pub mod assets;
mod catalog;
pub mod combat;
mod cycle;
mod gauge;
mod gauge_timeline;
pub mod plugin;
pub mod state;

#[cfg(test)]
mod balance_tests;

pub use plugin::RedMagePlugin;
