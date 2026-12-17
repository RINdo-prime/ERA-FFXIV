//! Frame-stamped camera rays serviced on the existing simulation-thread barrier.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use glam::Vec3;
use parking_lot::Mutex;

use crate::avfx::renderer::AvfxDecalDraw;
use crate::plugin::GroundTargetPreview;

use super::selection::MAX_CLICK_PICK_DIST_M;

const MAX_SAMPLE_AGE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
pub(crate) struct GroundRay {
    pub origin: Vec3,
    pub direction: Vec3,
    pub player: Vec3,
    frame: u64,
    submitted: Instant,
    epoch: u64,
}

impl GroundRay {
    fn accepts(self, old: Self, point: Vec3) -> bool {
        let delta = point - self.origin;
        self.epoch == old.epoch
            && self.frame.wrapping_sub(old.frame) <= 6
            && self.submitted.saturating_duration_since(old.submitted) <= MAX_SAMPLE_AGE
            && self.origin.distance_squared(old.origin) <= 0.09
            && delta.dot(self.direction) >= 0.0
            && delta.cross(self.direction).length_squared() <= 0.18 * 0.18
    }

    pub fn cast(self, mut raycast: impl FnMut(Vec3, Vec3) -> Option<Vec3>) -> Option<Vec3> {
        let hit = raycast(self.origin, self.direction * MAX_CLICK_PICK_DIST_M)?;
        let along = (hit - self.origin).dot(self.direction);
        if !hit.is_finite() || !(0.0..=MAX_CLICK_PICK_DIST_M + 0.1).contains(&along) {
            return None;
        }
        // The native helper returns a point only. A short downward re-hit verifies
        // that this point lies on a supporting surface, including sloped terrain.
        let support = raycast(hit + Vec3::Y * 0.25, Vec3::NEG_Y * 0.5)?;
        (support.distance_squared(hit) <= 0.12 * 0.12).then_some(support)
    }
}

struct Probe {
    epoch: u64,
    request: Option<GroundRay>,
    result: Option<(GroundRay, Vec3)>,
}

static PROBE: Mutex<Probe> = Mutex::new(Probe { epoch: 0, request: None, result: None });
static PENDING: AtomicBool = AtomicBool::new(false);

pub(crate) fn sample(origin: Vec3, direction: Vec3, player: Vec3, frame: u64) -> Option<Vec3> {
    let mut probe = PROBE.lock();
    let request = GroundRay {
        origin,
        direction: direction.try_normalize()?,
        player,
        frame,
        submitted: Instant::now(),
        epoch: probe.epoch,
    };
    if !origin.is_finite() || !player.is_finite() {
        return None;
    }
    probe.request = Some(request);
    PENDING.store(true, Ordering::Release);
    probe.result.filter(|(old, point)| request.accepts(*old, *point)).map(|(_, p)| p)
}

pub(crate) fn clear() {
    let mut probe = PROBE.lock();
    probe.epoch = probe.epoch.wrapping_add(1);
    probe.request = None;
    probe.result = None;
    PENDING.store(false, Ordering::Release);
}

pub(crate) fn step(raycast: impl FnOnce(GroundRay) -> Option<Vec3>) {
    if !PENDING.swap(false, Ordering::AcqRel) {
        return;
    }
    let Some(request) = PROBE.lock().request.take() else { return };
    let result = (request.submitted.elapsed() <= MAX_SAMPLE_AGE)
        .then(|| raycast(request))
        .flatten();
    let mut probe = PROBE.lock();
    if probe.epoch == request.epoch {
        probe.result = result.map(|point| (request, point));
    }
}

