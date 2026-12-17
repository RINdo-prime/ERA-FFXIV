//! Cross-job 3-segment FFXIV Limit Break gauge (`0..=3000`, `1000` per bar) for `er-ffxiv-core`.
//!
//! 100% job-agnostic: supports solo Elden Ring combat charging (outgoing hits, kills, job
//! mitigations, incoming mechanic/plain hits, and gentle engaged-combat trickle), rising-edge
//! tier-up audio cues, `[F10]` one-click debug fill, and cast-interrupt-safe consumption.

/// Charge points per single Limit Break segment (`1000` = 1 full bar).
pub const LB_SEGMENT_MAX: u32 = 1000;
/// Maximum total Limit Break gauge across all 3 segments (`3000` = LB3).
pub const LB_MAX: u32 = LB_SEGMENT_MAX * 3;
/// Default FFXIV `SE_UI.scd` sound ID played on rising-edge LB segment completion (`1.90s` chime).
pub const DEFAULT_LB_TIER_UP_SE_ID: u32 = 68;
/// Authentic FFXIV `SE_UI.scd` sound ID played on Limit Break cast start / activation (`3.822s` charge chime).
pub const DEFAULT_LB_ACTIVATE_SE_ID: u32 = 71;

/// Read-only per-frame Limit Break gauge snapshot consumed by `JobPlugin`s and `limit_break_bar.rs`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LimitBreakSnapshot {
    /// Current raw gauge points (`0..=3000`).
    pub points: u32,
    /// Maximum gauge points (`3000`).
    pub max_points: u32,
    /// Completed full bars (`0`, `1`, `2`, or `3`).
    pub tier: u8,
    /// Progress fraction (`0.0..=1.0`) within each of the 3 segments.
    pub segment_fills: [f32; 3],
}

impl LimitBreakSnapshot {
    #[inline]
    pub fn from_points(points: u32) -> Self {
        let clamped = points.min(LB_MAX);
        let tier = (clamped / LB_SEGMENT_MAX).min(3) as u8;
        let segment_fills = [
            (clamped.min(LB_SEGMENT_MAX) as f32) / (LB_SEGMENT_MAX as f32),
            (clamped.saturating_sub(LB_SEGMENT_MAX).min(LB_SEGMENT_MAX) as f32)
                / (LB_SEGMENT_MAX as f32),
            (clamped.saturating_sub(LB_SEGMENT_MAX * 2).min(LB_SEGMENT_MAX) as f32)
                / (LB_SEGMENT_MAX as f32),
        ];
        Self {
            points: clamped,
            max_points: LB_MAX,
            tier,
            segment_fills,
        }
    }
}

/// Cross-job combat events that charge the solo Elden Ring Limit Break gauge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LimitBreakChargeEvent {
    /// Player landed an outgoing attack (`is_dot` awards smaller trickle; bosses charge faster).
    OutgoingHit { is_boss_target: bool, is_dot: bool },
    /// Player killed a hostile enemy (`is_boss` awards a large surge).
    EnemyKilled { is_boss: bool },
    /// Player successfully triggered a job defensive mitigation (e.g. Third Eye / Tengentsu).
    MitigationProc,
    /// Player took incoming damage (`is_heavy_or_omen` awards bonus fine-play/survival gauge).
    DamageTaken { is_heavy_or_omen: bool },
}

/// Shared 3-segment Limit Break gauge owned by `HostOverlay` (reused across M7–M9 jobs).
#[derive(Debug, Clone)]
pub struct LimitBreakGauge {
    points: u32,
    fractional_acc: f32,
    pending_tier_up: Option<u8>,
    pending_cast_activate: Option<u8>,
    total_consumed_casts: u64,
}

impl Default for LimitBreakGauge {
    fn default() -> Self {
        Self::new()
    }
}

impl LimitBreakGauge {
    pub const fn new() -> Self {
        Self {
            points: 0,
            fractional_acc: 0.0,
            pending_tier_up: None,
            pending_cast_activate: None,
            total_consumed_casts: 0,
        }
    }

