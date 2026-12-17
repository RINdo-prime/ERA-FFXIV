//! Keep a single rotation and reference window per dummy run.
use super::{DummyDpsMeter, DummyDpsSnapshot};
use crate::plugin::JobId;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DpsTarget {
    pub label: &'static str,
    pub low: f32,
    pub high: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RunContext {
    pub job: JobId,
    pub target: Option<DpsTarget>,
    pub weapon: i32,
    pub rl: u32,
    pub sim_rl: u32,
    pub unlocked: bool,
}

impl RunContext {
    fn same_levels(self, other: Self) -> bool {
        (self.rl, self.sim_rl, self.unlocked) == (other.rl, other.sim_rl, other.unlocked)
    }

    pub(super) fn description(self) -> String {
        format!(
            "job={:?} preset={} weapon={} rl={} sim_rl={} unlock_all={}",
            self.job,
            self.target.map_or("vanilla", |t| t.label),
            self.weapon,
            self.rl,
            self.sim_rl,
            self.unlocked
        )
    }
}

impl DummyDpsMeter {
    pub(super) fn change_run(&mut self, next: RunContext) -> bool {
        if self.run == Some(next) {
            return false;
        }
        if self.run.is_some_and(|old| !old.same_levels(next)) {
            self.clear_vanilla_baseline();
        }
        self.run = Some(next);
        self.reset_metrics(self.last_observed_hp);
        true
    }

    pub(super) fn run_log(&self) -> String {
        let mut out = self
            .run
            .map_or_else(|| "job=unknown".into(), RunContext::description);
        if let Some(reference) = self.reference {
            out.push_str(&format!(
                " base_weapon={} base_secs={:.2}",
                reference.weapon, self.base_secs
            ));
        }
        out
    }
}

impl DummyDpsSnapshot {
    /// Short readings are useful for preview but cannot qualify a full-window comparison.
    pub fn in_target_band(&self) -> Option<bool> {
        if !self.active || self.elapsed_secs < 30.0 || self.baseline_secs < 30.0 {
            return None;
        }
        let target = self.target?;
        Some((target.low..=target.high).contains(&self.ratio_vs_vanilla?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VANILLA: RunContext = RunContext {
        job: JobId::VanillaFallback,
        target: None,
        weapon: 9000000,
        rl: 100,
        sim_rl: 0,
        unlocked: false,
    };
    const SOLO: RunContext = RunContext {
        job: JobId::Scholar,
        target: Some(DpsTarget {
            label: "solo",
            low: 1.0,
            high: 1.1,
        }),
        weapon: 34000000,
        ..VANILLA
    };

    fn tick(m: &mut DummyDpsMeter, seconds: usize, dmg: i32) -> Option<String> {
        let mut mark = None;
        for _ in 0..seconds {
            let hp = m.last_observed_hp.unwrap() - dmg;
            m.step_sample(0.5, hp, 50000, None);
            mark = m.step_sample(0.5, hp, 50000, None);
        }
        mark
    }

    fn new_run() -> DummyDpsMeter {
        let mut m = DummyDpsMeter::new();
        m.attach_dummy("test".into(), 50000, 0.0, 0.0);
        m.change_run(VANILLA);
        m
    }

    #[test]
    fn compare_only_complete_matching_windows_and_isolate_presets() {
        let mut m = new_run();
        tick(&mut m, 30, 100);
        assert_eq!(m.save_current_as_vanilla_baseline(), Some(100.0));
        m.change_run(SOLO);
        tick(&mut m, 29, 50);
        assert_eq!(m.snapshot(true, 1, 50000).in_target_band(), None);
        assert!(!m.change_run(SOLO));
        tick(&mut m, 1, 50);
        assert_eq!(m.snapshot(true, 1, 50000).in_target_band(), Some(false));
        let mark = tick(&mut m, 30, 105).unwrap();
        let snap = m.snapshot(true, 1, 50000);
        assert_eq!(snap.window_60s_dps, 77.5);
        assert_eq!(snap.window_30s_dps, 105.0);
        assert_eq!(snap.in_target_band(), Some(true));
        assert!(mark.contains("preset=solo") && mark.contains("base_weapon=9000000"));
        assert_eq!(m.save_current_as_vanilla_baseline(), None);
        m.change_run(RunContext {
            target: Some(DpsTarget {
                label: "ash",
                low: 0.75,
                high: 0.85,
            }),
            ..SOLO
        });
        assert_eq!(m.snapshot(true, 1, 50000).total_damage, 0);
        tick(&mut m, 30, 80);
        let snap = m.snapshot(true, 1, 50000);
        assert_eq!(snap.ratio_vs_vanilla, Some(0.8));
        assert_eq!(snap.in_target_band(), Some(true));
        tick(&mut m, 30, 0);
        assert_eq!(m.snapshot(true, 1, 50000).ratio_vs_vanilla, Some(0.0));
    }

    #[test]
    fn short_baseline_and_changed_level_or_target_cannot_qualify() {
        let mut m = new_run();
        tick(&mut m, 10, 100);
        m.save_current_as_vanilla_baseline().unwrap();
        m.change_run(SOLO);
        tick(&mut m, 30, 105);
        assert_eq!(m.snapshot(true, 1, 50000).in_target_band(), None);
        m.change_run(RunContext { sim_rl: 30, ..SOLO });
        assert_eq!(m.snapshot(true, 1, 50000).vanilla_baseline_dps, None);
        m.change_run(VANILLA);
        tick(&mut m, 30, 100);
        m.save_current_as_vanilla_baseline().unwrap();
        m.attach_dummy("other".into(), 50000, 0.0, 0.0);
        assert_eq!(m.snapshot(true, 1, 50000).vanilla_baseline_dps, None);
    }
}
