//! Gate d: Target-bound Higanbana (彼岸花) 60s / 3s native DoT tracker.
//!
//! - Binds each active Higanbana DoT to a concrete enemy `TargetHandleKey` (`FieldInsHandle`).
//! - Never caches `*mut ChrIns` across frames; verifies target liveness fresh on each tick.
//! - Re-applying Higanbana (`7489` / `16484`) to the same target refreshes duration to `60.0s`
//!   while preserving `tick_accum` cadence.
//! - Automatically purges entries when the target dies (`hp <= 0`) or unloads from `WorldChrMan`.


use glam::Vec3;

use er_ffxiv_core::combat::damage_bridge::DamageRequest;
use er_ffxiv_core::combat::events::HitEmphasis;
use er_ffxiv_core::combat::profile::compute_canonical_hit_params;
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::ffxiv_assets::DamageType;
pub use er_ffxiv_core::combat::target::resolve_live_dot_target;

pub const HIGANBANA_DURATION_SECS: f32 = 60.0;
pub const HIGANBANA_TICK_INTERVAL_SECS: f32 = 3.0;
/// Authentic FFXIV Higanbana DoT potency per 3s tick (45 potency × 20 ticks = 900 total over 60s).
pub const HIGANBANA_TICK_POTENCY: u32 = 45;
const MAX_ACTIVE_DOTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HiganbanaDotEntry {
    pub target: TargetHandleKey,
    pub remaining_sec: f32,
    pub tick_accum: f32,
    pub baseline_ar: f32,
    /// Effective multiplier carrying Fugetsu (`1.13`) × `SamuraiUnlockCaps::kit_balance_mult()`.
    pub damage_mult: f32,
}

#[derive(Debug, Default)]
pub struct HiganbanaDotTracker {
    entries: Vec<HiganbanaDotEntry>,
    total_ticks_emitted: u64,
}