    #[inline]
    pub const fn points(&self) -> u32 {
        self.points
    }

    #[inline]
    pub const fn tier(&self) -> u8 {
        let t = self.points / LB_SEGMENT_MAX;
        if t > 3 { 3 } else { t as u8 }
    }

    #[inline]
    pub const fn total_consumed_casts(&self) -> u64 {
        self.total_consumed_casts
    }

    #[inline]
    pub fn snapshot(&self) -> LimitBreakSnapshot {
        LimitBreakSnapshot::from_points(self.points)
    }

    /// Consume any pending rising-edge tier-up (`1`, `2`, or `3`) for `SE_UI.scd` chime playback.
    pub fn take_tier_up_event(&mut self) -> Option<u8> {
        self.pending_tier_up.take()
    }

    /// Record a cross-job Limit Break cast activation (`LB1`/`LB2`/`LB3`) so `HostOverlay` plays
    /// authentic `SE_UI[71]` immediately (reused identically across M7–M9 jobs).
    pub fn notify_cast_started(&mut self, tier: u8) {
        if tier > 0 {
            self.pending_cast_activate = Some(tier.min(3));
        }
    }

    /// Consume any pending Limit Break cast activation event (`1..=3`) for `SE_UI[71]` playback.
    pub fn take_cast_activate_event(&mut self) -> Option<u8> {
        self.pending_cast_activate.take()
    }

    /// Add raw gauge points (clamped to `LB_MAX`) and emit a rising-edge tier-up when crossing 1000/2000/3000.
    pub fn add_points(&mut self, delta: u32) {
        if delta == 0 || self.points >= LB_MAX {
            return;
        }
        let prev_tier = self.tier();
        self.points = self.points.saturating_add(delta).min(LB_MAX);
        let new_tier = self.tier();
        if new_tier > prev_tier {
            self.pending_tier_up = Some(new_tier);
        }
    }

    /// Charge the gauge from a verified cross-job combat event.
    pub fn record_event(&mut self, event: LimitBreakChargeEvent) {
        let delta = match event {
            LimitBreakChargeEvent::OutgoingHit {
                is_boss_target,
                is_dot,
            } => {
                if is_dot {
                    if is_boss_target { 10 } else { 6 }
                } else if is_boss_target {
                    36
                } else {
                    24
                }
            }
            LimitBreakChargeEvent::EnemyKilled { is_boss } => {
                if is_boss { 600 } else { 180 }
            }
            LimitBreakChargeEvent::MitigationProc => 120,
            LimitBreakChargeEvent::DamageTaken { is_heavy_or_omen } => {
                if is_heavy_or_omen { 95 } else { 35 }
            }
        };
        self.add_points(delta);
    }

    /// Passive engaged-combat trickle (active while fighting an engaged enemy / boss).
    pub fn tick_engaged_combat(&mut self, dt: f32, in_combat: bool, is_boss: bool) {
        if !in_combat || !dt.is_finite() || dt <= 0.0 || self.points >= LB_MAX {
            return;
        }
        let rate_per_sec = if is_boss { 24.0 } else { 12.0 };
        self.fractional_acc += rate_per_sec * dt.min(0.25);
        if self.fractional_acc >= 1.0 {
            let whole = self.fractional_acc.floor() as u32;
            self.fractional_acc -= whole as f32;
            self.add_points(whole);
        }
    }

    /// Consume the current full Limit Break tier (`1`, `2`, or `3`) when a Limit Break cast completes.
    /// Returns `Some(consumed_tier)` and resets gauge to `0` (authentic FFXIV behavior: executing
    /// LB1/2/3 expends the full gauge at the active tier); returns `None` if `tier == 0`.
    pub fn consume_current_tier(&mut self) -> Option<u8> {
        let t = self.tier();
        if t == 0 {
            return None;
        }
        self.points = 0;
        self.fractional_acc = 0.0;
        self.pending_tier_up = None;
        self.total_consumed_casts = self.total_consumed_casts.saturating_add(1);
        Some(t)
    }

