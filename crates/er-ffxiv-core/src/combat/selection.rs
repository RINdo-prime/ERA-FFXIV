//! Gate b: Pure Rust MMO cursor left-click ray picking & `Tab` / `Shift+Tab` smart target cycling.
//!
//! - Zero hooks, zero raw pointers (`TargetHandleKey` value types only).
//! - Strictly consumes `world_scan::ScannedTarget` slices (already filtered by
//!   `world_scan::passes_target_safety_filter`, guaranteeing 0% selection of friendly NPCs like
//!   Merchant Kale, Torrent, Spirit Ashes, ghosts, or dead corpses).

use glam::{Mat4, Vec3};

use crate::combat::target::TargetHandleKey;
use crate::combat::world_scan::ScannedTarget;
use crate::game_state::{project_world_to_screen, CameraRayBasis};

/// Maximum camera-to-target ray distance (meters) for MMO cursor left-click enemy picking
/// (sized for `5.0x` bird's-eye camera where the camera sits ~20m behind the player).
pub const MAX_CLICK_PICK_DIST_M: f32 = 68.0;
/// Maximum world distance (meters) for on-screen `Tab` / `Shift+Tab` target cycling.
pub const MAX_TAB_CYCLE_DIST_M: f32 = 45.0;
/// Fallback proximity radius (meters) when no hostile enemies are currently inside the camera frustum.
pub const TAB_OFFSCREEN_FALLBACK_DIST_M: f32 = 20.0;
/// Screen-space fallback tolerance (pixels) around an enemy's projected torso when ray misses thin limbs.
pub const CLICK_SCREEN_FALLBACK_PX: f32 = 26.0;

/// Unproject screen pixel `(mouse_x, mouse_y)` in `[0..viewport_w, 0..viewport_h]` into a world-space
/// ray `(origin, normalized_dir)` matching `game_state::project_world_to_screen` & `CameraRayBasis`.
pub fn unproject_screen_ray(
    mouse_x: f32,
    mouse_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    ray_basis: &CameraRayBasis,
) -> (Vec3, Vec3) {
    let w = viewport_w.max(1.0);
    let h = viewport_h.max(1.0);
    let ndc_x = (mouse_x / w) * 2.0 - 1.0;
    let ndc_y = 1.0 - (mouse_y / h) * 2.0;
    let dir = (ray_basis.view_fwd + ray_basis.right_tan_x * ndc_x + ray_basis.up_tan_y * ndc_y)
        .normalize_or_zero();
    let dir = if dir.length_squared() < 1e-6 {
        ray_basis.view_fwd.normalize_or_zero()
    } else {
        dir
    };
    (ray_basis.cam_pos, dir)
}

/// Shortest Euclidean distance and ray parameter `t >= 0` between ray `P(t) = ray_origin + ray_dir * t`
/// and finite 3D line segment `[seg_a, seg_b]`.
pub fn ray_to_segment_distance(
    ray_origin: Vec3,
    ray_dir: Vec3,
    seg_a: Vec3,
    seg_b: Vec3,
) -> (f32, f32) {
    let u = ray_dir;
    let v = seg_b - seg_a;
    let w0 = ray_origin - seg_a;

    let a = u.dot(u).max(1e-8);
    let b = u.dot(v);
    let c = v.dot(v);
    let d = u.dot(w0);
    let e = v.dot(w0);

    // Degenerate point-like segment fallback
    if c < 1e-8 {
        let t_ray = (-d / a).max(0.0);
        let p_ray = ray_origin + u * t_ray;
        return (p_ray.distance(seg_a), t_ray);
    }

    let denom = a * c - b * b;
    let mut s_d = denom;
    let mut t_d = denom;
    let (mut s_n, mut t_n);

    if denom < 1e-6 {
        // Nearly parallel: clamp ray start or project endpoints
        s_n = 0.0;
        s_d = 1.0;
        t_n = e;
        t_d = c;
    } else {
        s_n = b * e - c * d;
        t_n = a * e - b * d;
        if s_n < 0.0 {
            s_n = 0.0;
            t_n = e;
            t_d = c;
        }
    }

    if t_n < 0.0 {
        t_n = 0.0;
        if -d < 0.0 {
            s_n = 0.0;
        } else {
            s_n = -d;
            s_d = a;
        }
    } else if t_n > t_d {
        t_n = t_d;
        if (-d + b) < 0.0 {
            s_n = 0.0;
        } else {
            s_n = -d + b;
            s_d = a;
        }
    }

    let sc = if s_n.abs() < 1e-7 { 0.0 } else { (s_n / s_d).max(0.0) };
    let tc = if t_n.abs() < 1e-7 {
        0.0
    } else {
        (t_n / t_d).clamp(0.0, 1.0)
    };

    let p_ray = ray_origin + u * sc;
    let p_seg = seg_a + v * tc;
    (p_ray.distance(p_seg), sc)
}

