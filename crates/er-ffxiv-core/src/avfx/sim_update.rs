//! AVFX per-frame simulation stepping: pending TMB triggers, emitter & child-emitter
//! spawning, particle lifecycle, gravity, Powder (`Smpl`), and Polyline (`PrVT=6`) trail sampling.
//!
//! Pure structural submodule of [`super`] (`sim.rs`); preserves identical simulation math.

use super::*;

impl AvfxPlayer {
    pub fn update(&mut self, dt_sec: f32, player_pos: Vec3, player_fwd: Vec3) {
        if !dt_sec.is_finite() {
            return;
        }
        // The overlay supplies at most 250 ms. Split free-running clocks so
        // short hitches neither discard elapsed time nor skip emission windows.
        let dt_sec = dt_sec.clamp(0.0, 0.25);
        // Keep normal 30/60/120 Hz sample boundaries intact. Only catch up
        // when an update covers more than one authored 30 Hz frame.
        let steps = if dt_sec > 1.0 / TIMELINE_FPS {
            (dt_sec * 60.0).ceil() as usize
        } else {
            1
        };
        let step = dt_sec / steps as f32;

        let fwd = Vec3::new(player_fwd.x, 0.0, player_fwd.z).normalize_or_zero();
        let fwd = if fwd.length_squared() < 1e-4 { Vec3::Z } else { fwd };

        let live_skel = self
            .live_skeleton
            .filter(|s| s.valid)
            .unwrap_or_else(|| PlayerSkeletonSnapshot::from_root_pose(player_pos, fwd));

        let mut rng_seed = self.next_seed;
        let gscale = self.global_scale.clamp(0.2, 3.0);
        for index in 0..steps {
            // HKB has already provided the final timestamp. Consume that
            // sample exactly once, without advancing it again on substeps.
            let final_step = index + 1 == steps;
            self.step_pending_triggers(step, player_pos, fwd, live_skel, final_step);
            for eff in &mut self.effects {
                let synced = eff.synced_dt_frames.is_some();
                if synced && !final_step {
                    continue;
                }
                let dt = if synced { dt_sec } else { step };
                Self::step_active_effect(eff, dt, gscale, &live_skel, &mut rng_seed);
            }
            self.retain_active_effects();
        }
        self.next_seed = rng_seed;
    }

    fn step_pending_triggers(
        &mut self,
        dt_sec: f32,
        player_pos: Vec3,
        fwd: Vec3,
        live_skel: PlayerSkeletonSnapshot,
        final_step: bool,
    ) {
        // 1. Fire pending TMB triggers driven by unified ActionTimeline
        let mut new_effects = Vec::new();
        for cast in &mut self.casts {
            if cast.synced_this_frame && !final_step {
                continue;
            }
            if cast.awaiting_external_anim && !cast.timeline.cancelled_by_roll {
                cast.awaiting_elapsed_sec += dt_sec;
                if cast.awaiting_elapsed_sec < 0.60 {
                    continue;
                }
                // Safety fallback: if HKB did not start within 600ms, release AVFX so it never hangs.
                cast.awaiting_external_anim = false;
            }
            for pt in &mut cast.pending_triggers {
                if pt.fired {
                    continue;
                }
                let is_detached = pt
                    .trigger
                    .doc
                    .binders
                    .iter()
                    .any(is_true_projectile_binder);
                let is_target = pt.trigger.is_target_only();
                if cast.timeline.cancelled_by_roll && !is_detached {
                    pt.fired = true;
                    continue;
                }
                if cast.timeline.frame_30fps >= pt.fire_at_frame {
                    // In live hit-driven mode, suppress blind timer-driven `t0t` bursts (which would
                    // fire into empty air on whiffs). For projectile skills (`Enpi`), keep `pt.fired = false`
                    // so `detonate_projectile_at()` can still trigger the `t0t` burst when a long-range
                    // shot arrives AFTER `pt.fire_at_frame`!
                    if is_target && self.hit_driven_target_vfx && !cast.timed_target {
                        if !pt.is_projectile_skill {
                            pt.fired = true;
                        }
                        continue;
                    }
                    pt.fired = true;
                    // For detached projectiles:
                    // - Immediate frame-0 launches (`fire_at_frame <= 1.0`, e.g. `7506` dash beam)
                    //   preserve the cast-takeoff snapshot captured before any lunge/HKB wait.
                    // - Delayed releases (`fire_at_frame > 1.0`, e.g. `Enpi` at frame 15) snapshot
                    //   the live release-frame pose & skeleton (unless already roll-cancelled).
                    let use_pre_roll_snapshot = cast.world_locked_field
                        || cast.companion_source_bound
                        || is_target
                        || (is_detached && (cast.timeline.cancelled_by_roll || pt.fire_at_frame <= 1.0));
                    let origin = if use_pre_roll_snapshot {
                        pt.launch_origin
                    } else {
                        player_pos
                    };
                    let mut dir = if use_pre_roll_snapshot || cast.fixed_ground_heading {
                        pt.launch_forward
                    } else {
                        fwd
                    };
                    let skel_for_spawn = if use_pre_roll_snapshot {
                        pt.launch_skeleton
                    } else {
                        live_skel
                    };
                    // Refresh live 3D target destination for detached projectiles at exact launch frame!
                    let mut resolved_proj_goal = pt.projectile_goal_pos;
                    let mut resolved_proj_range = pt.projectile_range;
                    if is_detached && !cast.timed_target {
                        if let Some(tc) = self.live_target_center {
                            let start_est = origin + Vec3::Y * 1.28;
                            let delta_3d = tc - start_est;
                            let dist_3d = delta_3d.length();
                            if dist_3d > 0.25 {
                                if pt.trigger.native_spell {
                                    // Scripted spell travel interpolates all the way to the acquired target.
                                    resolved_proj_range = dist_3d;
                                    resolved_proj_goal = Some(tc);
                                } else {
                                    let clamped = dist_3d.clamp(1.0, self.projectile_range);
                                    resolved_proj_range = clamped;
                                    resolved_proj_goal = Some(start_est + (delta_3d / dist_3d) * clamped);
                                }
                                let xz = Vec3::new(delta_3d.x, 0.0, delta_3d.z).normalize_or_zero();
                                if xz.length_squared() > 1e-4 {
                                    dir = xz;
                                }
                            }
                        }
                    }
                    // Refresh target position from live locked target for melee `t0t` triggers so
                    // moving enemies receive impact VFX right at their live world coordinates.
                    let resolved_target_pos = if cast.timed_target {
                        pt.target_world_pos
                    } else if pt.trigger.native_spell {
                        self.live_target_pos.or(pt.target_world_pos)
                    } else if is_target {
                        if !pt.is_projectile_skill {
                            self.live_target_pos.or(pt.target_world_pos)
                        } else {
                            pt.target_world_pos.or(self.live_target_pos)
                        }
                    } else {
                        None
                    };
                    let resolved_target_h_scale = if !cast.timed_target && !pt.is_projectile_skill && self.live_target_pos.is_some() {
                        (self.live_target_height / 1.8).clamp(0.75, 2.2)
                    } else {
                        pt.target_height_scale
                    };
                    let mut spawned = Self::spawn_effect(
                        cast.timeline.cast_id,
                        cast.timeline.skill_id,
                        &pt.trigger,
                        origin,
                        dir,
                        skel_for_spawn,
                        pt.is_projectile_skill,
                        resolved_proj_range,
                        resolved_proj_goal,
                        resolved_target_pos,
                        resolved_target_h_scale,
                        cast.timeline.bound_anim_id,
                        pt.fire_at_frame / TIMELINE_FPS,
                        cast.preserve_raw_tmb_timing,
                        cast.hold_cast_loop,
                    );
                    spawned.world_locked_field = cast.world_locked_field;
                    if (cast.field_scale - 1.0).abs() > 1e-4 {
                        spawned.tmb_scale *= cast.field_scale;
                    }
                    let is_ground_origin_timed_target = cast.timed_target
                        && is_target
                        && spawned.doc.binders.first().is_some_and(|b| {
                            matches!(b.source_bind_point_type, 0 | 1) && b.source_bind_point_id == 0
                        });
                    if !cast.world_locked_field
                        && !is_detached
                        && (!is_target || is_ground_origin_timed_target)
                    {
                        spawned.revision_scale = Vec3::from(
                            spawned.doc.revision_scale.map(|axis| axis.unwrap_or(1.0)),
                        );
                    }
                    spawned.roll_immune = cast.roll_immune;
                    spawned.companion_source_bound = cast.companion_source_bound;
                    spawned.override_source_skeleton = cast.override_source_skeleton;
                    spawned.dynamic_endpoints = cast.dynamic_endpoints;
                    spawned.max_duration_sec = cast.max_duration_sec;
                    if cast.hold_cast_loop {
                        spawned.timeline.duration_sec = cast.max_duration_sec;
                    }
                    if cast.synced_this_frame {
                        if let Some(bound_id) = cast.timeline.bound_anim_id {
                            let local_t =
                                (cast.timeline.elapsed_sec - spawned.spawn_offset_sec).max(0.0);
                            if spawned.timeline.sync_external_anim(bound_id, local_t).is_some() {
                                spawned.synced_dt_frames = Some(0.0);
                            }
                        }
                    }
                    new_effects.push(spawned);
                }
            }
            if cast.synced_this_frame {
                cast.synced_this_frame = false;
            } else {
                let _ = cast.timeline.step(dt_sec);
            }
        }
        self.casts.retain(|c| {
            if c.synced_this_frame {
                return true;
            }
            let has_non_deferred_pending = c.pending_triggers.iter().any(|p| {
                if p.fired {
                    return false;
                }
                let is_target = p.trigger.is_target_only();
                !(is_target && p.is_projectile_skill && self.hit_driven_target_vfx && !c.timed_target)
            });
            has_non_deferred_pending
                || (!c.timeline.is_expired() && !c.timeline.cancelled_by_roll)
        });
        self.effects.extend(new_effects);
    }