    /// Reset gauge cleanly on world exit / debug reset (without emitting a tier-up chime).
    pub fn reset(&mut self) {
        self.points = 0;
        self.fractional_acc = 0.0;
        self.pending_tier_up = None;
        self.pending_cast_activate = None;
    }

    /// `[F10]` one-click test helper: fill straight to LB3 (`3000/3000`).
    pub fn debug_fill_lb3(&mut self) {
        self.debug_set_tier(3);
    }

    /// `[F10]` test helper: set exact tier (`0`, `1`, `2`, or `3`) cleanly.
    pub fn debug_set_tier(&mut self, tier: u8) {
        let clamped = tier.min(3);
        let prev_tier = self.tier();
        self.points = (clamped as u32) * LB_SEGMENT_MAX;
        self.fractional_acc = 0.0;
        if clamped > prev_tier {
            self.pending_tier_up = Some(clamped);
        } else {
            self.pending_tier_up = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_break_gauge_charges_emits_tier_ups_and_consumes_cleanly() {
        let mut lb = LimitBreakGauge::new();
        assert_eq!(lb.tier(), 0);
        assert_eq!(lb.snapshot().segment_fills, [0.0, 0.0, 0.0]);
        assert_eq!(lb.consume_current_tier(), None);

        // Charge partway through bar 1 (no tier-up yet)
        lb.add_points(500);
        assert_eq!(lb.tier(), 0);
        assert!(lb.take_tier_up_event().is_none());
        let snap_half = lb.snapshot();
        assert!((snap_half.segment_fills[0] - 0.5).abs() < 1e-5);
        assert_eq!(snap_half.segment_fills[1], 0.0);

        // Cross 1000 -> tier 1 rising edge
        lb.add_points(600);
        assert_eq!(lb.points(), 1100);
        assert_eq!(lb.tier(), 1);
        assert_eq!(lb.take_tier_up_event(), Some(1));
        assert_eq!(lb.take_tier_up_event(), None);
        let snap1 = lb.snapshot();
        assert!((snap1.segment_fills[0] - 1.0).abs() < 1e-5);
        assert!((snap1.segment_fills[1] - 0.1).abs() < 1e-5);

        // Boss kill + mitigation + mechanic hit push cleanly into tier 2
        lb.record_event(LimitBreakChargeEvent::EnemyKilled { is_boss: true });
        lb.record_event(LimitBreakChargeEvent::MitigationProc);
        lb.record_event(LimitBreakChargeEvent::DamageTaken {
            is_heavy_or_omen: true,
        });
        lb.record_event(LimitBreakChargeEvent::OutgoingHit {
            is_boss_target: true,
            is_dot: false,
        });
        lb.add_points(100);
        assert_eq!(lb.tier(), 2);
        assert_eq!(lb.take_tier_up_event(), Some(2));

        // Passive boss combat tick accumulates smoothly
        for _ in 0..10 {
            lb.tick_engaged_combat(0.25, true, true);
        }
        assert!(lb.points() > 2050);

        // One-click fill LB3 clamps at 3000 & emits tier 3
        lb.debug_fill_lb3();
        assert_eq!(lb.points(), LB_MAX);
        assert_eq!(lb.tier(), 3);
        assert_eq!(lb.take_tier_up_event(), Some(3));
        assert_eq!(lb.snapshot().segment_fills, [1.0, 1.0, 1.0]);

        // Cast start emits rising-edge SE_UI[71] activation event without consuming gauge yet
        lb.notify_cast_started(3);
        assert_eq!(lb.take_cast_activate_event(), Some(3));
        assert_eq!(lb.take_cast_activate_event(), None);
        assert_eq!(lb.points(), LB_MAX);
        assert_eq!(DEFAULT_LB_ACTIVATE_SE_ID, 71);

        // Consuming LB3 resets to 0 and increments counter
        assert_eq!(lb.consume_current_tier(), Some(3));
        assert_eq!(lb.points(), 0);
        assert_eq!(lb.tier(), 0);
        assert_eq!(lb.total_consumed_casts(), 1);
        assert_eq!(lb.consume_current_tier(), None);
    }
}
