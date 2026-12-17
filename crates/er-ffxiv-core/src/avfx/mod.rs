//! Generic data-driven FFXIV `.tmb` / `.avfx` / `.tex` parser, static texture cache,
//! playback simulator, and same-device D3D12 renderer.
//!
//! Reads directly from the user's local FFXIV installation via `ironworks` at runtime.
//! NEVER embeds or hardcodes raw `.avfx`/`.tex` bytes or skill-specific particle parameters.
//!
//! Permanent cross-job AVFX rendering invariants verified against CN FFXIV SqPack bytes are
//! documented in [`INVARIANTS.md`](./INVARIANTS.md).

pub mod loader;
pub mod parser;
pub mod renderer;
pub mod sim;
pub mod tex_cache;
pub mod tmb;

#[cfg(test)]
mod invariants_tests;
#[cfg(test)]
mod smpl_invariants_tests;
#[cfg(test)]
mod tex_cache_tests;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::avfx::loader::AvfxAssetStore;
    use crate::avfx::parser::BinderVariety;
    use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;

    const TEST_ACTION_YUKIKAZE: u32 = 7480;
    const TEST_ACTION_ENPI: u32 = 7486;
    const TEST_ACTION_CAST_FROST: u32 = 7867;
    const TEST_ACTION_CAST_COMMON: u32 = 7868;
    const TEST_SAMPLE_ACTION_IDS: [u32; 26] = [
        7477, 7478, 7481, 7479, 7482, 7480, 7483, 7484, 7485, 7489, 7488, 7487, 16484, 16485,
        16486, 7486, 7490, 7491, 7492, 7493, 7496, 16481, 16487, 7499, 16482, 7498,
    ];
    const TEST_CAST_ENTRIES: [(u32, u32, &str); 2] = [
        (TEST_ACTION_CAST_FROST, 7487, "cast_frost"),
        (TEST_ACTION_CAST_COMMON, 7488, "cast_common"),
    ];

    #[test]
    fn data_driven_resolve_and_parse_yukikaze_and_enpi_with_zero_reupload() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).expect("should open local CN FFXIV SqPack");

        let yuki = store
            .load_skill_by_action_id(TEST_ACTION_YUKIKAZE)
            .expect("should resolve Yukikaze Action->TMB->AVFX->TEX");
        let enpi = store
            .load_skill_by_action_id(TEST_ACTION_ENPI)
            .expect("should resolve Enpi Action->TMB->AVFX->TEX");

        for skill in [&yuki, &enpi] {
            let total_emitters: usize = skill.avfx_triggers.iter().map(|t| t.doc.emitters.len()).sum();
            let total_particles: usize = skill.avfx_triggers.iter().map(|t| t.doc.particles.len()).sum();
            let total_models: usize = skill
                .avfx_triggers
                .iter()
                .map(|t| t.doc.models.iter().filter(|m| !m.vertices.is_empty()).count())
                .sum();
            let total_textures: usize = skill.avfx_triggers.iter().map(|t| t.doc.textures.len()).sum();
            println!(
                "Skill {} ('{}') -> {} ({} triggers): emit={} ptcl={} models={} tex_refs={} unsupported={:?}",
                skill.action_id,
                skill.action_name,
                skill.tmb_path,
                skill.avfx_triggers.len(),
                total_emitters,
                total_particles,
                total_models,
                total_textures,
                skill.unsupported_notes,
            );
            assert!(!skill.avfx_triggers.is_empty());
            assert!(total_emitters > 0, "emitters must be > 0");
            assert!(total_particles > 0, "particles must be > 0");
            assert!(total_models > 0, "embedded models must be > 0");
            assert!(total_textures > 0, "referenced textures must be > 0");
        }

        // Verify Enpi naturally contains a Linear Binder (BnVr=1 projectile) purely from FFXIV data!
        let enpi_has_linear_binder = enpi.avfx_triggers.iter().any(|t| {
            t.doc
                .binders
                .iter()
                .any(|b| b.variety == BinderVariety::Linear)
        });
        assert!(
            enpi_has_linear_binder,
            "Enpi should have a data-driven Linear Binder (BnVr=1)"
        );

        // Verify all referenced textures decoded cleanly with mip chains
        assert!(store.cached_texture_count() >= 15);
        for (path, tex) in store.all_textures() {
            assert!(tex.width > 0 && tex.height > 0, "bad dims for {path}");
            assert!(!tex.mips.is_empty(), "empty mip chain for {path}");
            assert_eq!(tex.mips.last().unwrap().0, 1);
            assert_eq!(tex.mips.last().unwrap().1, 1);
        }

        // Verify repeated loads cause ZERO additional texture decodes (cache deduplication).
        let decodes_before = store.tex_decode_count();
        for _ in 0..30 {
            let _ = store.load_skill_by_action_id(TEST_ACTION_YUKIKAZE).unwrap();
            let _ = store.load_skill_by_action_id(TEST_ACTION_ENPI).unwrap();
        }
        assert_eq!(
            store.tex_decode_count(),
            decodes_before,
            "repeated skill loads must incur ZERO new texture decodes"
        );
    }

    #[test]
    fn target_avfx_binders_are_distinguished_by_prps_bpt() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).unwrap();
        let yuki = store.load_skill_by_action_id(TEST_ACTION_YUKIKAZE).unwrap();
        let enpi = store.load_skill_by_action_id(TEST_ACTION_ENPI).unwrap();

        // Caster triggers have PrpS.BPT == 0; Target impact triggers (`t0t`) have PrpS.BPT == 1.
        let yuki_target_count = yuki
            .avfx_triggers
            .iter()
            .filter(|t| t.doc.binders.iter().any(|b| b.source_bind_type == 1))
            .count();
        let enpi_target_count = enpi
            .avfx_triggers
            .iter()
            .filter(|t| t.doc.binders.iter().any(|b| b.source_bind_type == 1))
            .count();
        assert_eq!(yuki_target_count, 1, "Yukikaze has 1 Target-bound AVFX (PrpS.BPT=1)");
        assert_eq!(enpi_target_count, 1, "Enpi has 1 Target-bound AVFX (PrpS.BPT=1)");
    }

    #[test]
    fn prewarm_all_26_m2_samurai_skills_resolves_tmb_avfx_atex_with_zero_panics_and_zero_reuploads() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).unwrap();
        let summary = store.preload_skills(&TEST_SAMPLE_ACTION_IDS, &TEST_CAST_ENTRIES);
        assert_eq!(
            summary.skills_loaded,
            TEST_SAMPLE_ACTION_IDS.len(),
            "all 26 M2 executable Samurai skills must resolve cleanly (failed={:?})",
            summary.failed_skills
        );
        assert!(summary.failed_skills.is_empty());
        assert!(summary.total_triggers >= 50);
        assert!(summary.unique_avfx_docs >= 50);
        assert!(summary.decoded_textures >= 350);
        assert!(
            summary.decoded_textures + 2 <= crate::avfx::tex_cache::MAX_SRV_SLOTS as usize,
            "MAX_SRV_SLOTS ({}) must fit all {} prewarmed textures + 2 reserved slots",
            crate::avfx::tex_cache::MAX_SRV_SLOTS,
            summary.decoded_textures
        );

        // Verify chunked startup GPU prewarm drains all decoded textures across a few frames,
        // and subsequent casts of all 26 skills incur ZERO runtime texture decodes or uploads!
        let decodes_after_prewarm = store.tex_decode_count();
        let mut player = crate::avfx::sim::AvfxPlayer::new();
        player.prewarm_store_textures(&store);

        let mut prewarm_uploaded = 0usize;
        for f in 0..10u64 {
            let sub = player.build_frame_submission(
                &store,
                true,
                true,
                glam::Mat4::IDENTITY,
                glam::Vec3::X,
                glam::Vec3::Y,
                glam::Vec3::ZERO,
                glam::Vec3::Z,
                0.00002,
                f,
            );
            assert!(
                sub.pending_textures.len() <= 64,
                "each frame must drain at most 64 prewarm textures to prevent frame spikes"
            );
            prewarm_uploaded += sub.pending_textures.len();
        }
        assert_eq!(
            prewarm_uploaded, summary.decoded_textures,
            "chunked prewarm must upload all decoded store textures before combat"
        );

        // Trigger all 26 skills + both Iaijutsu cast-sheathe effects (7867 & 7868) and verify ZERO additional texture decodes or GPU uploads!
        for &aid in TEST_SAMPLE_ACTION_IDS
            .iter()
            .chain([TEST_ACTION_CAST_FROST, TEST_ACTION_CAST_COMMON].iter())
        {
            let skill = store.get_skill(aid).expect("prewarmed skill must be cached");
            player.trigger_skill(&skill, glam::Vec3::ZERO, glam::Vec3::Z);
            player.update(1.0 / 30.0, glam::Vec3::ZERO, glam::Vec3::Z);
            let sub = player.build_frame_submission(
                &store,
                true,
                true,
                glam::Mat4::IDENTITY,
                glam::Vec3::X,
                glam::Vec3::Y,
                glam::Vec3::ZERO,
                glam::Vec3::Z,
                0.00002,
                100 + aid as u64,
            );
            assert_eq!(
                sub.pending_textures.len(),
                0,
                "skill {aid} ('{}') triggered runtime texture upload after startup prewarm!",
                skill.action_name
            );
            player.clear_all();
        }
        assert_eq!(store.tex_decode_count(), decodes_after_prewarm);
    }

    #[test]
    fn axis_connect_and_anim_locked_tmb_timing_match_ffxiv_data() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).unwrap();

        // 1. Verify Gekko (7481) Moon (pt[8]) & Glow (pt[7]) use ACT=1 (X_YZ) -> round square scale, NOT 2.85:1 oval!
        let gekko = store.load_skill_by_action_id(7481).unwrap();
        let gekko_c0 = gekko
            .avfx_triggers
            .iter()
            .find(|t| t.trigger.path.ends_with("2kt_ws05c0t.avfx"))
            .expect("Gekko main AVFX missing");
        let moon_pt = &gekko_c0.doc.particles[8];
        let moon_scl = moon_pt.scl.evaluate(0.0, [1.0; 3]);
        assert!(
            (moon_scl[0] - 2.85).abs() < 0.05 && (moon_scl[1] - 2.85).abs() < 0.05,
            "Gekko full moon must be square via ACT=1 (X_YZ), got {moon_scl:?}"
        );
        let halo_pt = &gekko_c0.doc.particles[7];
        let halo_scl = halo_pt.scl.evaluate(0.0, [1.0; 3]);
        assert!(
            (halo_scl[0] - 4.5).abs() < 0.05 && (halo_scl[1] - 4.5).abs() < 0.05,
            "Gekko moon halo must be square via ACT=1 (X_YZ), got {halo_scl:?}"
        );
        assert_eq!(
            halo_pt.tc2.color_calc,
            crate::avfx::parser::TexColorCalc::None,
            "Gekko halo TC2 uses TCCT=5 (alpha-only)"
        );

        // 2. Verify Midare (7487) Moon cylinder (pt[9]) uses ACT=3 (X_Z -> Z == X) and TCCT=5 (alpha-only).
        let midare = store.load_skill_by_action_id(7487).unwrap();
        let midare_c2 = midare
            .avfx_triggers
            .iter()
            .find(|t| t.trigger.path.ends_with("mgc_2kt001c2t.avfx"))
            .expect("Midare c2t AVFX missing");
        let mid_moon = &midare_c2.doc.particles[9];
        let mid_scl = mid_moon.scl.evaluate(0.0, [1.0; 3]);
        assert!(
            (mid_scl[0] - mid_scl[2]).abs() < 1e-4 && (mid_scl[1] - 9.0).abs() < 0.1,
            "Midare moon cylinder must apply ACT=3 (Z=X), got {mid_scl:?}"
        );
        assert_eq!(
            mid_moon.tc2.color_calc,
            crate::avfx::parser::TexColorCalc::None,
            "Midare moon cylinder TC2 uses TCCT=5"
        );

        // 3. Verify `trigger_skill_for_anim` holds during HKB launch latency and preserves raw Yukikaze TMB timing (11f)!
        let yuki = store.load_skill_by_action_id(TEST_ACTION_YUKIKAZE).unwrap();
        let mut player = crate::avfx::sim::AvfxPlayer::new();
        player.trigger_skill_for_anim(&yuki, glam::Vec3::ZERO, glam::Vec3::Z);
        // Simulate 8 frames (~133ms) of HKB launch latency BEFORE anim_id starts: ZERO effects should spawn yet!
        for _ in 0..8 {
            player.update(1.0 / 60.0, glam::Vec3::ZERO, glam::Vec3::Z);
        }
        assert_eq!(
            player.stats().active_effects,
            0,
            "anim-synced cast must hold at t=0 during HKB launch transition"
        );
        // Bind live anim_id=29030605 and sync play_time=0.05s (1.5f): only time=0f common trigger fires, NOT time=11f main slash!
        assert!(player.bind_active_skill_anim(TEST_ACTION_YUKIKAZE, 29030605) >= 1);
        player.sync_external_anim(29030605, 0.05);
        player.update(1.0 / 60.0, glam::Vec3::ZERO, glam::Vec3::Z);
        assert_eq!(
            player.stats().active_effects,
            1,
            "only t=0f common trigger should fire at play_time=0.05s (main slash waits until 11f=0.367s)"
        );
        // Advance external play_time to 0.40s (12f > 11f): main slash trigger (2kt_ws04c0t) now spawns!
        player.sync_external_anim(29030605, 0.40);
        player.update(1.0 / 60.0, glam::Vec3::ZERO, glam::Vec3::Z);
        assert_eq!(
            player.stats().active_effects,
            2,
            "main Yukikaze slash trigger must spawn at raw TMB frame 11 (0.367s)"
        );

        // 4. Verify Yukikaze 2nd-hit ice spear (`2kt_ws04c1t.avfx`) parses official FFXIV `PICd` & `LoDr`:
        //    em[2] -> em[1] has PICd=3 (AllInitial -> inherits initial parent transform),
        //    em[1] -> pt[4] has PICd=2 (AllAlways) + LoDr=1 (aligns spear along Modl[0] VEmt -Z normal -> tip points +Z!).
        let ws04c1 = yuki
            .avfx_triggers
            .iter()
            .find(|t| t.trigger.path.ends_with("2kt_ws04c1t.avfx"))
            .expect("Yukikaze 2nd-hit AVFX missing");
        let em2_to_em1 = ws04c1.doc.emitters[2]
            .child_emitters
            .iter()
            .find(|c| c.target_idx == 1)
            .expect("em[2] -> em[1] child link missing");
        assert_eq!(em2_to_em1.parent_influence_coord, 3);
        assert!(em2_to_em1.influence_rot, "PICd=3 (AllInitial) inherits initial parent rotation");
        let em1_to_pt4 = ws04c1.doc.emitters[1]
            .particles
            .iter()
            .find(|p| p.target_idx == 4)
            .expect("em[1] -> pt[4] particle link missing");
        assert_eq!(em1_to_pt4.parent_influence_coord, 2);
        assert_eq!(em1_to_pt4.local_direction, 1, "em[1] -> pt[4] must parse LoDr=1 for VEmt normal alignment");
        assert!(em1_to_pt4.influence_rot, "PICd=2 (AllAlways) inherits em[1] rotation");
    }

    #[test]
    fn all_26_sam_skills_have_zero_unsupported_particles_or_binders() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).unwrap();
        let summary = store.preload_skills(&TEST_SAMPLE_ACTION_IDS, &TEST_CAST_ENTRIES);
        assert!(
            summary.unsupported_notes.is_empty(),
            "all 26 M2 SAM skills should now parse with 0 unsupported particles/binders, got: {:?}",
            summary.unsupported_notes
        );
    }

    #[test]
    fn cast_sheathe_decal_renders_and_fades_cleanly_on_cancel() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).unwrap();
        let _ = store.preload_skills(&TEST_SAMPLE_ACTION_IDS, &TEST_CAST_ENTRIES);
        let iai_cast = store
            .get_skill(TEST_ACTION_CAST_FROST)
            .expect("7867 cast-sheathe must be preloaded");
        let mut player = crate::avfx::sim::AvfxPlayer::new();
        player.trigger_skill(&iai_cast, glam::Vec3::ZERO, glam::Vec3::Z);
        let mut peak_decals = 0usize;
        for f in 1..=15u64 {
            player.update(1.0 / 30.0, glam::Vec3::ZERO, glam::Vec3::Z);
            let sub = player.build_frame_submission(
                &store,
                true,
                true,
                glam::Mat4::IDENTITY,
                glam::Vec3::X,
                glam::Vec3::Y,
                glam::Vec3::ZERO,
                glam::Vec3::Z,
                0.00002,
                f,
            );
            peak_decals = peak_decals.max(sub.decals.len());
        }
        assert!(
            peak_decals >= 2,
            "7867 cast-sheathe must emit deferred DecalRing frost ground circles, got peak_decals={peak_decals}"
        );
        player.cancel_skill_casts(TEST_ACTION_CAST_FROST);
        // `mgc_2kt001c1t` `Trgr[1] -> TmLn[2]` schedules native `ULLP@0 + KILL(20f)@0` (0.67s fade).
        for _ in 0..8 {
            player.update(0.09, glam::Vec3::ZERO, glam::Vec3::Z);
        }
        assert_eq!(
            player.stats().active_effects,
            0,
            "7867 cast-sheathe ground decals must fade out cleanly on cancel/roll"
        );
    }

    #[test]
    fn bc7_shoha_textures_decode_cleanly_and_aoe_skills_load_authentic_hit_vfx() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).unwrap();
        let summary = store.preload_skills(&TEST_SAMPLE_ACTION_IDS, &TEST_CAST_ENTRIES);
        assert!(summary.failed_skills.is_empty());

        // 1. Verify EVERY referenced texture across all 26+1 M2 SAM skills decoded cleanly (0 white-square fallbacks!),
        //    specifically including Shoha's BC7 (`0x6432`) textures `elc_pt02at_bc7.atex` and `line008bx_bc7.atex`.
        let mut missing_tex = Vec::new();
        let mut bc7_count = 0usize;
        for &aid in TEST_SAMPLE_ACTION_IDS
            .iter()
            .chain([TEST_ACTION_CAST_FROST, TEST_ACTION_CAST_COMMON].iter())
        {
            let sk = store.get_skill(aid).expect("preloaded skill");
            for trig in &sk.avfx_triggers {
                for tp in &trig.doc.textures {
                    match store.get_texture(tp) {
                        Some(tex) => {
                            if tex.is_bc7 {
                                bc7_count += 1;
                                assert!(!tex.mips.is_empty(), "BC7 texture {tp} must have >= 1 mip");
                            }
                        }
                        None => missing_tex.push(format!("{aid}:{tp}")),
                    }
                }
            }
        }
        assert!(
            missing_tex.is_empty(),
            "all referenced SAM AVFX textures (including BC7) must decode cleanly, missing: {missing_tex:?}"
        );
        assert!(bc7_count >= 2, "Shoha BC7 textures must be decoded via hardware BC7 path");

        // 2. Verify AoE skills load their authentic FFXIV `Action.col8` (`ActionTimelineHit`) hit VFX
        //    instead of sharing a single Hakaze fallback hit effect.
        let expected_hit_vfx = [
            (7483u32, "2kt_ws07t0t.avfx"),
            (7484u32, "2kt_ws08t0t.avfx"),
            (7485u32, "2kt_ws09t0t.avfx"),
            (7488u32, "mgc_2kt002t0t.avfx"),
            (16485u32, "mgc_2kt002t0t.avfx"),
        ];
        for (aid, suffix) in expected_hit_vfx {
            let sk = store.get_skill(aid).expect("AoE skill preloaded");
            let has_authentic_hit = sk
                .avfx_triggers
                .iter()
                .any(|t| t.trigger.actor_type == 2 && t.trigger.path.ends_with(suffix));
            assert!(
                has_authentic_hit,
                "Action {aid} must resolve authentic ActionTimelineHit VFX ending in '{suffix}', got: {:?}",
                sk.avfx_triggers.iter().map(|t| (&t.trigger.path, t.trigger.actor_type)).collect::<Vec<_>>()
            );
        }
    }
}
