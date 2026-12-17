//! Independent read-only FFXIV `.scd` audio decoding, static caching, and WASAPI mixing layer (`W04a`).
//!
//! Strictly observes Hard Constraint #6:
//! - Zero audio MinHooks, zero modifications to Elden Ring Wwise `.bnk`/`.wem` files.
//! - Runs WASAPI output on a dedicated background thread; never blocks D3D12 `Present` or game threads.

pub mod bgm_catalog;
pub mod bgm_chronicle;
mod bgm_deck;
pub mod bgm_director;
pub mod cache;
pub mod config;
pub mod hca;
pub mod mixer;
pub mod scd;
pub mod vorbis_scd;
pub mod wasapi;
