//! Unified 30fps action timeline & shared clock source (`W02a` Gate a).
//!
//! Serves as the single source of truth for skill execution elapsed time, 30fps FFXIV curve frames,
//! roll-interrupt 140ms smooth fade-out state, detached projectile immunity, hit-window queries
//! (for `W02c`), and external `CSChrTimeActModule` (`anim_id + anim_time`) clock alignment (for `W02b`).

/// Native FFXIV `.tmb` / `.avfx` keyframe clock rate (30 frames per second).
pub const TIMELINE_FPS: f32 = 30.0;
/// Default smooth fade-out duration when an attached skill is interrupted by a player roll (140 ms).
pub const DEFAULT_ROLL_FADE_SEC: f32 = 0.14;

/// Unified per-cast timeline state shared across AVFX playback (`W02a`), HKX animation sync (`W02b`),
/// and geometric hit-window evaluation (`W02c`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActionTimeline {
    pub cast_id: u64,
    pub skill_id: u32,
    pub elapsed_sec: f32,
    pub frame_30fps: f32,
    pub duration_sec: f32,
    pub is_detached: bool,
    pub cancelled_by_roll: bool,
    /// `0.0` = active/not fading; `0.0..1.0` = fading out after roll; `1.0` = fade complete.
    pub fade_out_progress: f32,
    fade_duration_sec: f32,
    /// Optional Elden Ring animation ID bound to this timeline for `W02b` frame-exact sync.
    pub bound_anim_id: Option<i32>,
    pub last_synced_anim_time: Option<f32>,
}

impl ActionTimeline {
    pub fn new(cast_id: u64, skill_id: u32, duration_sec: f32, is_detached: bool) -> Self {
        Self {
            cast_id,
            skill_id,
            elapsed_sec: 0.0,
            frame_30fps: 0.0,
            duration_sec: duration_sec.max(0.05),
            is_detached,
            cancelled_by_roll: false,
            fade_out_progress: 0.0,
            fade_duration_sec: DEFAULT_ROLL_FADE_SEC,
            bound_anim_id: None,
            last_synced_anim_time: None,
        }
    }

    pub fn with_bound_anim(mut self, anim_id: i32) -> Self {
        self.bound_anim_id = Some(anim_id);
        self
    }

    pub fn bind_external_anim(&mut self, anim_id: i32) {
        self.bound_anim_id = Some(anim_id);
    }

    /// Advance timeline by `dt_sec` and return the 30fps frame delta (`dt_frames`) advanced.
    pub fn step(&mut self, dt_sec: f32) -> f32 {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return 0.0;
        }
        let dt = dt_sec.clamp(0.0, 0.1);
        let dt_frames = dt * TIMELINE_FPS;
        self.elapsed_sec += dt;
        self.frame_30fps = self.elapsed_sec * TIMELINE_FPS;

        if self.cancelled_by_roll && !self.is_detached {
            let fade_dur = self.fade_duration_sec.max(1e-4);
            self.fade_out_progress = (self.fade_out_progress + dt / fade_dur).clamp(0.0, 1.0);
        }

