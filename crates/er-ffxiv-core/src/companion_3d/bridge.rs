//! Host runtime bridge connecting `JobPlugin` companion state/events to `Companion3dStore`,
//! `GpuCompanionRenderer`, `AvfxPlayer`, and `SkillAudioScheduler`.
//!
//! 100% job-agnostic (zero skill-ID hardcoding): consumes only `CompanionRenderState`,
//! `CompanionVfxLink`, and `CompanionVfxEvent`.

use std::path::Path;
use std::sync::Arc;

use glam::{Mat4, Vec3};

use crate::audio::cache::ScdAudioStore;
use crate::audio::mixer::SkillAudioScheduler;
use crate::avfx::loader::{AvfxAssetStore, LoadedSkillVfx};
use crate::avfx::sim::AvfxPlayer;
use crate::companion::{
    CompanionModel, CompanionRenderState, CompanionVfxAnchor, CompanionVfxCast, CompanionVfxEvent,
    CompanionVfxLink,
};
use crate::logging;
use crate::skeleton::PlayerSkeletonSnapshot;

use super::renderer::{self, CompanionFrameSubmission, SkinnedDraw};
use super::{weapon_skin_palette, Companion3dStore, CompanionPoseController, EvaluatedCompanionPose};

pub struct PreparedFrame {
    submission: CompanionFrameSubmission,
    attachment_root: Option<Mat4>,
}

#[derive(Default)]
pub struct CompanionRuntimeBridge {
    store: Option<Companion3dStore>,
    store_open_attempted: bool,
    pose_ctrl: CompanionPoseController,
    last_pose: Option<EvaluatedCompanionPose>,
    active_ambient: Option<(String, u64)>,
    active_link: Option<(String, u64)>,
    active_player_loop: Option<(String, u64)>,
}

impl CompanionRuntimeBridge {
    fn ensure_store(&mut self, ffxiv_root: &Path) -> Option<&mut Companion3dStore> {
        if self.store.is_none() && !self.store_open_attempted {
            self.store_open_attempted = true;
            match Companion3dStore::open(ffxiv_root) {
                Ok(s) => self.store = Some(s),
                Err(e) => logging::log_warn(&format!("Companion3dStore open failed: {e}")),
            }
        }
        self.store.as_mut()
    }

    /// Clear GPU submission and end all persistent companion/loop AVFX on world exit or dormancy.
    pub fn clear_runtime(&mut self, avfx_player: &mut AvfxPlayer) {
        if let Some((_, id)) = self.active_ambient.take() {
            avfx_player.complete_cast_by_id(id);
        }
        if let Some((_, id)) = self.active_link.take() {
            avfx_player.complete_cast_by_id(id);
        }
        if let Some((_, id)) = self.active_player_loop.take() {
            avfx_player.complete_cast_by_id(id);
        }
        self.pose_ctrl.reset();
        self.last_pose = None;
        renderer::set_frame_submission(CompanionFrameSubmission::default());
    }