impl HiganbanaDotTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active_count(&self) -> usize {
        self.entries.len()
    }

    pub fn total_ticks_emitted(&self) -> u64 {
        self.total_ticks_emitted
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Apply a fresh 60s Higanbana DoT on `target`, or refresh an existing DoT on the same target.
    pub fn apply_or_refresh(
        &mut self,
        target: TargetHandleKey,
        baseline_ar: f32,
        damage_mult: f32,
    ) {
        if !target.is_valid() {
            return;
        }
        let mult = if damage_mult.is_finite() && damage_mult > 0.0 {
            damage_mult
        } else {
            1.0
        };
        if let Some(existing) = self.entries.iter_mut().find(|e| e.target == target) {
            existing.remaining_sec = HIGANBANA_DURATION_SECS;
            existing.baseline_ar = baseline_ar;
            existing.damage_mult = mult;
            return;
        }
        if self.entries.len() >= MAX_ACTIVE_DOTS {
            // Evict the entry with the lowest remaining duration
            if let Some((min_idx, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.remaining_sec.total_cmp(&b.1.remaining_sec))
            {
                self.entries.remove(min_idx);
            }
        }
        self.entries.push(HiganbanaDotEntry {
            target,
            remaining_sec: HIGANBANA_DURATION_SECS,
            tick_accum: 0.0,
            baseline_ar,
            damage_mult: mult,
        });
    }

    /// Remaining seconds of Higanbana on one specific target (`0.0` if not dotted).
    pub fn remaining_for_target(&self, target: TargetHandleKey) -> f32 {
        if !target.is_valid() {
            return 0.0;
        }
        self.entries
            .iter()
            .find(|e| e.target == target)
            .map(|e| e.remaining_sec.max(0.0))
            .unwrap_or(0.0)
    }

    /// Highest remaining Higanbana duration across all currently alive dotted targets.
    pub fn max_remaining(&self) -> f32 {
        self.entries
            .iter()
            .map(|e| e.remaining_sec)
            .fold(0.0f32, f32::max)
    }

    /// Advance all active Higanbana DoTs by `dt_sec`.
    /// `resolve_live_target(handle)` returns `Some(hit_center_pos)` if the target is still loaded
    /// and alive (`hp > 0`), or `None` if dead/unloaded (which immediately purges the DoT).
    pub fn tick<F>(&mut self, dt_sec: f32, mut resolve_live_target: F) -> Vec<DamageRequest>
    where
        F: FnMut(TargetHandleKey) -> Option<Vec3>,
    {
        let mut emitted = Vec::new();
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.clamp(0.0, 0.25)
        } else {
            0.0
        };

        self.entries.retain_mut(|entry| {
            let Some(hit_pos) = resolve_live_target(entry.target) else {
                // Target died or unloaded from WorldChrMan -> auto-clear immediately
                return false;
            };

            entry.remaining_sec -= dt;
            entry.tick_accum += dt;

            while entry.tick_accum >= HIGANBANA_TICK_INTERVAL_SECS {
                entry.tick_accum -= HIGANBANA_TICK_INTERVAL_SECS;
                let (pre_def_phys, post_weight) = compute_canonical_hit_params(
                    HIGANBANA_TICK_POTENCY,
                    entry.baseline_ar,
                    entry.damage_mult,
                    1.0,
                );
                emitted.push(DamageRequest {
                    target_handle: entry.target,
                    phys_damage: pre_def_phys,
                    post_defense_weight: post_weight,
                    poise_damage: 0.0,
                    damage_level: 0, // Pure DoT tick: deals HP damage without stagger-locking enemy
                    hit_pos,
                    hit_dir: Vec3::Z,
                    is_dot: true,
                    action_id: 7489,
                    damage_type: DamageType::None,
                    hit_emphasis: HitEmphasis::Normal,
                    source_label: "彼岸花DoT",
                });
                self.total_ticks_emitted = self.total_ticks_emitted.saturating_add(1);
            }

            entry.remaining_sec > 0.0
        });

        emitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(id: u32) -> TargetHandleKey {
        TargetHandleKey {
            selector_raw: 0x1010_0000 + id,
            block_id_raw: 1,
        }
    }

    #[test]
    fn higanbana_dot_ticks_every_3s_refreshes_on_reapply_and_clears_on_death() {
        let mut dots = HiganbanaDotTracker::new();
        let t1 = handle(1);
        let t2 = handle(2);
        let fugetsu = super::super::hit_profiles::FUGETSU_DAMAGE_MULT;

        dots.apply_or_refresh(t1, 160.0, fugetsu);
        assert_eq!(dots.active_count(), 1);
        assert!((dots.remaining_for_target(t1) - 60.0).abs() < 1e-4);
        assert_eq!(dots.remaining_for_target(t2), 0.0);

        // Step 2.5s (10 × 0.25s): no tick yet
        let mut ticks = 0usize;
        for _ in 0..10 {
            ticks += dots.tick(0.25, |_| Some(Vec3::Y)).len();
        }
        assert_eq!(ticks, 0);

        // Step 0.75s more (total 3.25s): 1st native DoT tick fires with damage_level=0 & is_dot=true!
        let mut emitted = Vec::new();
        for _ in 0..3 {
            emitted.extend(dots.tick(0.25, |_| Some(Vec3::Y)));
        }
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].target_handle, t1);
        assert_eq!(emitted[0].damage_level, 0);
        assert!(emitted[0].is_dot);
        let (expected_pre, expected_weight) =
            compute_canonical_hit_params(HIGANBANA_TICK_POTENCY, 160.0, fugetsu, 1.0);
        assert!((emitted[0].phys_damage - expected_pre).abs() < 0.05);
        assert!((emitted[0].post_defense_weight - expected_weight).abs() < 1e-4);
        assert!(emitted[0].phys_damage * emitted[0].post_defense_weight > 20.0);

        // Refresh on t1 -> resets remaining back to 60s without duplicating entry
        dots.apply_or_refresh(t1, 160.0, fugetsu);
        assert_eq!(dots.active_count(), 1);
        assert!((dots.remaining_for_target(t1) - 60.0).abs() < 1e-4);

        // Add t2, then simulate t1 dying (returns None) -> t1 purged immediately while t2 remains
        dots.apply_or_refresh(t2, 160.0, 1.0);
        assert_eq!(dots.active_count(), 2);
        let _ = dots.tick(0.1, |h| if h == t2 { Some(Vec3::Y) } else { None });
        assert_eq!(dots.active_count(), 1);
        assert_eq!(dots.remaining_for_target(t1), 0.0);
        assert!(dots.remaining_for_target(t2) > 59.0);
    }
}