        dt_frames
    }

    /// Notify that the player initiated a dodge roll.
    /// Attached skills begin a smooth 140ms fade-out; detached projectiles are unaffected.
    pub fn notify_roll(&mut self) -> bool {
        if self.is_detached || self.cancelled_by_roll {
            return false;
        }
        self.cancelled_by_roll = true;
        true
    }

    /// Current opacity multiplier (`1.0 - fade_out_progress`, clamped to `[0.0, 1.0]`).
    #[inline]
    pub fn opacity_alpha(&self) -> f32 {
        if self.cancelled_by_roll && !self.is_detached {
            (1.0 - self.fade_out_progress).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    /// Align/override this timeline's clock from Elden Ring's live `anim_id + anim_time` (`W02b` hook).
    /// Returns `Some(delta_frames_30fps)` if the external animation matched and updated the clock.
    pub fn sync_external_anim(&mut self, live_anim_id: i32, live_anim_time_sec: f32) -> Option<f32> {
        if self.is_detached || self.cancelled_by_roll {
            return None;
        }
        if self.bound_anim_id != Some(live_anim_id) {
            return None;
        }
        if !live_anim_time_sec.is_finite() || live_anim_time_sec < 0.0 {
            return None;
        }
        let prev_frame = self.frame_30fps;
        self.elapsed_sec = live_anim_time_sec;
        self.frame_30fps = live_anim_time_sec * TIMELINE_FPS;
        self.last_synced_anim_time = Some(live_anim_time_sec);
        Some(self.frame_30fps - prev_frame)
    }

    /// True if `frame_30fps` is currently inside `[start_frame, end_frame]` and not roll-cancelled.
    #[inline]
    pub fn in_frame_window(&self, start_frame: f32, end_frame: f32) -> bool {
        if self.cancelled_by_roll && !self.is_detached {
            return false;
        }
        self.frame_30fps + 1e-3 >= start_frame && self.frame_30fps <= end_frame + 1e-3
    }

    /// True if the timeline crossed `target_frame` between `prev_frame` and `self.frame_30fps`
    /// while active (or detached).
    #[inline]
    pub fn crossed_frame(&self, prev_frame: f32, target_frame: f32) -> bool {
        if self.cancelled_by_roll && !self.is_detached {
            return false;
        }
        prev_frame < target_frame && self.frame_30fps >= target_frame
    }

    /// True when the timeline has either finished its full duration or completed its roll fade-out.
    #[inline]
    pub fn is_expired(&self) -> bool {
        if self.cancelled_by_roll && !self.is_detached {
            return self.fade_out_progress >= 0.999;
        }
        self.elapsed_sec >= self.duration_sec - 1e-5
    }
}

/// Manages monotonic `cast_id` allocation and active `ActionTimeline` instances.
#[derive(Debug, Clone)]
pub struct ActionTimelineTracker {
    next_cast_id: u64,
    active: Vec<ActionTimeline>,
}

impl Default for ActionTimelineTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ActionTimelineTracker {
    pub fn new() -> Self {
        Self {
            next_cast_id: 1,
            active: Vec::new(),
        }
    }

    pub fn alloc_cast_id(&mut self) -> u64 {
        let id = self.next_cast_id;
        self.next_cast_id = self.next_cast_id.saturating_add(1);
        id
    }

    pub fn spawn(&mut self, skill_id: u32, duration_sec: f32, is_detached: bool) -> ActionTimeline {
        let id = self.alloc_cast_id();
        let tl = ActionTimeline::new(id, skill_id, duration_sec, is_detached);
        self.active.push(tl.clone());
        tl
    }

    pub fn active_timelines(&self) -> &[ActionTimeline] {
        &self.active
    }

    pub fn step_all(&mut self, dt_sec: f32) {
        for tl in &mut self.active {
            tl.step(dt_sec);
        }
        self.active.retain(|tl| !tl.is_expired());
    }

    pub fn notify_roll_all(&mut self) -> usize {
        let mut count = 0usize;
        for tl in &mut self.active {
            if tl.notify_roll() {
                count += 1;
            }
        }
        count
    }

    pub fn sync_external_anim_all(&mut self, live_anim_id: i32, live_anim_time_sec: f32) -> usize {
        let mut count = 0usize;
        for tl in &mut self.active {
            if tl.sync_external_anim(live_anim_id, live_anim_time_sec).is_some() {
                count += 1;
            }
        }
        count
    }

    pub fn clear(&mut self) {
        self.active.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_advances_elapsed_sec_and_30fps_frames_with_dt_clamp() {
        let mut tl = ActionTimeline::new(1, 7480, 2.0, false);
        let df = tl.step(1.0 / 30.0);
        assert!((df - 1.0).abs() < 1e-4);
        assert!((tl.elapsed_sec - (1.0 / 30.0)).abs() < 1e-5);
        assert!((tl.frame_30fps - 1.0).abs() < 1e-4);
        assert!(!tl.is_expired());

        // Negative dt is clamped to 0.0
        assert_eq!(tl.step(-0.5), 0.0);
        assert!((tl.frame_30fps - 1.0).abs() < 1e-4);

        // Large dt spike (> 0.1s) is clamped to 0.1s (3.0 frames at 30fps)
        let df_spike = tl.step(0.5);
        assert!((df_spike - 3.0).abs() < 1e-4);
        assert!((tl.frame_30fps - 4.0).abs() < 1e-4);
    }

    #[test]
    fn attached_timeline_fades_out_over_140ms_on_roll_and_expires() {
        let mut tl = ActionTimeline::new(7, 7480, 3.0, false);
        tl.step(0.1);
        assert!(tl.in_frame_window(2.0, 5.0));

        assert!(tl.notify_roll(), "first roll notify on attached skill must trigger");
        assert!(!tl.notify_roll(), "duplicate roll notify must be idempotent");
        assert!(tl.cancelled_by_roll);
        // Once cancelled by roll, active hit/trigger windows are closed for attached skills
        assert!(!tl.in_frame_window(2.0, 5.0));

        // Halfway through 140ms fade (0.07s -> progress = 0.5, alpha = 0.5)
        tl.step(0.07);
        assert!((tl.fade_out_progress - 0.5).abs() < 1e-3);
        assert!((tl.opacity_alpha() - 0.5).abs() < 1e-3);
        assert!(!tl.is_expired());

        // Complete remaining 0.07s fade -> progress = 1.0, alpha = 0.0, expired = true
        tl.step(0.08);
        assert!((tl.fade_out_progress - 1.0).abs() < 1e-4);
        assert!((tl.opacity_alpha() - 0.0).abs() < 1e-4);
        assert!(tl.is_expired());
    }

    #[test]
    fn detached_timeline_is_immune_to_roll_and_runs_to_full_duration() {
        let mut tl = ActionTimeline::new(2, 7486, 0.5, true);
        tl.step(0.1);
        assert!(!tl.notify_roll(), "detached projectile must ignore player roll");
        assert!(!tl.cancelled_by_roll);
        assert_eq!(tl.fade_out_progress, 0.0);
        assert_eq!(tl.opacity_alpha(), 1.0);
        assert!(tl.in_frame_window(2.0, 4.0));

        // Step across 0.5s total duration (5 steps of 0.1s)
        for _ in 0..4 {
            tl.step(0.1);
        }
        assert!(tl.is_expired());
    }

    #[test]
    fn external_anim_time_hook_aligns_bound_timeline_and_rejects_mismatch() {
        let mut tl = ActionTimeline::new(3, 7487, 2.0, false).with_bound_anim(29030000);
        tl.step(1.0 / 30.0); // frame 1.0

        // Mismatched anim_id -> ignored
        assert_eq!(tl.sync_external_anim(27110, 0.5), None);
        assert!((tl.frame_30fps - 1.0).abs() < 1e-4);

        // Matching anim_id -> aligns elapsed_sec to 0.4s (12.0 frames at 30fps), delta = +11.0 frames
        let delta = tl.sync_external_anim(29030000, 0.4).expect("should sync bound anim");
        assert!((delta - 11.0).abs() < 1e-4);
        assert!((tl.elapsed_sec - 0.4).abs() < 1e-5);
        assert!((tl.frame_30fps - 12.0).abs() < 1e-4);
        assert_eq!(tl.last_synced_anim_time, Some(0.4));

        // Invalid NaN/negative time -> ignored
        assert_eq!(tl.sync_external_anim(29030000, -1.0), None);
        assert_eq!(tl.sync_external_anim(29030000, f32::NAN), None);

        // Roll-cancelled timeline ignores further anim sync
        tl.notify_roll();
        assert_eq!(tl.sync_external_anim(29030000, 0.8), None);
    }

    #[test]
    fn tracker_allocates_monotonic_ids_and_manages_lifecycle() {
        let mut tracker = ActionTimelineTracker::new();
        let t1 = tracker.spawn(7480, 1.5, false);
        let t2 = tracker.spawn(7486, 0.4, true);
        assert_eq!(t1.cast_id, 1);
        assert_eq!(t2.cast_id, 2);
        assert_eq!(tracker.active_timelines().len(), 2);

        // Roll interrupts only attached t1 (count == 1)
        assert_eq!(tracker.notify_roll_all(), 1);
        tracker.step_all(0.08);
        tracker.step_all(0.08);
        // t1 faded out (0.16s > 0.14s), only detached t2 remains!
        assert_eq!(tracker.active_timelines().len(), 1);
        assert_eq!(tracker.active_timelines()[0].cast_id, 2);
    }
}
