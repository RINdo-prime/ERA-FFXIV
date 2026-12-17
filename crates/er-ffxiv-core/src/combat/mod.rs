//! Shared combat runtime engine: locked-target reader, pure Rust geometric hit detection,
//! safe hostile world scanner, zero-MinHook Elden Ring 1.16 native damage bridge,
//! training dummy helper, and zero-MinHook enemy TAE/AtkParam telegraph probe.

pub mod boss_telegraph_table;
pub mod build_stats;
pub mod combat_pacing;
pub mod damage_bridge;
pub mod dummy;
pub mod enemy_names;
pub mod events;
pub mod geometry;
pub(crate) mod ground_aim;
pub mod havok_sweep;
pub mod limit_break;
pub mod party;
pub mod profile;
pub mod shield_pool;
pub mod tank;
pub mod selection;
pub mod target;
pub mod telegraph_probe;
pub(crate) mod test_spirit;
pub mod world_scan;