    fn step_active_effect(
        eff: &mut ActiveAvfxEffect,
        dt_sec: f32,
        gscale: f32,
        live_skel: &PlayerSkeletonSnapshot,
        rng_seed: &mut u32,
    ) {
        let cur_time = eff.timeline.frame_30fps + eff.timeline_time_bias;
        Self::spawn_due_timeline_emitters(eff, cur_time, rng_seed);

        // Latch the live skeleton while any `BnVr=2` (Spline) binder is in its hover/docking
        // window (`COF <= 0.015`, e.g. `7517` `COF < 0` hover & `7519` `+1.5m` jump hover)
        // so transitioning into flight (`COF > 0.015`) departs smoothly from the hover pose.
        // World-locked ground fields remain strictly pinned to their placed `launch_skeleton`.
        if !eff.world_locked_field
            && eff.doc.binders.iter().any(|b| {
                b.variety == BinderVariety::Spline
                    && b.source_bind_point_type == 3
                    && b.carry_over_factor.evaluate(eff.timeline.frame_30fps, 0.0) <= 0.015
            })
        {
            eff.spline_launch_skeleton = Some(*live_skel);
        }

        let eff_skel = if eff.world_locked_field {
            eff.launch_skeleton
        } else if let Some(ov) = eff.override_source_skeleton {
            ov
        } else {
            *live_skel
        };

        // Update primary world position for diagnostics (binder 0 or default)
        let (_, world_pos, _) = Self::eval_binder_world(eff, 0, &eff_skel);
        eff.last_world_pos = world_pos;

        let prev_frame_30fps = eff.timeline.frame_30fps;
        let dt_frames = if let Some(synced_df) = eff.synced_dt_frames.take() {
            synced_df
        } else {
            eff.timeline.step(dt_sec)
        };
        let cur_frame_30fps = eff.timeline.frame_30fps;

        // Step emitters + recursively spawn child emitters (ItEm) and particles (ItPr)
        let mut spawned_children = Vec::new();
        let existing_em_count = eff.emitters.len();
        for ei in 0..existing_em_count {
            Self::step_single_emitter(
                eff,
                ei,
                existing_em_count,
                gscale,
                dt_sec,
                dt_frames,
                prev_frame_30fps,
                cur_frame_30fps,
                &eff_skel,
                &mut spawned_children,
                rng_seed,
            );
        }
        if eff.hold_cast_loop && !eff.timeline.cancelled_by_roll {
            eff.timeline.duration_sec = eff
                .timeline
                .duration_sec
                .max((eff.timeline.elapsed_sec + 1.0).min(eff.max_duration_sec));
        }
        eff.emitters.extend(spawned_children);
        let hold_loop = eff.hold_cast_loop;
        let doc = &eff.doc;
        eff.emitters.retain(|em| match em.wind_down {
            Some((wd_elapsed, wd_dur)) => wd_elapsed + 1e-4 < wd_dur && !em.particles.is_empty(),
            None => {
                let looping_alive = hold_loop
                    && (em.continuous_persistent
                        || doc
                            .emitters
                            .get(em.emit_idx)
                            .is_some_and(|ed| ed.loop_end > ed.loop_start || ed.infinite_life));
                looping_alive || em.age_frames < em.life_frames || !em.particles.is_empty()
            }
        });
    }