/// Result of unified MMO 3D world left-click ray picking across hostile enemies and friendly allies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldPickResult {
    Hostile(TargetHandleKey),
    Friendly(TargetHandleKey),
}

/// Pick the front-most valid hostile enemy or friendly party ally under the MMO cursor `(mouse_x, mouse_y)`.
///
/// Arbitrates hostile `candidates` and friendly `allies` in one pass by smallest 3D ray hit distance `ray_t`
/// (with screen-space torso fallback only when neither set achieves a direct 3D capsule hit).
#[allow(clippy::too_many_arguments)]
pub fn pick_target_or_ally_by_screen_ray(
    mouse_x: f32,
    mouse_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    vp: &Mat4,
    ray_basis: &CameraRayBasis,
    candidates: &[ScannedTarget],
    allies: &[ScannedTarget],
    max_pick_dist: f32,
) -> Option<WorldPickResult> {
    if (candidates.is_empty() && allies.is_empty()) || viewport_w <= 1.0 || viewport_h <= 1.0 {
        return None;
    }

    let (ray_origin, ray_dir) =
        unproject_screen_ray(mouse_x, mouse_y, viewport_w, viewport_h, ray_basis);

    let mut best_direct: Option<(f32, f32, WorldPickResult)> = None;
    let mut best_fallback: Option<(f32, f32, WorldPickResult)> = None;

    let all_tagged = candidates
        .iter()
        .map(|c| (WorldPickResult::Hostile(c.handle), c))
        .chain(allies.iter().map(|a| (WorldPickResult::Friendly(a.handle), a)));

    for (tagged, c) in all_tagged {
        if !c.handle.is_valid() || c.hp <= 0 {
            continue;
        }
        let r_pick = (c.radius * 1.35).clamp(0.48, 4.8);
        let h_eff = c.height.clamp(0.6, 15.0);
        let seg_a = c.pos + Vec3::Y * (r_pick * 0.45).min(h_eff * 0.35);
        let seg_b = c.pos + Vec3::Y * (h_eff + 0.20);

        let (dist, ray_t) = ray_to_segment_distance(ray_origin, ray_dir, seg_a, seg_b);
        if ray_t > 0.05 && ray_t <= max_pick_dist && dist <= r_pick {
            let better = match best_direct {
                None => true,
                Some((best_t, best_d, _)) => {
                    ray_t + 0.15 < best_t || ((ray_t - best_t).abs() <= 0.15 && dist < best_d)
                }
            };
            if better {
                best_direct = Some((ray_t, dist, tagged));
            }
            continue;
        }

        // Restrained screen-space fallback for slim limbs at medium range
        if best_direct.is_none() {
            let center = c.center_pos();
            let world_dist = center.distance(ray_origin);
            if world_dist <= max_pick_dist {
                if let Some([sx, sy, _]) =
                    project_world_to_screen(vp, center, viewport_w, viewport_h)
                {
                    let dx = sx - mouse_x;
                    let dy = sy - mouse_y;
                    let px_dist = (dx * dx + dy * dy).sqrt();
                    if px_dist <= CLICK_SCREEN_FALLBACK_PX {
                        let better = match best_fallback {
                            None => true,
                            Some((best_px, best_t, _)) => {
                                px_dist + 2.0 < best_px
                                    || ((px_dist - best_px).abs() <= 2.0 && world_dist < best_t)
                            }
                        };
                        if better {
                            best_fallback = Some((px_dist, world_dist, tagged));
                        }
                    }
                }
            }
        }
    }

    best_direct
        .map(|(_, _, r)| r)
        .or_else(|| best_fallback.map(|(_, _, r)| r))
}