pub(crate) fn preview_decal(aim: GroundTargetPreview) -> Option<AvfxDecalDraw> {
    let mut decal = AvfxDecalDraw::enemy_telegraph(aim.point?, aim.radius, 0.0, false);
    let (fill, rim) = if aim.in_range {
        ([0.12, 0.46, 0.76, 0.33], [0.48, 0.86, 1.0, 0.96])
    } else {
        ([0.52, 0.10, 0.12, 0.28], [1.0, 0.23, 0.26, 0.86])
    };
    decal.telegraph_colors[0] = fill;
    decal.telegraph_colors[1] = rim;
    Some(decal)
}

pub(crate) fn draw_preview_hint(ui: &imgui::Ui, aim: GroundTargetPreview, with_cursor: bool) {
    let controls = if with_cursor {
        "移动鼠标选点 · 左键或再次按极限技确认 · Esc／翻滚取消"
    } else {
        "移动镜头选点 · 再次按极限技确认 · Esc／翻滚取消"
    };
    let status = if aim.in_range {
        "极限技落点可用".to_string()
    } else if aim.point.is_some() {
        format!("超出 {:.0} 米施放范围", aim.range)
    } else if with_cursor {
        "将指针移到有效地面".to_string()
    } else {
        "将准星移到有效地面".to_string()
    };
    let label = format!("{status} · 半径 {:.0} 米", aim.radius);
    let [w, h] = ui.io().display_size;
    let draw = ui.get_background_draw_list();
    for (index, line) in [label.as_str(), controls].into_iter().enumerate() {
        let [tw, th] = ui.calc_text_size(line);
        crate::hud::draw_shadowed_text(
            &draw, [(w - tw) * 0.5, h * 0.62 + index as f32 * (th + 5.0)],
            [0.91, 0.96, 1.00, 1.00], line,
        );
    }
    if !with_cursor {
        let (x, y) = (w * 0.5, h * 0.5);
        let color = if aim.in_range { [0.48, 0.86, 1.0, 1.0] } else { [1.0, 0.39, 0.42, 1.0] };
        draw.add_line([x - 6.0, y], [x + 6.0, y], color).build();
        draw.add_line([x, y - 6.0], [x, y + 6.0], color).build();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ray(direction: Vec3) -> GroundRay {
        GroundRay {
            origin: Vec3::new(0.0, 10.0, -15.0),
            direction: direction.normalize(),
            player: Vec3::ZERO,
            frame: 20,
            submitted: Instant::now(),
            epoch: 4,
        }
    }

    #[test]
    fn ground_aim_uses_the_collision_height_and_requires_downward_support() {
        let ground = Vec3::new(0.0, 3.0, 25.0);
        let ray = ray(ground - Vec3::new(0.0, 10.0, -15.0));
        let result = ray.cast(|origin, delta| {
            if origin == ray.origin {
                assert!((delta.length() - MAX_CLICK_PICK_DIST_M).abs() < 1e-3);
                Some(ground)
            } else {
                assert_eq!(origin, ground + Vec3::Y * 0.25);
                assert_eq!(delta, Vec3::NEG_Y * 0.5);
                Some(ground)
            }
        });
        assert_eq!(result, Some(ground));
        assert_eq!(ray.cast(|origin, _| (origin == ray.origin).then_some(ground)), None);
        assert_eq!(ray.cast(|_, _| None), None);
    }

    #[test]
    fn ground_aim_rejects_stale_frames_cancelled_epochs_and_changed_rays() {
        let old = ray(Vec3::Z);
        let point = old.origin + Vec3::Z * 30.0;
        let current = GroundRay { frame: 21, ..old };
        assert!(current.accepts(old, point));
        assert!(!GroundRay { frame: 27, ..old }.accepts(old, point));
        assert!(!GroundRay { epoch: 5, ..current }.accepts(old, point));
        assert!(!GroundRay { submitted: old.submitted + MAX_SAMPLE_AGE + Duration::from_millis(1), ..current }
            .accepts(old, point));
        let moved = GroundRay { direction: (Vec3::Z + Vec3::X * 0.04).normalize(), ..current };
        assert!(!moved.accepts(old, point));
    }
}