    fn spawn_due_timeline_emitters(
        eff: &mut ActiveAvfxEffect,
        cur_time: f32,
        rng_seed: &mut u32,
    ) {
        // Spawn due timeline emitters and execute `TmLn.Clip` commands (`ULLP`, `KILL`, `END`, `TRG`).
        // Bounded multi-pass loop lets a `TRG` clip fire a target timeline's `StTm=0` items on the same frame
        // while guarding against recursive self-triggers.
        for _pass in 0..4 {
            let mut active_tls = if eff.suppress_scheduled_timelines {
                Vec::new()
            } else {
                scheduled_timelines(&eff.doc)
            };
            active_tls.extend_from_slice(&eff.extra_triggered_timelines);
            let mut triggered_new_tl = false;
            for (tl_idx, sched_st) in active_tls {
                let item_count = eff
                    .doc
                    .timelines
                    .get(tl_idx)
                    .map(|tl| tl.items.len())
                    .unwrap_or(0);
                for item_idx in 0..item_count {
                    let Some(item) = eff
                        .doc
                        .timelines
                        .get(tl_idx)
                        .and_then(|tl| tl.items.get(item_idx))
                        .cloned()
                    else {
                        continue;
                    };
                    if !item.enabled {
                        continue;
                    }
                    let has_emitter = item.emitter_idx >= 0;
                    let has_clip = item.clip_idx >= 0;
                    if !has_emitter && !has_clip {
                        continue;
                    }
                    let eff_st = sched_st + item.start_time.max(0) as f32;
                    if has_emitter && !has_clip {
                        if let Some((min_st, max_st)) = eff.timeline_start_window {
                            if eff_st < min_st || eff_st > max_st {
                                continue;
                            }
                        }
                    }
                    if eff.timeline_item_spawned.contains(&(tl_idx, item_idx)) {
                        continue;
                    }
                    if cur_time < eff_st {
                        continue;
                    }
                    eff.timeline_item_spawned.push((tl_idx, item_idx));

                    if has_emitter {
                        let em_idx = item.emitter_idx as usize;
                        let tl_binder_idx = eff
                            .doc
                            .timelines
                            .get(tl_idx)
                            .map(|tl| tl.binder_idx)
                            .unwrap_or(-1);
                        if let Some(em_def) = eff.doc.emitters.get(em_idx) {
                            let binder_idx = if item.binder_idx >= 0 {
                                item.binder_idx
                            } else if eff.is_target_effect {
                                // Honor timeline-level `BnNo` on target effects only when it binds
                                // an explicit anatomical bone (`BPTP == 3`, e.g. Tank LB2 `BPID=29`);
                                // unbound `BdNo=-1` target items with `BPTP != 3` (e.g. `Name="null"`
                                // ground impacts like `2sw_ws09_t0t`) stay at `binder_idx = -1`
                                // so `sim_binder.rs` anchors them at target ground origin (`0.05m`).
                                let tl_explicit_bone = tl_binder_idx >= 0
                                    && eff
                                        .doc
                                        .binders
                                        .get(tl_binder_idx as usize)
                                        .is_some_and(|b| b.source_bind_point_type == 3);
                                if tl_explicit_bone { tl_binder_idx } else { -1 }
                            } else {
                                tl_binder_idx
                            };
                            let has_continuous_itpr = em_def
                                .particles
                                .iter()
                                .any(|p| p.enabled && p.create_time <= 0);
                            let continuous_persistent = item.end_time < 0 && has_continuous_itpr;
                            let span = if item.end_time > item.start_time {
                                (item.end_time - item.start_time) as f32
                            } else {
                                em_def.life
                            };
                            let life = span.max(em_def.life).clamp(12.0, MAX_ITEM_LIFE_FRAMES);
                            if eff.emitters.len() < MAX_EMITTERS_PER_EFFECT {
                                eff.next_emitter_uid = eff.next_emitter_uid.wrapping_add(1).max(1);
                                let uid = eff.next_emitter_uid;
                                let rand_pos = [
                                    next_rand_signed(rng_seed),
                                    next_rand_signed(rng_seed),
                                    next_rand_signed(rng_seed),
                                ];
                                let rand_rot = [
                                    next_rand_signed(rng_seed),
                                    next_rand_signed(rng_seed),
                                    next_rand_signed(rng_seed),
                                ];
                                let rand_scl = [
                                    next_rand_signed(rng_seed),
                                    next_rand_signed(rng_seed),
                                    next_rand_signed(rng_seed),
                                ];
                                let init_local_q = avfx_euler_quat(
                                    Vec3::from(em_def.rot.evaluate_with_rand(0.0, [0.0; 3], rand_rot)),
                                    em_def.rot_order,
                                );
                                eff.emitters.push(ActiveEmitterInstance {
                                    uid,
                                    emit_idx: em_idx,
                                    binder_idx,
                                    binder_start_frame: eff_st,
                                    depth: 0,
                                    age_frames: 0.0,
                                    loop_elapsed_frames: 0.0,
                                    life_frames: life,
                                    continuous_persistent,
                                    parent_uid: None,
                                    follow_parent_pos: false,
                                    follow_parent_rot: false,
                                    follow_parent_scl: false,
                                    follow_parent_col: false,
                                    orbit_angle: None,
                                    orbit_local_offset: Vec3::ZERO,
                                    model_emit_offset: Vec3::ZERO,
                                    parent_orbit_quat: Quat::IDENTITY,
                                    parent_orbit_scl: Vec3::ONE,
                                    child_injection_quat: Quat::IDENTITY,
                                    rand_pos,
                                    rand_rot,
                                    rand_scl,
                                    prev_world_pos: None,
                                    move_dir: None,
                                    parent_pos: Vec3::ZERO,
                                    parent_quat: Quat::IDENTITY,
                                    parent_scl: Vec3::ONE,
                                    parent_col: [1.0; 4],
                                    cached_pos: Vec3::ZERO,
                                    cached_quat: init_local_q,
                                    cached_scl: Vec3::ONE,
                                    cached_col: [1.0; 4],
                                    spawned_item_counts: vec![0; em_def.particles.len()],
                                    spawned_child_counts: vec![0; em_def.child_emitters.len()],
                                    particles: Vec::new(),
                                    wind_down: None,
                                });
                            }
                        }
                    }

                    if has_clip {
                        let clip = eff
                            .doc
                            .timelines
                            .get(tl_idx)
                            .and_then(|tl| tl.clips.get(item.clip_idx as usize))
                            .cloned();
                        match clip {
                            Some(AvfxTimelineClip::UnlockLoop) => {
                                eff.hold_cast_loop = false;
                            }
                            Some(AvfxTimelineClip::Kill { fade_frames }) => {
                                Self::apply_kill_wind_down(eff, fade_frames);
                            }
                            Some(AvfxTimelineClip::End) => {
                                eff.ended_by_clip = true;
                                eff.hold_cast_loop = false;
                                eff.suppress_scheduled_timelines = true;
                                eff.emitters.clear();
                            }
                            Some(AvfxTimelineClip::Trigger { trigger_idx }) => {
                                let target = eff
                                    .doc
                                    .schedulers
                                    .iter()
                                    .find_map(|s| s.triggers.get(trigger_idx))
                                    .and_then(|t| {
                                        if !t.enabled || t.timeline_idx < 0 {
                                            return None;
                                        }
                                        let target_tl = t.timeline_idx as usize;
                                        if target_tl == tl_idx
                                            || target_tl >= eff.doc.timelines.len()
                                        {
                                            return None;
                                        }
                                        Some((target_tl, t.start_time.max(0) as f32))
                                    });
                                if let Some((target_tl, st_off)) = target {
                                    if !eff
                                        .extra_triggered_timelines
                                        .iter()
                                        .any(|&(existing_tl, _)| existing_tl == target_tl)
                                    {
                                        eff.extra_triggered_timelines
                                            .push((target_tl, cur_time + st_off));
                                        let tail_frames =
                                            Self::timeline_tail_frames(&eff.doc, target_tl, st_off);
                                        let tail_sec = (tail_frames / TIMELINE_FPS).clamp(0.5, 6.0);
                                        eff.timeline.duration_sec = eff.timeline.duration_sec.max(
                                            (eff.timeline.elapsed_sec + tail_sec)
                                                .min(eff.max_duration_sec),
                                        );
                                        triggered_new_tl = true;
                                    }
                                }
                            }
                            Some(AvfxTimelineClip::Other(_)) | None => {}
                        }
                    }
                }
            }
            if !triggered_new_tl {
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step_single_emitter(
        eff: &mut ActiveAvfxEffect,
        ei: usize,
        existing_em_count: usize,
        gscale: f32,
        dt_sec: f32,
        dt_frames: f32,
        prev_frame_30fps: f32,
        cur_frame_30fps: f32,
        live_skel: &PlayerSkeletonSnapshot,
        spawned_children: &mut Vec<ActiveEmitterInstance>,
        rng_seed: &mut u32,
    ) {
        let binder_idx = eff.emitters[ei].binder_idx;
        let binder_start_frame = eff.emitters[ei].binder_start_frame;
        let em_prev_bf = (prev_frame_30fps - binder_start_frame).max(0.0);
        let em_cur_bf = (cur_frame_30fps - binder_start_frame).max(0.0);
        let parent_uid = eff.emitters[ei].parent_uid;
        let (binder_world_mat, _, _) =
            Self::eval_binder_world_at_frame(eff, binder_idx, live_skel, em_cur_bf);
        let binder_scale_mat = Mat4::from_scale(Self::binder_scale(eff, binder_idx) * gscale);
        let binder_mat = binder_world_mat * binder_scale_mat;
        // Pre-compute fast Linear bolt endpoints (`COF` 0->1 in <= 6.5f) and non-fast
        // projectile sub-samples before borrowing `eff.emitters[ei]` mutably so EVERY
        // newly spawned Polyline particle (including delayed `GenD=4` bolts born after
        // `Bind[1]` already reached `COF=1.0`) seeds its own complete start->end ribbon!
        let fast_linear_span: Option<(Mat4, Mat4, bool, f32, f32, f32)> =
            Self::effect_binder(eff, binder_idx)
                .and_then(|b| {
                    let (t_start, t_end, is_link) = linear_binder_travel_span(&eff.doc, b)?;
                    let prev_cof = b.carry_over_factor.evaluate(em_prev_bf, 0.0).clamp(0.0, 1.0);
                    let cur_cof = b.carry_over_factor.evaluate(em_cur_bf, 0.0).clamp(0.0, 1.0);
                    Some((t_start, t_end, is_link || eff.dynamic_endpoints, prev_cof, cur_cof))
                })
                .map(|(t_start, t_end, is_link, prev_cof, cur_cof)| {
                    let (bw_s, _, _) = Self::eval_binder_world_at_frame(eff, binder_idx, live_skel, t_start);
                    let (bw_e, _, _) = Self::eval_binder_world_at_frame(eff, binder_idx, live_skel, t_end);
                    (bw_s * binder_scale_mat, bw_e * binder_scale_mat, is_link, t_end, prev_cof, cur_cof)
                });
        let proj_poly_subsamples: Vec<(f32, Mat4)> = if fast_linear_span.is_none() {
            let is_proj_binder = Self::effect_binder(eff, binder_idx)
                .is_some_and(is_true_projectile_binder);
            let has_poly = is_proj_binder
                && eff.doc.emitters.get(eff.emitters[ei].emit_idx).is_some_and(|ed| {
                    ed.particles.iter().any(|pi| {
                        eff.doc
                            .particles
                            .get(pi.target_idx as usize)
                            .is_some_and(|pt| {
                                pt.variety == ParticleVariety::Polyline
                                    && !pt.polyline.as_ref().is_some_and(|pl| pl.bind_weapon)
                            })
                    })
                });
            if has_poly {
                let start_f = em_prev_bf;
                let span_f = (em_cur_bf - start_f).max(0.0);
                let steps = ((span_f / 0.45).ceil() as usize).clamp(1, 16);
                let mut samples = Vec::with_capacity(steps + 1);
                for k in 0..=steps {
                    let sample_f = start_f + span_f * ((k as f32) / (steps as f32));
                    let (bw, _, _) = Self::eval_binder_world_at_frame(
                        eff,
                        binder_idx,
                        live_skel,
                        sample_f,
                    );
                    samples.push((sample_f, bw * binder_scale_mat));
                }
                samples
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        // If this child emitter continuously follows its parent (e.g. Meikyo Shisui 3-Sen orbit),
        // pull the parent's freshly evaluated transform before mutably borrowing `eff.emitters[ei]`!
        let live_parent = parent_uid.and_then(|puid| {
            eff.emitters
                .iter()
                .find(|cand| cand.uid == puid)
                .map(|p| {
                    let p_cyl = eff
                        .doc
                        .emitters
                        .get(p.emit_idx)
                        .filter(|d| d.variety == 4)
                        .map(|d| {
                            (
                                d.radius.evaluate(p.age_frames, 0.0).abs(),
                                if d.div_y > 0 { d.len.evaluate(p.age_frames, 0.0) } else { 0.0 },
                            )
                        });
                    (p.cached_pos, p.cached_quat, p.cached_scl, p.cached_col, p_cyl)
                })
        });
        let em = &mut eff.emitters[ei];
        if let Some((pp, pq, ps, pc, p_cyl)) = live_parent {
            if em.follow_parent_pos {
                em.parent_pos = pp;
                em.parent_orbit_quat = pq;
                em.parent_orbit_scl = ps;
            }
            if em.follow_parent_rot {
                em.parent_quat = pq;
            }
            if em.follow_parent_scl {
                em.parent_scl = ps;
            }
            if em.follow_parent_col {
                em.parent_col = pc;
            }
            if let (Some(ang), Some((rad, cyl_len))) = (em.orbit_angle, p_cyl) {
                let (s, c) = ang.sin_cos();
                em.orbit_local_offset = Vec3::new(c * rad, cyl_len * 0.5, s * rad);
            }
        }
        let Some(em_def) = eff.doc.emitters.get(em.emit_idx) else {
            return;
        };
        let parent_q = em.parent_quat;
        let raw_local_pos =
            Vec3::from(em_def.pos.evaluate_with_rand(em.age_frames, [0.0; 3], em.rand_pos));
        let local_em_q = avfx_euler_quat(
            Vec3::from(em_def.rot.evaluate_with_rand(em.age_frames, [0.0; 3], em.rand_rot)),
            em_def.rot_order,
        );
        let local_em_scl =
            Vec3::from(em_def.scl.evaluate_with_rand(em.age_frames, [1.0; 3], em.rand_scl));
        // Honor FFXIV `CCOT` AND `ItEm` `BIA` injection rotation on child emitter local offsets
        // (e.g. Tendo Goken `mgc_2kt012c1x` `Emit[7]->Emit[8..10]` spawns 5 blades at `-72°`
        // steps with `Pos.z = 4.0 / 6.6 / 9.0m` -> 3 concentric 5-pointed star blade rings!).
        // Apply parent's live rotation & scale (`parent_orbit_quat`/`parent_orbit_scl`) to
        // `model_emit_offset + orbit_local_offset` whenever `ICbP == 1`, even when `ICbR == 0`
        // (e.g. Manafication `abi_2rp007c0h` Sphere/Model spiral orbits)!
        let ccot_local_pos = avfx_local_ccot_pos(
            raw_local_pos,
            local_em_q,
            local_em_scl,
            em_def.coord_compute_order,
        );
        let parent_with_inj_q = parent_q * em.child_injection_quat;
        let em_pos = em.parent_pos
            + em.parent_orbit_quat * (em.parent_orbit_scl * (em.model_emit_offset + em.orbit_local_offset))
            + parent_with_inj_q * (em.parent_scl * ccot_local_pos);
        // True quaternion composition: parent -> child injection (ItEm BIA) -> local curve.
        let em_quat = parent_with_inj_q * local_em_q;
        let em_scl = em.parent_scl * local_em_scl;
        let local_em_col = em_def.color.evaluate(em.age_frames);
        let em_col = [
            em.parent_col[0] * local_em_col[0],
            em.parent_col[1] * local_em_col[1],
            em.parent_col[2] * local_em_col[2],
            (em.parent_col[3] * local_em_col[3]).clamp(0.0, 8.0),
        ];
        em.cached_pos = em_pos;
        em.cached_quat = em_quat;
        em.cached_scl = em_scl;
        em.cached_col = em_col;
        // Track authentic 3D world velocity for all `RBDT=3` (`MoveDirection`) emitters.
        if em_def.rot_dir_base == 3 {
            let position = binder_mat.transform_point3(em_pos);
            if let Some(prev) = em.prev_world_pos.filter(|_| dt_frames > 1e-4) {
                let velocity = (position - prev) / dt_frames;
                if velocity.length_squared() > 0.15 * 0.15 {
                    em.move_dir = Some(velocity.normalize());
                }
            }
            em.prev_world_pos = Some(position);
        }

        // Spawn child emitters (`ItEm`) with cycle, depth, and total-emitter safety guards.
        // Skip spawning altogether if this emitter is winding down on cast completion/kill!
        let is_winding_down = em.wind_down.is_some();
        let is_cast_looping =
            eff.hold_cast_loop && !is_winding_down && em_def.loop_end > em_def.loop_start;
        let is_continuous_keepalive = eff.hold_cast_loop
            && !is_winding_down
            && (em.continuous_persistent || em_def.infinite_life);

        let doc = &eff.doc;
        let hold_cast_loop = eff.hold_cast_loop;
        let is_target_effect = eff.is_target_effect;
        let next_emitter_uid = &mut eff.next_emitter_uid;

        Self::spawn_child_emitters(
            doc,
            next_emitter_uid,
            em,
            em_def,
            existing_em_count,
            em_pos,
            em_quat,
            em_scl,
            em_col,
            is_winding_down,
            is_cast_looping,
            spawned_children,
            rng_seed,
        );

        Self::spawn_emitter_particles(
            doc,
            em,
            em_def,
            em_pos,
            em_quat,
            em_scl,
            is_winding_down,
            is_cast_looping,
            is_continuous_keepalive,
            rng_seed,
        );

        Self::step_emitter_particles(
            doc,
            hold_cast_loop,
            is_target_effect,
            em,
            em_def,
            binder_mat,
            fast_linear_span,
            &proj_poly_subsamples,
            em_pos,
            em_quat,
            em_scl,
            is_cast_looping,
            dt_sec,
            dt_frames,
            em_prev_bf,
            em_cur_bf,
            live_skel,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_child_emitters(
        doc: &AvfxDocument,
        next_emitter_uid: &mut u32,
        em: &mut ActiveEmitterInstance,
        em_def: &AvfxEmitter,
        existing_em_count: usize,
        em_pos: Vec3,
        em_quat: Quat,
        em_scl: Vec3,
        em_col: [f32; 4],
        is_winding_down: bool,
        is_cast_looping: bool,
        spawned_children: &mut Vec<ActiveEmitterInstance>,
        rng_seed: &mut u32,
    ) {
        let total_children = em_def.child_emitters.len();
        for (ci, child_item) in em_def.child_emitters.iter().enumerate() {
            if is_winding_down || !child_item.enabled || child_item.target_idx < 0 || ci >= em.spawned_child_counts.len() {
                continue;
            }
            let delay_by_one = child_item.generate_delay_by_one && child_item.generate_delay > 0;
            let emit_clock = if is_cast_looping {
                em.loop_elapsed_frames
            } else {
                em.age_frames
            };
            if !delay_by_one && emit_clock < child_item.generate_delay as f32 {
                continue;
            }
            let (max_children, expected_children) = if is_cast_looping {
                let cr_c = em_def.create_count.evaluate(em.age_frames, 1.0).round() as i32;
                if cr_c <= 0 {
                    (em.spawned_child_counts[ci], em.spawned_child_counts[ci])
                } else {
                    let interval = em_def.create_interval.evaluate(em.age_frames, 6.0).max(1.0);
                    let base_age = (emit_clock - child_item.generate_delay as f32).max(0.0);
                    let per_burst = child_item.create_count.clamp(1, 4);
                    let exp = (1 + ((base_age / interval) as i32)) * per_burst;
                    (exp, exp)
                }
            } else if child_item.create_time <= 0 || child_item.create_count <= 0 {
                // Authentic continuous child-emitter cadence driven by Emitter `CrC` & `CrI`:
                // honor `CrC(t) == 0` pauses (e.g. `abi_2rp017t0p` sky portals waiting until
                // `f=12` before raining down falling holy swords!).
                let start_t = if delay_by_one {
                    0.0
                } else {
                    child_item.generate_delay.max(0) as f32
                };
                let mult = child_item.create_count.max(1).min(4);
                let mut total = 0i32;
                let mut t = start_t;
                while t <= em.age_frames + 1e-4 && total < 32 {
                    let c = em_def.create_count.evaluate(t, 1.0).round() as i32;
                    if c > 0 {
                        total += c.min(8) * mult;
                    }
                    let step_i = em_def.create_interval.evaluate(t, 6.0);
                    if step_i < 0.5 {
                        break;
                    }
                    t += step_i;
                }
                (32i32, total)
            } else if delay_by_one {
                // FFXIV `bGD=1` (`GenerateDelayByOne`): stagger each of the `CrCn` instances
                // sequentially spaced by `GenD` frames (e.g. Higanbana `CrCn=6, GenD=1` slashes
                // at 0,1,2,3,4,5f & hit bursts `CrCn=6, GenD=2` at 0,2,4,6,8,10f)!
                let cap = (child_item.create_time * child_item.create_count).clamp(1, 32);
                let step = (child_item.generate_delay as f32).max(1.0);
                let exp = 1 + ((em.age_frames / step).floor() as i32);
                (cap, exp)
            } else {
                let cap = (child_item.create_time * child_item.create_count).clamp(1, 32);
                let interval = em_def.create_interval.evaluate(em.age_frames, 30.0).max(1.0);
                let bursts = 1 + (((em.age_frames - child_item.generate_delay as f32) / interval) as i32);
                (cap, bursts * child_item.create_count)
            };
            while em.spawned_child_counts[ci] < expected_children.min(max_children) {
                let child_ordinal = em.spawned_child_counts[ci].max(0) as usize;
                em.spawned_child_counts[ci] += 1;
                let target_em = child_item.target_idx as usize;
                if target_em == em.emit_idx
                    || em.depth >= MAX_EMITTER_CHILD_DEPTH
                    || existing_em_count + spawned_children.len() >= MAX_EMITTERS_PER_EFFECT
                {
                    break;
                }
                if let Some(child_def) = doc.emitters.get(target_em) {
                    // For `EVT=4` Cylinder emitters (e.g. Meikyo Shisui `DivX=3, Rad=1.3m, Len`), distribute
                    // child emitters around the cylinder perimeter; for `EVT=3` Sphere emitters (e.g.
                    // Higanbana hit `mgc_2kt003t0t`), distribute across sphere radius `Rads`!
                    let mut orbit_ang = None;
                    let mut orbit_off = Vec3::ZERO;
                    let is_cyl_orbit = em_def.variety == 4;
                    if is_cyl_orbit {
                        let div = em_def.div_x.max(total_children.max(1) as u32) as f32;
                        let ang = ((ci + child_ordinal) as f32) * std::f32::consts::TAU / div;
                        orbit_ang = Some(ang);
                        let rad = em_def.radius.evaluate(em.age_frames, 0.0).abs();
                        let cyl_len = if em_def.div_y > 0 {
                            em_def.len.evaluate(em.age_frames, 0.0)
                        } else {
                            0.0
                        };
                        let (s, c) = ang.sin_cos();
                        orbit_off = Vec3::new(c * rad, cyl_len * 0.5, s * rad);
                    } else if em_def.variety == 3 {
                        let rad = em_def.radius.evaluate(em.age_frames, 0.35).abs();
                        if rad > 1e-3 {
                            orbit_off = sphere_sample_dir(
                                ci + child_ordinal,
                                em_def.div_x,
                                em_def.div_y,
                            ) * rad;
                        }
                    }
                    let (model_emit_offset, model_emit_rot) = if em_def.variety == 5 {
                        model_emit_sample_child_emitter(&doc, em_def.model_idx, child_ordinal, child_item.local_direction)
                    } else {
                        (Vec3::ZERO, Quat::IDENTITY)
                    };
                    let child_inj_quat = model_emit_rot * avfx_euler_quat(
                        Vec3::from(child_item.by_injection_angle) * (child_ordinal as f32),
                        child_def.rot_order,
                    );
                    let always_follow = matches!(child_item.parent_influence_coord, 1 | 2 | 4 | 7);
                    *next_emitter_uid = next_emitter_uid.wrapping_add(1).max(1);
                    let child_uid = *next_emitter_uid;
                    let init_parent_pos = if child_item.influence_pos || is_cyl_orbit {
                        em_pos
                    } else {
                        Vec3::ZERO
                    };
                    let init_parent_quat = if child_item.influence_rot {
                        em_quat
                    } else {
                        Quat::IDENTITY
                    };
                    let init_parent_scl = if child_item.influence_scale {
                        em_scl
                    } else {
                        Vec3::ONE
                    };
                    let child_rand_pos = [
                        next_rand_signed(rng_seed),
                        next_rand_signed(rng_seed),
                        next_rand_signed(rng_seed),
                    ];
                    let child_rand_rot = [
                        next_rand_signed(rng_seed),
                        next_rand_signed(rng_seed),
                        next_rand_signed(rng_seed),
                    ];
                    let child_rand_scl = [
                        next_rand_signed(rng_seed),
                        next_rand_signed(rng_seed),
                        next_rand_signed(rng_seed),
                    ];
                    let init_local_q = avfx_euler_quat(
                        Vec3::from(child_def.rot.evaluate_with_rand(0.0, [0.0; 3], child_rand_rot)),
                        child_def.rot_order,
                    );
                    let init_local_scl =
                        Vec3::from(child_def.scl.evaluate_with_rand(0.0, [1.0; 3], child_rand_scl));
                    let init_parent_orbit_quat = if child_item.influence_pos || is_cyl_orbit {
                        em_quat
                    } else {
                        Quat::IDENTITY
                    };
                    let init_parent_orbit_scl = if child_item.influence_pos || is_cyl_orbit {
                        em_scl
                    } else {
                        Vec3::ONE
                    };
                    let init_local_pos = avfx_local_ccot_pos(
                        Vec3::from(child_def.pos.evaluate_with_rand(0.0, [0.0; 3], child_rand_pos)),
                        init_local_q,
                        init_local_scl,
                        child_def.coord_compute_order,
                    );
                    let init_parent_with_inj_q = init_parent_quat * child_inj_quat;
                    let init_cached_pos = init_parent_pos
                        + init_parent_orbit_quat
                            * (init_parent_orbit_scl * (model_emit_offset + orbit_off))
                        + init_parent_with_inj_q
                            * (init_parent_scl * init_local_pos);
                    let init_cached_quat = init_parent_with_inj_q * init_local_q;
                    let init_cached_scl = init_parent_scl * init_local_scl;
                    let follow_parent_col = matches!(child_item.parent_influence_color, 1 | 2 | 4 | 7);
                    let inherit_init_col = matches!(child_item.parent_influence_color, 0 | 1 | 2 | 3 | 4 | 5 | 7);
                    let init_parent_col = if inherit_init_col { em_col } else { [1.0; 4] };
                    let child_col0 = child_def.color.evaluate(0.0);
                    let init_cached_col = [
                        init_parent_col[0] * child_col0[0],
                        init_parent_col[1] * child_col0[1],
                        init_parent_col[2] * child_col0[2],
                        (init_parent_col[3] * child_col0[3]).clamp(0.0, 8.0),
                    ];
                    let child_life = if child_item.override_life && child_item.override_life_val > 0 {
                        (child_item.override_life_val as f32).clamp(8.0, MAX_ITEM_LIFE_FRAMES)
                    } else {
                        child_def.life.clamp(12.0, MAX_ITEM_LIFE_FRAMES)
                    };
                    spawned_children.push(ActiveEmitterInstance {
                        uid: child_uid,
                        emit_idx: target_em,
                        binder_idx: em.binder_idx,
                        binder_start_frame: em.binder_start_frame,
                        depth: em.depth + 1,
                        age_frames: 0.0,
                        loop_elapsed_frames: 0.0,
                        life_frames: child_life,
                        continuous_persistent: false,
                        parent_uid: Some(em.uid),
                        follow_parent_pos: always_follow && (child_item.influence_pos || is_cyl_orbit),
                        follow_parent_rot: always_follow && child_item.influence_rot,
                        follow_parent_scl: always_follow && child_item.influence_scale,
                        follow_parent_col,
                        orbit_angle: orbit_ang,
                        orbit_local_offset: orbit_off,
                        model_emit_offset,
                        parent_orbit_quat: init_parent_orbit_quat,
                        parent_orbit_scl: init_parent_orbit_scl,
                        child_injection_quat: child_inj_quat,
                        rand_pos: child_rand_pos,
                        rand_rot: child_rand_rot,
                        rand_scl: child_rand_scl,
                        prev_world_pos: None,
                        move_dir: None,
                        parent_pos: init_parent_pos,
                        parent_quat: init_parent_quat,
                        parent_scl: init_parent_scl,
                        parent_col: init_parent_col,
                        cached_pos: init_cached_pos,
                        cached_quat: init_cached_quat,
                        cached_scl: init_cached_scl,
                        cached_col: init_cached_col,
                        spawned_item_counts: vec![0; child_def.particles.len()],
                        spawned_child_counts: vec![0; child_def.child_emitters.len()],
                        particles: Vec::new(),
                        wind_down: None,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_emitter_particles(
        doc: &AvfxDocument,
        em: &mut ActiveEmitterInstance,
        em_def: &AvfxEmitter,
        em_pos: Vec3,
        em_quat: Quat,
        em_scl: Vec3,
        is_winding_down: bool,
        is_cast_looping: bool,
        is_continuous_keepalive: bool,
        rng_seed: &mut u32,
    ) {
        // Spawn particles (`ItPr`)
        for (pi, p_item) in em_def.particles.iter().enumerate() {
            if is_winding_down || !p_item.enabled || p_item.target_idx < 0 {
                continue;
            }
            // For `EVT=5` Model emitters with `VEmt` vertices (e.g. Yukikaze `2kt_ws04c1t` 7-shard ice cone),
            // honor `em_def.create_count` (`CrC`) bursts up to `VEmt.len()` (capped safely at 16) so the
            // full symmetric radial cluster spawns centered on the weapon/blade axis!
            let vemt_len = if em_def.variety == 5 && em_def.model_idx >= 0 {
                doc
                    .models
                    .get(em_def.model_idx as usize)
                    .map(|m| m.emit_points.len())
                    .unwrap_or(0)
            } else {
                0
            };
            let delay_by_one = p_item.generate_delay_by_one && p_item.generate_delay > 0;
            let use_continuous_loop = is_continuous_keepalive
                && (p_item.create_time <= 0 || p_item.create_count <= 0);
            let emit_clock = if is_cast_looping || use_continuous_loop {
                em.loop_elapsed_frames
            } else {
                em.age_frames
            };
            let delay_ready = delay_by_one || emit_clock >= p_item.generate_delay as f32;
            let (max_spawns, expected) = if (is_cast_looping || use_continuous_loop) && delay_ready {
                let cur_spawned = em.spawned_item_counts.get(pi).copied().unwrap_or(0);
                let cr_c = em_def.create_count.evaluate(em.age_frames, 1.0).round() as i32;
                if em.particles.len() >= 48 || cr_c <= 0 {
                    (cur_spawned, cur_spawned)
                } else if p_item.create_time <= 0 || p_item.create_count <= 0 {
                    // Continuous cast-loop emission (`cmkt_castx0t` Emit[2..6]): keep pulsing at
                    // `CrI` cadence across the entire cast bar without hitting a 16-total wall!
                    let start_t = p_item.generate_delay.max(0) as f32;
                    let interval = em_def.create_interval.evaluate(em.age_frames, 15.0).max(1.0);
                    let mult = p_item.create_count.max(1).min(4);
                    let bursts = 1 + (((emit_clock - start_t).max(0.0) / interval) as i32);
                    let exp = bursts * cr_c.min(4) * mult;
                    (exp, exp)
                } else {
                    // Finite-wave cast-loop particle (`cmml_castx1f` Emit[0] pt0..8, `cmkt_castx0t`
                    // Emit[1,2,6]): spawn wave 1 immediately, then seamlessly cross-fade a fresh wave
                    // whenever no young instance (`age < 85% * life`) remains on the emitter!
                    let per_burst = p_item.create_count.clamp(1, 8);
                    if cur_spawned == 0 {
                        (per_burst, per_burst)
                    } else {
                        let pt_idx = p_item.target_idx as usize;
                        let live_for_pt = em
                            .particles
                            .iter()
                            .filter(|p| p.ptcl_idx == pt_idx)
                            .count();
                        let has_fresh = em.particles.iter().any(|p| {
                            p.ptcl_idx == pt_idx && p.age_frames < p.life_frames * 0.85
                        });
                        if !has_fresh && live_for_pt < (per_burst as usize) * 2 {
                            let next = cur_spawned + per_burst;
                            (next, next)
                        } else {
                            (cur_spawned, cur_spawned)
                        }
                    }
                }
            } else if vemt_len > 1
                && (p_item.create_time <= 0 || p_item.create_count <= 0)
                && delay_ready
            {
                let interval = em_def.create_interval.evaluate(em.age_frames, 1.0).max(1.0);
                let base_delay = if delay_by_one { 0.0 } else { p_item.generate_delay as f32 };
                let steps = (((em.age_frames - base_delay) / interval) as i32).clamp(0, 64);
                let mut total = 0i32;
                for step in 0..=steps {
                    let t = base_delay + (step as f32) * interval;
                    let c = em_def.create_count.evaluate(t, 1.0).round() as i32;
                    if c > 0 {
                        total += c;
                    }
                }
                let cap = (vemt_len as i32).min(64).max(p_item.create_count.max(1));
                (cap, total.max(1))
            } else if p_item.create_time <= 0 || p_item.create_count <= 0 {
                // Authentic continuous interval emission driven by Emitter `CrI` and `CrC`:
                // strictly honor `CrC(t) == 0` pauses/stops (e.g. Gyoten/Yaten/Tenka/Guren/Senei/Shoha)
                // instead of forcing dead frames to spawn duplicate stacked meshes!
                let start_t = p_item.generate_delay.max(0) as f32;
                let mult = p_item.create_count.max(1).min(4);
                let mut total = 0i32;
                let mut t = start_t;
                while t <= em.age_frames + 1e-4 && total < 16 {
                    let c = em_def.create_count.evaluate(t, 1.0).round() as i32;
                    if c > 0 {
                        total += c.min(4) * mult;
                    }
                    let step_i = em_def.create_interval.evaluate(t, 30.0);
                    if step_i < 0.5 {
                        break;
                    }
                    t += step_i;
                }
                (16i32, total)
            } else {
                // Finite ItPr items use CrTm waves of CrCn particles. Keep a
                // separate safety limit for pathological inputs, not a per-wave
                // clamp that silently turns 9..18 authored instances into eight.
                const MAX_FINITE_ITEM_PARTICLES: i32 = 128;
                let per_burst = p_item.create_count.max(1);
                let cap = p_item.create_time.max(1).saturating_mul(per_burst)
                    .min(MAX_FINITE_ITEM_PARTICLES);
                let expected = if delay_by_one {
                    // bGD spaces individual particles, starting at time zero.
                    1 + (em.age_frames / p_item.generate_delay as f32).floor() as i32
                } else {
                    let interval = em_def.create_interval.evaluate(em.age_frames, 30.0).max(1.0);
                    let elapsed = (em.age_frames - p_item.generate_delay as f32).max(0.0);
                    let waves = 1 + (elapsed / interval).floor() as i32;
                    waves.saturating_mul(per_burst)
                };
                (cap, expected)
            };
            if pi < em.spawned_item_counts.len()
                && em.spawned_item_counts[pi] < max_spawns
                && delay_ready
            {
                while em.spawned_item_counts[pi] < expected.min(max_spawns) {
                    em.spawned_item_counts[pi] += 1;
                    let spawn_ordinal = (em.spawned_item_counts[pi] - 1).max(0) as usize;
                    let pt_idx = p_item.target_idx as usize;
                    if let Some(pt_def) = doc.particles.get(pt_idx) {
                        let life = if p_item.override_life && p_item.override_life_val > 0 {
                            (p_item.override_life_val as f32).clamp(8.0, MAX_ITEM_LIFE_FRAMES)
                        } else {
                            pt_def.life.clamp(8.0, MAX_ITEM_LIFE_FRAMES)
                        };
                        // Model emitter (`EVT=5`) `VEmt` position/normal + `IjS`, Cylinder emitter (`EVT=4`)
                        // radial azimuth `DivX`/`Rad`/`IjS`, or Sphere emitter (`EVT=3`) radial distribution.
                        let mut emit_offset = Vec3::ZERO;
                        let mut emit_rot = Quat::IDENTITY;
                        let mut emit_vel = Vec3::ZERO;
                        let ijs_base = em_def.injection_speed.evaluate(em.age_frames, 0.0);
                        let ijs_rand = if em_def.injection_speed_rand.keys.is_empty() {
                            0.0
                        } else {
                            0.5 * em_def.injection_speed_rand.evaluate(em.age_frames, 0.0)
                                * next_rand_signed(rng_seed)
                        };
                        let ijs = ijs_base + ijs_rand;
                        if em_def.variety == 5 && em_def.model_idx >= 0 {
                            let (off, rot, normal) = model_emit_sample(
                                &doc, em_def.model_idx, spawn_ordinal, p_item.local_direction,
                            );
                            emit_offset = off;
                            emit_rot = rot;
                            if ijs.abs() > 1e-5 {
                                emit_vel = normal * ijs;
                            }
                        } else if em_def.variety == 4 {
                            let rad = em_def.radius.evaluate(em.age_frames, 0.0).abs();
                            let cyl_len = em_def.len.evaluate(em.age_frames, 0.0);
                            let div = em_def.div_x.max(p_item.create_count.max(1) as u32) as f32;
                            let ang = (spawn_ordinal as f32) * std::f32::consts::TAU / div;
                            let (s, c) = ang.sin_cos();
                            let radial_dir = Vec3::new(c, 0.0, s);
                            if rad > 1e-3 || cyl_len.abs() > 1e-3 || ijs.abs() > 1e-5 {
                                let y_off = if em_def.div_y > 0 { cyl_len * 0.5 } else { 0.0 };
                                emit_offset = Vec3::new(c * rad, y_off, s * rad);
                                // Orient cylinder-emitted particle radially outward along azimuth `ang`
                                // so top-bud petals (`16526`/`37006`) bloom 360 deg instead of stacking flat.
                                emit_rot = Quat::from_rotation_y(c.atan2(s));
                                if ijs.abs() > 1e-5 {
                                    emit_vel = radial_dir * ijs;
                                }
                            }
                        } else if em_def.variety == 3 {
                            let rad = em_def.radius.evaluate(em.age_frames, 0.35).abs();
                            let dir = sphere_sample_dir(
                                spawn_ordinal,
                                em_def.div_x,
                                em_def.div_y,
                            );
                            if rad > 1e-3 {
                                emit_offset = dir * rad;
                            }
                            if ijs.abs() > 1e-5 {
                                emit_vel = dir * ijs;
                            }
                        } else if em_def.variety == 0
                            && p_item.local_direction != 0
                            && em.parent_uid.is_some()
                            && em.child_injection_quat.angle_between(Quat::IDENTITY) > 0.1
                        {
                            // Point child spawned under an `EVT=5` `LoDr!=0` frame whose `+Y` was
                            // aligned onto `+Z`: `ItPr.LoDr!=0` re-aligns particle `+Z` along `+Y`.
                            emit_rot = rot_z_to_dir(Vec3::Y);
                        }
                        // Continuous (`AllAlways`/`WithOptions`) vs Initial snapshot (`AllInitial`/`InitialPosition`) vs `None (6)`.
                        // Strictly honor `ICbS` (`influence_scale`): `PICd=1` (`AlwaysPosition_WithOptions`)
                        // must NOT override `ICbS=0` (otherwise `25856` E[0].Scl=6.5 & `25858` E[11].Scl=15 blow up!).
                        let always_follow = matches!(p_item.parent_influence_coord, 1 | 2 | 4 | 7);
                        let init_pos = if p_item.influence_pos { em_pos } else { Vec3::ZERO };
                        let init_quat = if p_item.influence_rot { em_quat } else { Quat::IDENTITY };
                        let init_scl = if p_item.influence_scale { em_scl } else { Vec3::ONE };
                        let injection_quat = avfx_euler_quat(
                            Vec3::from(p_item.by_injection_angle) * (spawn_ordinal as f32),
                            pt_def.rot_order,
                        );
                        *rng_seed = rng_seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        let rand_pos = [
                            next_rand_signed(rng_seed),
                            next_rand_signed(rng_seed),
                            next_rand_signed(rng_seed),
                        ];
                        let rand_rot = [
                            next_rand_signed(rng_seed),
                            next_rand_signed(rng_seed),
                            next_rand_signed(rng_seed),
                        ];
                        let rand_scl = [
                            next_rand_signed(rng_seed),
                            next_rand_signed(rng_seed),
                            next_rand_signed(rng_seed),
                        ];
                        let rand_uv_scl = [
                            next_rand_signed(rng_seed),
                            next_rand_signed(rng_seed),
                        ];
                        let rand_uv_scr = [
                            next_rand_signed(rng_seed),
                            next_rand_signed(rng_seed),
                        ];
                        let init_age = p_item.start_frame.max(0) as f32;
                        em.particles.push(ActiveParticleInstance {
                            ptcl_idx: pt_idx,
                            age_frames: init_age,
                            continuous_age_frames: init_age,
                            life_frames: life,
                            spawn_pos: init_pos,
                            spawn_quat: init_quat,
                            spawn_scl: init_scl,
                            inherit_pos: always_follow && p_item.influence_pos,
                            inherit_rot: always_follow && p_item.influence_rot,
                            inherit_scl: always_follow && p_item.influence_scale,
                            emit_offset,
                            emit_rot,
                            emit_vel,
                            emit_vel_disp: Vec3::ZERO,
                            injection_quat,
                            rand_pos,
                            rand_rot,
                            rand_scl,
                            rand_uv_scl,
                            rand_uv_scr,
                            gravity_vel_y: 0.0,
                            gravity_disp_y: 0.0,
                            trail_samples: Vec::new(),
                            sub_particles: Vec::new(),
                            sub_spawned_total: 0,
                            sub_spawn_accum: 0.0,
                            rng_state: *rng_seed,
                        });
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step_emitter_particles(
        doc: &AvfxDocument,
        hold_cast_loop: bool,
        is_target_effect: bool,
        em: &mut ActiveEmitterInstance,
        em_def: &AvfxEmitter,
        binder_mat: Mat4,
        fast_linear_span: Option<(Mat4, Mat4, bool, f32, f32, f32)>,
        proj_poly_subsamples: &[(f32, Mat4)],
        em_pos: Vec3,
        em_quat: Quat,
        em_scl: Vec3,
        is_cast_looping: bool,
        dt_sec: f32,
        dt_frames: f32,
        prev_frame_30fps: f32,
        cur_frame_30fps: f32,
        live_skel: &PlayerSkeletonSnapshot,
    ) {
        // Step existing particles (Gravity `Gra`, Emitter `IjS`, Powder `Smpl` & Polyline `PrVT=6` trails)
        for p in &mut em.particles {
            if let Some(pt_def) = doc.particles.get(p.ptcl_idx) {
                if p.emit_vel.length_squared() > 1e-8 && dt_frames > 0.0 {
                    // Honor FFXIV particle `ARs` (AirResistance velocity multiplier curve, default 1.0):
                    // holds closed rosebuds at 0 velocity until the authored burst frame (`37006`).
                    // Normalize by emitter scale so `vemt_mat` inside `em_world_mat` stays in true meters.
                    let ars = pt_def.air_resistance.evaluate(p.age_frames, 1.0);
                    let es = if p.inherit_scl { em_scl } else { p.spawn_scl };
                    let inv_s = Vec3::new(
                        1.0 / es.x.abs().max(0.1),
                        1.0 / es.y.abs().max(0.1),
                        1.0 / es.z.abs().max(0.1),
                    );
                    p.emit_vel_disp += p.emit_vel * (ars * dt_frames) * inv_s;
                }
                if !pt_def.gravity.keys.is_empty() && dt_frames > 0.0 {
                    let g = pt_def.gravity.evaluate(p.age_frames, 0.0);
                    p.gravity_vel_y = (p.gravity_vel_y + g * dt_frames).clamp(-1.5, 1.5);
                    p.gravity_disp_y =
                        (p.gravity_disp_y + p.gravity_vel_y * dt_frames).clamp(-8.0, 8.0);
                }
                if let Some(ref smpl) = pt_def.simple {
                    Self::step_simple_powder(
                        &doc,
                        em_def,
                        smpl,
                        p,
                        dt_frames,
                    );
                }
                if pt_def.variety == ParticleVariety::Polyline {
                    if let Some(ref poly) = pt_def.polyline {
                        for s in &mut p.trail_samples {
                            s.age_frames += dt_frames;
                        }
                        let max_age = poly.length.evaluate(p.age_frames, 10.0).clamp(3.0, 60.0);
                        let max_pts = if fast_linear_span.is_some() && !poly.bind_weapon {
                            (poly.point_count as usize).max(16).clamp(16, 64)
                        } else {
                            (poly.point_count as usize).clamp(4, 64)
                        };
                        p.trail_samples.retain(|s| s.age_frames <= max_age);

                        if let (false, Some((start_mat, end_mat, is_link, t_end, prev_cof, cur_cof))) =
                            (poly.bind_weapon, fast_linear_span)
                        {
                            // Per-particle fast Linear bolt/dash ribbon seeding: every newly spawned
                            // particle (including delayed `GenD=4` lightning bolts born after `COF=1.0`)
                            // seeds `max(PnC, 16)` evenly spaced samples from authentic binder start to
                            // current/final endpoint with fresh `age_frames=0` so short `Len=4f` bolts
                            // stay intact across their full lifetime window!
                            let ep = if p.inherit_pos { em_pos } else { p.spawn_pos };
                            let eq = if p.inherit_rot { em_quat } else { p.spawn_quat };
                            let es = if p.inherit_scl { em_scl } else { p.spawn_scl };
                            let em_mat = Mat4::from_scale_rotation_translation(es, eq, ep);
                            let pt_pos = Vec3::from(pt_def.pos.evaluate(p.age_frames, [0.0; 3]));
                            let pt_q = p.injection_quat
                                * avfx_euler_quat(
                                    Vec3::from(pt_def.rot.evaluate(p.age_frames, [0.0; 3])),
                                    pt_def.rot_order,
                                );
                            let pt_scl = Vec3::from(pt_def.scl.evaluate(p.age_frames, [1.0; 3]));
                            let pt_mat = Mat4::from_scale_rotation_translation(pt_scl, pt_q, pt_pos);
                            let vemt_mat = Mat4::from_rotation_translation(p.emit_rot, p.emit_offset + p.emit_vel_disp);
                            let local_mat = em_mat * vemt_mat * pt_mat;

                            let sample_at_t = |t_val: f32| -> (Vec3, Vec3) {
                                let mut sm = start_mat;
                                sm.w_axis = start_mat.w_axis.lerp(end_mat.w_axis, t_val);
                                let wm = sm * local_mat;
                                let hp = wm.transform_point3(Vec3::ZERO);
                                let sh = wm.transform_vector3(Vec3::X).normalize_or_zero();
                                let sh = if sh.length_squared() < 1e-4 { Vec3::Y } else { sh };
                                (hp, sh)
                            };

                            if p.trail_samples.is_empty() || cur_cof > prev_cof + 1e-4 || is_link {
                                let target_t = if is_link || cur_frame_30fps >= t_end {
                                    1.0
                                } else {
                                    cur_cof.clamp(0.15, 1.0)
                                };
                                p.trail_samples.clear();
                                let count = max_pts.max(16);
                                for k in 0..count {
                                    let frac = (k as f32) / ((count - 1) as f32);
                                    let (hp, sh) = sample_at_t(target_t * frac);
                                    let should_push = p
                                        .trail_samples
                                        .last()
                                        .map(|last| (hp - last.pos).length_squared() > 1e-6)
                                        .unwrap_or(true);
                                    if should_push && hp.is_finite() {
                                        p.trail_samples.push(TrailSample {
                                            pos: hp,
                                            side_hint: sh,
                                            weapon_span: None,
                                            age_frames: 0.0,
                                        });
                                    }
                                }
                            }
                        } else if !poly.bind_weapon && !proj_poly_subsamples.is_empty() {
                            // Sub-sample fast Linear/Spline projectile ribbons across the frame step
                            // AND re-evaluate emitter + particle curves at each sub-sample timestamp
                            // using fixed per-instance random vectors so animated child emitters
                            // (e.g. LB3 `lbk_redmage_lv3c0h` curved beams) never form per-frame V-kinks.
                            let vemt_mat = Mat4::from_rotation_translation(
                                p.emit_rot,
                                p.emit_offset + p.emit_vel_disp,
                            );
                            let parent_with_inj_q = em.parent_quat * em.child_injection_quat;
                            let orbit_world_off = em.parent_orbit_quat
                                * (em.parent_orbit_scl * (em.model_emit_offset + em.orbit_local_offset));

                            let first_k = if p.trail_samples.is_empty() { 0 } else { 1 };
                            for &(sample_f, sample_binder_mat) in
                                proj_poly_subsamples.iter().skip(first_k)
                            {
                                if !p.trail_samples.is_empty() && sample_f < prev_frame_30fps - 1e-4 {
                                    continue;
                                }
                                let back_f = (cur_frame_30fps - sample_f).max(0.0);
                                let em_age_s = (em.age_frames - back_f).max(0.0);
                                let pt_age_s = (p.age_frames - back_f).max(0.0);
                                let (ep_s, eq_s, es_s) = if p.inherit_pos || p.inherit_rot || p.inherit_scl {
                                    let raw_lp = Vec3::from(em_def.pos.evaluate_with_rand(
                                        em_age_s,
                                        [0.0; 3],
                                        em.rand_pos,
                                    ));
                                    let lq = avfx_euler_quat(
                                        Vec3::from(em_def.rot.evaluate_with_rand(
                                            em_age_s,
                                            [0.0; 3],
                                            em.rand_rot,
                                        )),
                                        em_def.rot_order,
                                    );
                                    let ls = Vec3::from(em_def.scl.evaluate_with_rand(
                                        em_age_s,
                                        [1.0; 3],
                                        em.rand_scl,
                                    ));
                                    let ccot_lp = avfx_local_ccot_pos(
                                        raw_lp,
                                        lq,
                                        ls,
                                        em_def.coord_compute_order,
                                    );
                                    (
                                        if p.inherit_pos {
                                            em.parent_pos
                                                + orbit_world_off
                                                + parent_with_inj_q * (em.parent_scl * ccot_lp)
                                        } else {
                                            p.spawn_pos
                                        },
                                        if p.inherit_rot {
                                            parent_with_inj_q * lq
                                        } else {
                                            p.spawn_quat
                                        },
                                        if p.inherit_scl {
                                            em.parent_scl * ls
                                        } else {
                                            p.spawn_scl
                                        },
                                    )
                                } else {
                                    (p.spawn_pos, p.spawn_quat, p.spawn_scl)
                                };
                                let em_mat_s = Mat4::from_scale_rotation_translation(es_s, eq_s, ep_s);
                                let pt_pos_s = Vec3::from(pt_def.pos.evaluate_with_rand(
                                    pt_age_s,
                                    [0.0; 3],
                                    p.rand_pos,
                                ));
                                let pt_q_s = p.injection_quat
                                    * avfx_euler_quat(
                                        Vec3::from(pt_def.rot.evaluate_with_rand(
                                            pt_age_s,
                                            [0.0; 3],
                                            p.rand_rot,
                                        )),
                                        pt_def.rot_order,
                                    );
                                let pt_scl_s = Vec3::from(pt_def.scl.evaluate_with_rand(
                                    pt_age_s,
                                    [1.0; 3],
                                    p.rand_scl,
                                ));
                                let pt_mat_s = avfx_local_ccot_mat(
                                    pt_pos_s,
                                    pt_q_s,
                                    pt_scl_s,
                                    pt_def.coord_compute_order,
                                );
                                let world_mat = sample_binder_mat * em_mat_s * vemt_mat * pt_mat_s;
                                let hp = world_mat.transform_point3(Vec3::ZERO);
                                let sh = world_mat.transform_vector3(Vec3::X).normalize_or_zero();
                                let sh = if sh.length_squared() < 1e-4 { Vec3::Y } else { sh };
                                let should_push = p
                                    .trail_samples
                                    .last()
                                    .map(|last| (hp - last.pos).length_squared() > 1e-4)
                                    .unwrap_or(true);
                                if should_push && hp.is_finite() {
                                    p.trail_samples.push(TrailSample {
                                        pos: hp,
                                        side_hint: sh,
                                        weapon_span: None,
                                        age_frames: back_f,
                                    });
                                }
                            }
                        } else {
                            let (head_pos, side_hint, weapon_span) =
                                if poly.bind_weapon && !is_target_effect {
                                    let hilt = live_skel.anchors
                                        [BpidAnchorKind::RightWeaponHilt.index()]
                                    .position;
                                    let tip = live_skel.anchors
                                        [BpidAnchorKind::RightWeaponTip.index()]
                                    .position;
                                    let blade_vec = tip - hilt;
                                    if hilt.is_finite()
                                        && tip.is_finite()
                                        && blade_vec.length_squared() > 0.04
                                    {
                                        let blade_dir = blade_vec.normalize();
                                        (tip, blade_dir, Some((hilt, tip)))
                                    } else {
                                        let ep = if p.inherit_pos { em_pos } else { p.spawn_pos };
                                        let eq = if p.inherit_rot { em_quat } else { p.spawn_quat };
                                        let es = if p.inherit_scl { em_scl } else { p.spawn_scl };
                                        let em_mat = Mat4::from_scale_rotation_translation(es, eq, ep);
                                        let pt_pos = Vec3::from(pt_def.pos.evaluate(p.age_frames, [0.0; 3]));
                                        let pt_q = p.injection_quat
                                            * avfx_euler_quat(
                                                Vec3::from(pt_def.rot.evaluate(p.age_frames, [0.0; 3])),
                                                pt_def.rot_order,
                                            );
                                        let pt_scl = Vec3::from(pt_def.scl.evaluate(p.age_frames, [1.0; 3]));
                                        let pt_mat = Mat4::from_scale_rotation_translation(pt_scl, pt_q, pt_pos);
                                        let vemt_mat = Mat4::from_rotation_translation(p.emit_rot, p.emit_offset + p.emit_vel_disp);
                                        let world_mat = binder_mat * em_mat * vemt_mat * pt_mat;
                                        let hp = world_mat.transform_point3(Vec3::ZERO);
                                        let sh = world_mat.transform_vector3(Vec3::X).normalize_or_zero();
                                        let sh = if sh.length_squared() < 1e-4 { Vec3::Y } else { sh };
                                        (hp, sh, None)
                                    }
                                } else {
                                    let ep = if p.inherit_pos { em_pos } else { p.spawn_pos };
                                    let eq = if p.inherit_rot { em_quat } else { p.spawn_quat };
                                    let es = if p.inherit_scl { em_scl } else { p.spawn_scl };
                                    let em_mat = Mat4::from_scale_rotation_translation(es, eq, ep);
                                    let pt_pos = Vec3::from(pt_def.pos.evaluate(p.age_frames, [0.0; 3]));
                                    let pt_q = p.injection_quat
                                        * avfx_euler_quat(
                                            Vec3::from(pt_def.rot.evaluate(p.age_frames, [0.0; 3])),
                                            pt_def.rot_order,
                                        );
                                    let pt_scl = Vec3::from(pt_def.scl.evaluate(p.age_frames, [1.0; 3]));
                                    let pt_mat = Mat4::from_scale_rotation_translation(pt_scl, pt_q, pt_pos);
                                    let vemt_mat = Mat4::from_rotation_translation(p.emit_rot, p.emit_offset + p.emit_vel_disp);
                                    let world_mat = binder_mat * em_mat * vemt_mat * pt_mat;
                                    let hp = world_mat.transform_point3(Vec3::ZERO);
                                    let sh = world_mat.transform_vector3(Vec3::X).normalize_or_zero();
                                    let sh = if sh.length_squared() < 1e-4 { Vec3::Y } else { sh };
                                    (hp, sh, None)
                                };
                            let should_push = p
                                .trail_samples
                                .last()
                                .map(|last| (head_pos - last.pos).length_squared() > 1e-4)
                                .unwrap_or(true);
                            if should_push && head_pos.is_finite() {
                                p.trail_samples.push(TrailSample {
                                    pos: head_pos,
                                    side_hint,
                                    weapon_span,
                                    age_frames: 0.0,
                                });
                            }
                        }
                        if p.trail_samples.len() > max_pts {
                            let excess = p.trail_samples.len() - max_pts;
                            p.trail_samples.drain(0..excess);
                        }
                    }
                }
            }
            p.age_frames += dt_frames;
            p.continuous_age_frames += dt_frames;
            if hold_cast_loop && em.wind_down.is_none() {
                if let Some(pt_def) = doc.particles.get(p.ptcl_idx) {
                    if pt_def.loop_end > pt_def.loop_start {
                        let ls = pt_def.loop_start.max(0) as f32;
                        let le = pt_def.loop_end as f32;
                        let span = (le - ls).max(1.0);
                        if p.age_frames >= le {
                            // Wrap ONLY envelope age to keep `Col.A`/`Scl` alive in `[LpSt, LpEd)`;
                            // `continuous_age_frames` stays strictly monotonic for `UvSt` & `BvPo=1/2`!
                            p.age_frames = ls + ((p.age_frames - ls) % span);
                        }
                    } else if pt_def.infinite_life {
                        p.life_frames = p.life_frames.max(p.age_frames + 30.0);
                    }
                }
            }
        }
        if let Some((ref mut wd_elapsed, wd_dur)) = em.wind_down {
            *wd_elapsed += dt_sec;
            if *wd_elapsed + 1e-4 >= wd_dur {
                em.particles.clear();
            }
        } else {
            em.particles.retain(|p| {
                let pt_looping = hold_cast_loop
                    && doc
                        .particles
                        .get(p.ptcl_idx)
                        .is_some_and(|pt| pt.loop_end > pt.loop_start || pt.infinite_life);
                pt_looping || p.age_frames < p.life_frames || !p.sub_particles.is_empty()
            });
        }
        em.age_frames += dt_frames;
        em.loop_elapsed_frames += dt_frames;
        if is_cast_looping {
            let ls = em_def.loop_start.max(0) as f32;
            let le = em_def.loop_end as f32;
            let span = (le - ls).max(1.0);
            if em.age_frames >= le {
                em.age_frames = ls + ((em.age_frames - ls) % span);
            }
            // Preserve authored `em.life_frames` intact (do NOT overwrite with `age + 30`),
            // so emitters resume and conclude at their exact native lifetimes after `ULLP`.
        } else if hold_cast_loop
            && em.wind_down.is_none()
            && (em_def.infinite_life || em.continuous_persistent)
        {
            if em.continuous_persistent
                && !em_def.infinite_life
                && em_def.life > 1.0
                && em.age_frames >= em_def.life
            {
                em.age_frames %= em_def.life;
            }
            em.life_frames = em.life_frames.max(em.age_frames + 30.0);
        }
    }

    fn retain_active_effects(&mut self) {
        // Drop completed or fully faded-out effects cleanly (zero zombie particles!)
        self.effects.retain(|eff| {
            if eff.synced_dt_frames.is_some() {
                return true;
            }
            if eff.ended_by_clip && eff.emitters.is_empty() {
                return false;
            }
            if eff.timeline.cancelled_by_roll && eff.timeline.is_expired() {
                return false;
            }
            if eff.timeline.elapsed_sec >= eff.max_duration_sec {
                return false;
            }
            if eff.hold_cast_loop && !eff.timeline.cancelled_by_roll {
                return true;
            }
            if !eff.emitters.is_empty() {
                return true;
            }
            let cur_time = eff.timeline.frame_30fps + eff.timeline_time_bias;
            let mut active_tls = if eff.suppress_scheduled_timelines {
                Vec::new()
            } else {
                scheduled_timelines(&eff.doc)
            };
            active_tls.extend_from_slice(&eff.extra_triggered_timelines);
            active_tls.iter().any(|&(ti, sched_st)| {
                eff.doc.timelines.get(ti).is_some_and(|tl| {
                    tl.items.iter().enumerate().any(|(item_idx, item)| {
                        if !item.enabled || eff.timeline_item_spawned.contains(&(ti, item_idx)) {
                            return false;
                        }
                        let is_emitter = item.emitter_idx >= 0;
                        let is_trg = item.clip_idx >= 0
                            && matches!(
                                tl.clips.get(item.clip_idx as usize),
                                Some(AvfxTimelineClip::Trigger { .. })
                            );
                        if !is_emitter && !is_trg {
                            return false;
                        }
                        let eff_st = sched_st + item.start_time.max(0) as f32;
                        if is_emitter && !is_trg {
                            if let Some((min_st, max_st)) = eff.timeline_start_window {
                                if eff_st < min_st || eff_st > max_st {
                                    return false;
                                }
                            }
                        }
                        cur_time <= eff_st && (item.start_time.max(0) as f32) < 210.0
                    })
                })
            })
        });
    }

    fn step_simple_powder(
        doc: &AvfxDocument,
        em_def: &AvfxEmitter,
        smpl: &AvfxSimpleParticle,
        p: &mut ActiveParticleInstance,
        dt_frames: f32,
    ) {
        let max_total = smpl.create_count.clamp(1, 96);
        let interval = smpl.create_interval.max(1) as f32;
        let per_burst = smpl.create_interval_count.clamp(1, 16);

        if p.age_frames < p.life_frames && p.sub_spawned_total < max_total {
            p.sub_spawn_accum += dt_frames;
            while p.sub_spawn_accum >= 0.0 && p.sub_spawned_total < max_total {
                p.sub_spawn_accum -= interval;
                for _ in 0..per_burst {
                    if p.sub_spawned_total >= max_total {
                        break;
                    }
                    p.sub_spawned_total += 1;
                    // Spawn either along injected model's VEmt points (e.g., along Yukikaze slash arc!)
                    // or within `create_area` box around emitter.
                    let base_local = if smpl.inject_model_idx >= 0 {
                        doc.models
                            .get(smpl.inject_model_idx as usize)
                            .and_then(|m| {
                                if !m.emit_points.is_empty() {
                                    let idx = (next_rand_01(&mut p.rng_state) * m.emit_points.len() as f32) as usize;
                                    m.emit_points.get(idx.min(m.emit_points.len() - 1)).copied()
                                } else if !m.vertices.is_empty() {
                                    let idx = (next_rand_01(&mut p.rng_state) * m.vertices.len() as f32) as usize;
                                    m.vertices.get(idx.min(m.vertices.len() - 1)).map(|v| v.pos)
                                } else {
                                    None
                                }
                            })
                            .map(Vec3::from)
                            .unwrap_or(Vec3::ZERO)
                    } else if em_def.model_idx >= 0 {
                        doc.models
                            .get(em_def.model_idx as usize)
                            .and_then(|m| {
                                if !m.emit_points.is_empty() {
                                    let idx = (next_rand_01(&mut p.rng_state) * m.emit_points.len() as f32) as usize;
                                    m.emit_points.get(idx.min(m.emit_points.len() - 1)).copied()
                                } else {
                                    None
                                }
                            })
                            .map(Vec3::from)
                            .unwrap_or(Vec3::ZERO)
                    } else {
                        Vec3::ZERO
                    };

                    let jitter = Vec3::new(
                        next_rand_signed(&mut p.rng_state) * smpl.create_area[0].max(0.0),
                        next_rand_signed(&mut p.rng_state) * smpl.create_area[1].max(0.0),
                        next_rand_signed(&mut p.rng_state) * smpl.create_area[2].max(0.0),
                    );
                    let dir = Vec3::new(
                        next_rand_signed(&mut p.rng_state),
                        next_rand_signed(&mut p.rng_state),
                        next_rand_signed(&mut p.rng_state),
                    )
                    .normalize_or_zero();
                    let vmin = smpl.vel_min.min(smpl.vel_max);
                    let vmax = smpl.vel_min.max(smpl.vel_max);
                    let spd = vmin + next_rand_01(&mut p.rng_state) * (vmax - vmin);
                    let sr_x = smpl.scale_rand_x[0]
                        + next_rand_01(&mut p.rng_state)
                            * (smpl.scale_rand_x[1] - smpl.scale_rand_x[0]);
                    let sr_y = if smpl.scale_rand_link {
                        sr_x
                    } else {
                        smpl.scale_rand_y[0]
                            + next_rand_01(&mut p.rng_state)
                                * (smpl.scale_rand_y[1] - smpl.scale_rand_y[0])
                    };
                    let lmin = smpl.line_len_min.min(smpl.line_len_max);
                    let lmax = smpl.line_len_min.max(smpl.line_len_max);
                    let line_len = lmin + next_rand_01(&mut p.rng_state) * (lmax - lmin);
                    let rot_z = next_rand_01(&mut p.rng_state) * smpl.rot_base[2];
                    let uv_seed = (next_rand_01(&mut p.rng_state) * 64.0) as u32;

                    p.sub_particles.push(SimpleSubParticle {
                        age_frames: 0.0,
                        life_frames: (smpl.create_interval_life as f32).max(10.0),
                        local_pos: base_local + jitter,
                        vel: dir * spd,
                        rot_z,
                        rot_vel_z: smpl.rot_vel[2],
                        scale_rand: [sr_x.clamp(0.1, 4.0), sr_y.clamp(0.1, 4.0)],
                        line_len,
                        uv_seed,
                    });
                }
            }
        }

        let drag = Vec3::new(
            smpl.drag[0].clamp(0.8, 1.0),
            smpl.drag[1].clamp(0.8, 1.0),
            smpl.drag[2].clamp(0.8, 1.0),
        );
        let grav = Vec3::from(smpl.gravity);
        for sp in &mut p.sub_particles {
            sp.vel = sp.vel * drag.powf(dt_frames) + grav * dt_frames;
            sp.local_pos += sp.vel * dt_frames;
            sp.rot_z += sp.rot_vel_z * dt_frames;
            sp.age_frames += dt_frames;
        }
        p.sub_particles.retain(|sp| sp.age_frames < sp.life_frames);
    }
}