    /// Step 3D companion pose evaluation, ambient sparkles, companion VFX/SCD events, and live link
    /// endpoint tracking before the host binds and advances the action timeline.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_frame(
        &mut self,
        ffxiv_root: &Path,
        dt: f32,
        in_world: bool,
        world_visible: bool,
        job_active: bool,
        enable_avfx: bool,
        depth_occlusion: bool,
        depth_bias: f32,
        frame_index: u64,
        camera_vp_pos: Option<(Mat4, Vec3)>,
        player_skel: &PlayerSkeletonSnapshot,
        companion_state: Option<CompanionRenderState>,
        companion_link: Option<CompanionVfxLink>,
        events: Vec<CompanionVfxEvent>,
        avfx_store: &mut Option<AvfxAssetStore>,
        avfx_player: &mut AvfxPlayer,
        audio_store: &mut Option<ScdAudioStore>,
        audio_scheduler: &mut SkillAudioScheduler,
    ) -> Option<PreparedFrame> {
        if !in_world {
            self.clear_runtime(avfx_player);
            return None;
        }

        // 1. Evaluate the animated skeleton for both the pet draw and its AVFX anchors.
        let mut submission = CompanionFrameSubmission::default();
        let mut live_comp_skel: Option<PlayerSkeletonSnapshot> = None;

        if job_active {
            if let Some(state) = companion_state {
                if self.store.is_none() && !self.store_open_attempted {
                    let _ = self.ensure_store(ffxiv_root);
                }
                if let Some(store) = self.store.as_mut() {
                    match self.pose_ctrl.evaluate(store, &state, dt) {
                        Ok((bundle, pose)) => {
                            live_comp_skel = Some(pose.skeleton_snapshot);
                            avfx_player.update_companion_source_skeleton(pose.skeleton_snapshot);
                            let alpha = state.alpha.clamp(0.0, 1.0);
                            if alpha > 0.001 {
                                submission.draws[0] = Some(SkinnedDraw {
                                    bundle,
                                    skin_world_mats: pose.skin_world_mats,
                                    alpha,
                                });
                                if state.model == CompanionModel::Fray {
                                    if let Some(wep_world) = pose.right_weapon_world {
                                        match store.ensure_fray_weapon() {
                                            Ok(wep_bundle) => {
                                                let wep_skin = weapon_skin_palette(&wep_bundle, wep_world);
                                                submission.draws[1] = Some(SkinnedDraw {
                                                    bundle: wep_bundle,
                                                    skin_world_mats: wep_skin,
                                                    alpha,
                                                });
                                            }
                                            Err(e) => logging::log_warn(&format!(
                                                "Companion3D Fray weapon load failed: {e}"
                                            )),
                                        }
                                    }
                                }
                            }
                            self.last_pose = Some(pose);
                        }
                        Err(e) => {
                            logging::log_warn(&format!("Companion3D evaluate failed: {e}"));
                        }
                    }
                }
            } else {
                self.pose_ctrl.reset();
            }
        } else {
            self.pose_ctrl.reset();
        }

        // 2. Manage companion ambient sparkle AVFX (`vm0001.avfx`) lifecycle without stacking.
        let desired_ambient = if job_active && enable_avfx {
            companion_state.and_then(|s| s.ambient_avfx)
        } else {
            None
        };
        let ambient_needs_switch = match (&self.active_ambient, desired_ambient) {
            (Some((cur_path, cur_id)), Some(want)) => {
                cur_path != want || !avfx_player.has_active_cast(*cur_id)
            }
            (Some(_), None) => true,
            (None, Some(_)) => true,
            (None, None) => false,
        };
        if ambient_needs_switch {
            if let Some((_, old_id)) = self.active_ambient.take() {
                avfx_player.complete_cast_by_id(old_id);
            }
            if let (Some(path), Some(comp_skel), Some(store)) =
                (desired_ambient, live_comp_skel, avfx_store.as_mut())
            {
                if let Ok(skill) = store.load_cached_direct_avfx(path) {
                    avfx_player.prewarm_store_textures(store);
                    let cid = avfx_player.spawn_persistent_attached_vfx(&skill, comp_skel, true, 3600.0);
                    self.active_ambient = Some((path.to_string(), cid));
                }
            }
        }

        // 3. Process drained CompanionVfxEvents (including LinkEnded / PlayerLoopEnded after switch).
        for ev in events {
            self.handle_vfx_event(
                ev,
                job_active,
                enable_avfx,
                player_skel,
                live_comp_skel,
                avfx_store,
                avfx_player,
                audio_store,
                audio_scheduler,
            );
        }

        // 4. Refresh active two-ended link anchors every frame, or clean up if link disappeared.
        if let Some((_, link_cid)) = self.active_link {
            if job_active {
                if let Some(link) = companion_link {
                    let src_skel = live_comp_skel
                        .or_else(|| self.last_pose.as_ref().map(|p| p.skeleton_snapshot))
                        .unwrap_or_else(|| fallback_companion_skeleton(&link.source));
                    avfx_player.update_effect_endpoints(
                        link_cid,
                        Some(src_skel),
                        Some(link.target_position),
                    );
                } else {
                    avfx_player.complete_cast_by_id(link_cid);
                    self.active_link = None;
                }
            } else {
                avfx_player.complete_cast_by_id(link_cid);
                self.active_link = None;
            }
        }

        if !job_active {
            if let Some((_, loop_cid)) = self.active_player_loop.take() {
                avfx_player.complete_cast_by_id(loop_cid);
            }
        }

        let (vp, cam_pos) = camera_vp_pos.filter(|_| job_active && world_visible)?;
        submission.view_proj = vp;
        submission.camera_pos = cam_pos;
        submission.depth_bias = depth_bias;
        submission.depth_occlusion = depth_occlusion;
        submission.frame_index = frame_index;
        Some(PreparedFrame {
            submission,
            attachment_root: (enable_avfx && player_skel.valid).then_some(player_skel.root_matrix),
        })
    }

    /// Sample attachments after AVFX sync, including the first and final frames of a cast.
    pub fn submit_frame(
        &mut self,
        ffxiv_root: &Path,
        prepared: Option<PreparedFrame>,
        player: &AvfxPlayer,
    ) -> bool {
        let Some(mut frame) = prepared else {
            renderer::set_frame_submission(CompanionFrameSubmission::default());
            return false;
        };
        if frame.submission.draws[1].is_none() {
            if let Some(root) = frame.attachment_root {
                if let Some((path, time)) = player.local_transition_frame() {
                    if let Some(store) = self.ensure_store(ffxiv_root) {
                        frame.submission.draws[1] = store.transition_draw(path, time, root);
                    }
                }
            }
        }
        let visible = frame.submission.draws.iter().any(Option::is_some);
        renderer::set_frame_submission(frame.submission);
        visible
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_vfx_event(
        &mut self,
        ev: CompanionVfxEvent,
        job_active: bool,
        enable_avfx: bool,
        player_skel: &PlayerSkeletonSnapshot,
        live_comp_skel: Option<PlayerSkeletonSnapshot>,
        avfx_store: &mut Option<AvfxAssetStore>,
        avfx_player: &mut AvfxPlayer,
        audio_store: &mut Option<ScdAudioStore>,
        audio_scheduler: &mut SkillAudioScheduler,
    ) {
        match ev {
            CompanionVfxEvent::Cast(cast) => {
                if !job_active {
                    return;
                }
                self.dispatch_companion_cast(
                    &cast,
                    enable_avfx,
                    player_skel,
                    live_comp_skel,
                    avfx_store,
                    avfx_player,
                    audio_store,
                    audio_scheduler,
                );
            }
            CompanionVfxEvent::LinkStarted(link) => {
                if let Some((_, old_id)) = self.active_link.take() {
                    avfx_player.complete_cast_by_id(old_id);
                }
                if !job_active || !enable_avfx {
                    return;
                }
                if let Some(store) = avfx_store.as_mut() {
                    if let Ok(skill) = store.load_cached_direct_avfx(link.avfx_path) {
                        avfx_player.prewarm_store_textures(store);
                        let src_skel = live_comp_skel
                            .or_else(|| self.last_pose.as_ref().map(|p| p.skeleton_snapshot))
                            .unwrap_or_else(|| fallback_companion_skeleton(&link.source));
                        let cid = avfx_player.spawn_persistent_link_vfx(
                            &skill,
                            src_skel,
                            link.target_position,
                            3600.0,
                        );
                        self.active_link = Some((link.avfx_path.to_string(), cid));
                    }
                }
            }
            CompanionVfxEvent::LinkEnded { .. } => {
                if let Some((_, old_id)) = self.active_link.take() {
                    avfx_player.complete_cast_by_id(old_id);
                }
            }
            CompanionVfxEvent::PlayerLoopStarted {
                avfx_path,
                duration_sec,
            } => {
                if let Some((_, old_id)) = self.active_player_loop.take() {
                    avfx_player.complete_cast_by_id(old_id);
                }
                if !job_active || !enable_avfx {
                    return;
                }
                if let Some(store) = avfx_store.as_mut() {
                    if let Ok(skill) = store.load_cached_direct_avfx(avfx_path) {
                        avfx_player.prewarm_store_textures(store);
                        let cid = avfx_player.spawn_persistent_attached_vfx(
                            &skill,
                            *player_skel,
                            false,
                            duration_sec + 2.0,
                        );
                        self.active_player_loop = Some((avfx_path.to_string(), cid));
                    }
                }
            }
            CompanionVfxEvent::PlayerLoopEnded {
                release_avfx_path, ..
            } => {
                if let Some((_, old_id)) = self.active_player_loop.take() {
                    avfx_player.complete_cast_by_id(old_id);
                }
                if job_active && enable_avfx && !release_avfx_path.is_empty() {
                    if let Some(store) = avfx_store.as_mut() {
                        if let Ok(skill) = store.load_cached_direct_avfx(release_avfx_path) {
                            avfx_player.prewarm_store_textures(store);
                            let _ = avfx_player.trigger_companion_skill(
                                &skill,
                                *player_skel,
                                None,
                                false,
                            );
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_companion_cast(
        &self,
        cast: &CompanionVfxCast,
        enable_avfx: bool,
        player_skel: &PlayerSkeletonSnapshot,
        live_comp_skel: Option<PlayerSkeletonSnapshot>,
        avfx_store: &mut Option<AvfxAssetStore>,
        avfx_player: &mut AvfxPlayer,
        audio_store: &mut Option<ScdAudioStore>,
        audio_scheduler: &mut SkillAudioScheduler,
    ) {
        let (source_skel, companion_bound) = match cast.source {
            CompanionVfxAnchor::Player { .. } => (*player_skel, false),
            CompanionVfxAnchor::Companion(state) => (
                live_comp_skel
                    .or_else(|| self.last_pose.as_ref().map(|p| p.skeleton_snapshot))
                    .unwrap_or_else(|| fallback_companion_skeleton(&state)),
                true,
            ),
            CompanionVfxAnchor::FrozenCompanion(state) => {
                (fallback_companion_skeleton(&state), false)
            }
            CompanionVfxAnchor::Party { position, .. } => {
                (PlayerSkeletonSnapshot::from_root_pose(position, Vec3::Z), false)
            }
            CompanionVfxAnchor::WorldPoint(position) => {
                (PlayerSkeletonSnapshot::from_root_pose(position, Vec3::Z), false)
            }
        };

        let target_positions: Vec<Vec3> = cast
            .targets
            .iter()
            .flatten()
            .map(|anchor| match *anchor {
                CompanionVfxAnchor::Player { position } => position,
                CompanionVfxAnchor::Companion(state) => live_comp_skel
                    .map(|s| s.anchor(crate::skeleton::BpidAnchorKind::CharacterRoot).position)
                    .unwrap_or(state.position),
                CompanionVfxAnchor::FrozenCompanion(state) => state.position,
                CompanionVfxAnchor::Party { position, .. } => position,
                CompanionVfxAnchor::WorldPoint(position) => position,
            })
            .collect();

        let mut primary_cast_id = 0u64;
        if enable_avfx {
            if let Some(store) = avfx_store.as_mut() {
                if let Ok(skill) = store.load_tmb_skill(
                    cast.release_tmb,
                    cast.hit_tmb,
                    cast.avfx_paths,
                ) {
                    avfx_player.prewarm_store_textures(store);
                    let first_target = target_positions.first().copied();
                    primary_cast_id = if matches!(cast.source, CompanionVfxAnchor::Player { .. }) {
                        avfx_player.trigger_companion_skill_for_player_anim(
                            &skill,
                            cast.action_id,
                            source_skel,
                            first_target,
                        )
                    } else {
                        avfx_player.trigger_companion_skill(
                            &skill,
                            source_skel,
                            first_target,
                            companion_bound,
                        )
                    };
                    if target_positions.len() > 1 {
                        let target_only_triggers: Vec<_> = skill
                            .avfx_triggers
                            .iter()
                            .filter(|t| t.is_target_only())
                            .cloned()
                            .collect();
                        if !target_only_triggers.is_empty() {
                            let target_only_skill = LoadedSkillVfx {
                                action_id: skill.action_id,
                                action_name: skill.action_name.clone(),
                                timeline_id: skill.timeline_id,
                                timeline_key: skill.timeline_key.clone(),
                                tmb_path: skill.tmb_path.clone(),
                                tmb: skill.tmb.clone(),
                                avfx_triggers: target_only_triggers,
                                unsupported_notes: Vec::new(),
                            };
                            for &extra_pos in target_positions.iter().skip(1) {
                                let _ = avfx_player.trigger_companion_skill(
                                    &target_only_skill,
                                    source_skel,
                                    Some(extra_pos),
                                    companion_bound,
                                );
                            }
                        }
                    }
                }
            }
        }

        if let Some(astore) = audio_store.as_mut() {
            if let Ok(audio) = astore.load_tmb_audio(
                cast.release_tmb,
                cast.hit_tmb,
                cast.scd_paths,
            ) {
                audio_scheduler.schedule_cast(primary_cast_id, Arc::clone(&audio));
            }
        }
    }
}

fn fallback_companion_skeleton(state: &CompanionRenderState) -> PlayerSkeletonSnapshot {
    let fwd = (state.orientation * Vec3::Z).normalize_or(Vec3::Z);
    PlayerSkeletonSnapshot::from_root_pose(state.position, fwd)
}