/// Pick the front-most valid hostile target under the MMO cursor `(mouse_x, mouse_y)`.
///
/// 1. Tests exact 3D ray vs vertical capsule intersection (preferring smallest ray `t` so foreground
///    enemies always win over enemies behind them).
/// 2. If no direct capsule hit occurs, applies a restrained `CLICK_SCREEN_FALLBACK_PX` screen-space
///    tolerance around projected torso centers so thin limbs remain clickable, while clicking empty
///    ground cleanly returns `None`.
pub fn pick_target_by_screen_ray(
    mouse_x: f32,
    mouse_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    vp: &Mat4,
    ray_basis: &CameraRayBasis,
    candidates: &[ScannedTarget],
    max_pick_dist: f32,
) -> Option<TargetHandleKey> {
    match pick_target_or_ally_by_screen_ray(
        mouse_x,
        mouse_y,
        viewport_w,
        viewport_h,
        vp,
        ray_basis,
        candidates,
        &[],
        max_pick_dist,
    ) {
        Some(WorldPickResult::Hostile(h)) => Some(h),
        _ => None,
    }
}

/// Smart FFXIV-style `Tab` (forward) / `Shift+Tab` (reverse) hostile target cycling.
///
/// - Ranks on-screen enemies within `max_tab_dist` by combined distance and angular closeness to
///   screen center (`score = dist * (1.0 + 1.25 * center_offset_norm)`).
/// - Falls back to nearby enemies within `TAB_OFFSCREEN_FALLBACK_DIST_M` if none are in front of
///   the camera, ensuring `Tab` remains responsive during sudden flank ambushes.
/// - Returns `TargetHandleKey::EMPTY` if no valid hostile enemies exist.
pub fn cycle_tab_target(
    current_handle: TargetHandleKey,
    reverse: bool,
    player_pos: Vec3,
    vp: &Mat4,
    viewport_w: f32,
    viewport_h: f32,
    candidates: &[ScannedTarget],
    max_tab_dist: f32,
) -> TargetHandleKey {
    if candidates.is_empty() || viewport_w <= 1.0 || viewport_h <= 1.0 {
        return TargetHandleKey::EMPTY;
    }

    let half_w = viewport_w * 0.5;
    let half_h = viewport_h * 0.5;

    let mut ranked: Vec<(f32, u32, TargetHandleKey)> = Vec::with_capacity(candidates.len());

    for c in candidates {
        if !c.handle.is_valid() || c.hp <= 0 {
            continue;
        }
        let dist = c.pos.distance(player_pos);
        if dist > max_tab_dist {
            continue;
        }
        if let Some([sx, sy, _]) =
            project_world_to_screen(vp, c.center_pos(), viewport_w, viewport_h)
        {
            let nx = (sx - half_w) / half_w.max(1.0);
            let ny = (sy - half_h) / half_h.max(1.0);
            // Accept targets inside viewport with small 5% edge forgiveness
            if nx.abs() <= 1.05 && ny.abs() <= 1.05 {
                let center_norm = (nx * nx + ny * ny).sqrt();
                let score = dist * (1.0 + 1.25 * center_norm);
                ranked.push((score, c.handle.selector_raw, c.handle));
            }
        }
    }

    // Fallback when no hostile enemy is currently inside the camera frustum: pick nearest nearby foe.
    if ranked.is_empty() {
        for c in candidates {
            if !c.handle.is_valid() || c.hp <= 0 {
                continue;
            }
            let dist = c.pos.distance(player_pos);
            if dist <= TAB_OFFSCREEN_FALLBACK_DIST_M.min(max_tab_dist) {
                ranked.push((dist, c.handle.selector_raw, c.handle));
            }
        }
    }

    if ranked.is_empty() {
        return TargetHandleKey::EMPTY;
    }

    ranked.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });

    let len = ranked.len();
    if let Some(pos) = ranked.iter().position(|&(_, _, h)| h == current_handle) {
        let next_idx = if reverse {
            (pos + len - 1) % len
        } else {
            (pos + 1) % len
        };
        ranked[next_idx].2
    } else if reverse {
        ranked[len - 1].2
    } else {
        ranked[0].2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_state::{build_view_proj_and_ray_basis, CameraSnapshot};

    fn test_camera() -> (Mat4, CameraRayBasis) {
        // Elden Ring det=+1 camera at (0, 2, -6) looking along +Z toward origin/enemies
        let cam = CameraSnapshot {
            right: Vec3::X,
            up: Vec3::Y,
            forward: Vec3::Z,
            pos: Vec3::new(0.0, 2.0, -6.0),
            fov: 0.85,
            aspect: 16.0 / 9.0,
            near: 0.05,
            far: 1000.0,
            camera_mask: 0,
            det: 1.0,
            player_fwd_dot: 6.0,
        };
        build_view_proj_and_ray_basis(&cam, false, false)
    }

    fn mk_target(id: u32, pos: Vec3, radius: f32, height: f32) -> ScannedTarget {
        ScannedTarget {
            handle: TargetHandleKey {
                selector_raw: 0x1010_0000 | id,
                block_id_raw: 100,
            },
            pos,
            radius,
            height,
            hp: 500,
            is_locked: false,
        }
    }

    #[test]
    fn screen_ray_unproject_roundtrips_with_project_world_to_screen() {
        let (vp, basis) = test_camera();
        let (vw, vh) = (1920.0, 1080.0);
        for world in [
            Vec3::new(0.0, 2.0, 4.0),
            Vec3::new(3.5, 1.2, 8.0),
            Vec3::new(-4.0, 3.8, 12.0),
        ] {
            let [sx, sy, _] = project_world_to_screen(&vp, world, vw, vh).unwrap();
            let (origin, dir) = unproject_screen_ray(sx, sy, vw, vh, &basis);
            let t = (world - origin).dot(dir);
            assert!(t > 0.0);
            let reconstructed = origin + dir * t;
            assert!(
                reconstructed.distance(world) < 1e-3,
                "expected {world:?}, got {reconstructed:?}"
            );
        }
    }

    #[test]
    fn screen_ray_picker_hits_frontmost_enemy_and_returns_none_on_empty_ground() {
        let (vp, basis) = test_camera();
        let (vw, vh) = (1920.0, 1080.0);

        let front = mk_target(1, Vec3::new(0.0, 0.0, 4.0), 0.5, 1.8);
        let back = mk_target(2, Vec3::new(0.0, 0.0, 12.0), 0.5, 1.8);
        let side = mk_target(3, Vec3::new(4.5, 0.0, 6.0), 0.5, 1.8);
        let targets = [back, side, front];

        // Click directly on front enemy's torso -> front wins over occluded back enemy
        let [fx, fy, _] = project_world_to_screen(&vp, front.center_pos(), vw, vh).unwrap();
        let picked = pick_target_by_screen_ray(
            fx,
            fy,
            vw,
            vh,
            &vp,
            &basis,
            &targets,
            MAX_CLICK_PICK_DIST_M,
        );
        assert_eq!(picked, Some(front.handle));

        // Click directly on side enemy -> side wins
        let [sx, sy, _] = project_world_to_screen(&vp, side.center_pos(), vw, vh).unwrap();
        let picked_side = pick_target_by_screen_ray(
            sx,
            sy,
            vw,
            vh,
            &vp,
            &basis,
            &targets,
            MAX_CLICK_PICK_DIST_M,
        );
        assert_eq!(picked_side, Some(side.handle));

        // Click empty sky/ground in upper-left corner -> None (clears soft selection)
        let missed = pick_target_by_screen_ray(
            80.0,
            80.0,
            vw,
            vh,
            &vp,
            &basis,
            &targets,
            MAX_CLICK_PICK_DIST_M,
        );
        assert_eq!(missed, None);
    }

    #[test]
    fn tab_cycling_orders_by_center_and_distance_supports_reverse_and_dead_recovery() {
        let (vp, _basis) = test_camera();
        let (vw, vh) = (1920.0, 1080.0);
        let player_pos = Vec3::new(0.0, 0.0, 0.0);

        let near_center = mk_target(10, Vec3::new(0.0, 0.0, 5.0), 0.5, 1.8);
        let mid_right = mk_target(20, Vec3::new(3.5, 0.0, 7.0), 0.5, 1.8);
        let far_center = mk_target(30, Vec3::new(-0.5, 0.0, 16.0), 0.5, 1.8);
        let behind_cam = mk_target(40, Vec3::new(0.0, 0.0, -12.0), 0.5, 1.8);
        let mut dead_close = mk_target(50, Vec3::new(0.0, 0.0, 2.0), 0.5, 1.8);
        dead_close.hp = 0;

        let targets = [far_center, behind_cam, dead_close, mid_right, near_center];

        // First Tab from empty picks nearest centered live on-screen enemy (10)
        let t1 = cycle_tab_target(
            TargetHandleKey::EMPTY,
            false,
            player_pos,
            &vp,
            vw,
            vh,
            &targets,
            MAX_TAB_CYCLE_DIST_M,
        );
        assert_eq!(t1, near_center.handle);

        // Next Tab -> mid_right (20), then far_center (30), then wraps back to near_center (10)
        let t2 = cycle_tab_target(t1, false, player_pos, &vp, vw, vh, &targets, MAX_TAB_CYCLE_DIST_M);
        assert_eq!(t2, mid_right.handle);
        let t3 = cycle_tab_target(t2, false, player_pos, &vp, vw, vh, &targets, MAX_TAB_CYCLE_DIST_M);
        assert_eq!(t3, far_center.handle);
        let t4 = cycle_tab_target(t3, false, player_pos, &vp, vw, vh, &targets, MAX_TAB_CYCLE_DIST_M);
        assert_eq!(t4, near_center.handle);

        // Shift+Tab reverses: near_center (10) -> far_center (30) -> mid_right (20)
        let r1 = cycle_tab_target(t4, true, player_pos, &vp, vw, vh, &targets, MAX_TAB_CYCLE_DIST_M);
        assert_eq!(r1, far_center.handle);
        let r2 = cycle_tab_target(r1, true, player_pos, &vp, vw, vh, &targets, MAX_TAB_CYCLE_DIST_M);
        assert_eq!(r2, mid_right.handle);

        // If current target died/vanished from candidates, Tab cleanly jumps to best live target
        let alive_only = [far_center, mid_right];
        let recovered = cycle_tab_target(
            near_center.handle,
            false,
            player_pos,
            &vp,
            vw,
            vh,
            &alive_only,
            MAX_TAB_CYCLE_DIST_M,
        );
        assert_eq!(recovered, mid_right.handle);

        // If ONLY behind-camera enemy exists within fallback range, Tab still rescues player
        let behind_only = [behind_cam];
        let rescue = cycle_tab_target(
            TargetHandleKey::EMPTY,
            false,
            player_pos,
            &vp,
            vw,
            vh,
            &behind_only,
            MAX_TAB_CYCLE_DIST_M,
        );
        assert_eq!(rescue, behind_cam.handle);
    }

    #[test]
    fn world_ray_pick_arbitrates_nearest_ray_t_between_hostile_and_ally_and_clears_on_empty() {
        let (vp, basis) = test_camera();
        let (vw, vh) = (1920.0, 1080.0);

        // Ally at z=5.0m directly in front of enemy at z=9.0m -> nearest ray_t picks Friendly
        let near_ally = mk_target(101, Vec3::new(0.0, 0.0, 5.0), 0.45, 1.8);
        let far_enemy = mk_target(202, Vec3::new(0.0, 0.0, 9.0), 0.55, 2.0);
        let [sx, sy, _] = project_world_to_screen(&vp, near_ally.center_pos(), vw, vh).unwrap();
        assert_eq!(
            pick_target_or_ally_by_screen_ray(
                sx,
                sy,
                vw,
                vh,
                &vp,
                &basis,
                &[far_enemy],
                &[near_ally],
                MAX_CLICK_PICK_DIST_M,
            ),
            Some(WorldPickResult::Friendly(near_ally.handle))
        );

        // Enemy at z=4.5m in front of ally at z=9.0m -> nearest ray_t picks Hostile
        let near_enemy = mk_target(203, Vec3::new(0.0, 0.0, 4.5), 0.55, 2.0);
        let far_ally = mk_target(104, Vec3::new(0.0, 0.0, 9.0), 0.45, 1.8);
        let [ex, ey, _] = project_world_to_screen(&vp, near_enemy.center_pos(), vw, vh).unwrap();
        assert_eq!(
            pick_target_or_ally_by_screen_ray(
                ex,
                ey,
                vw,
                vh,
                &vp,
                &basis,
                &[near_enemy],
                &[far_ally],
                MAX_CLICK_PICK_DIST_M,
            ),
            Some(WorldPickResult::Hostile(near_enemy.handle))
        );

        // Clicking empty space returns None so caller clears both soft target and ally selection
        assert_eq!(
            pick_target_or_ally_by_screen_ray(
                64.0,
                64.0,
                vw,
                vh,
                &vp,
                &basis,
                &[near_enemy],
                &[near_ally],
                MAX_CLICK_PICK_DIST_M,
            ),
            None
        );
    }
}
