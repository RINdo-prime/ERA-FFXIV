//! Regression cases from the 2026-12-13 CN client audit.
use super::*;
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;
use std::path::Path;

fn assets() -> Option<AvfxAssetStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        assert_ne!(
            std::env::var("ERA_REQUIRE_LOCAL_ASSETS").as_deref(),
            Ok("1")
        );
        return None;
    }
    Some(AvfxAssetStore::open(root).unwrap())
}

#[test]
fn native_right_key_dispatch_and_quantized_hermite_weights() {
    let Some(mut s) = assets() else { return };
    // Constants computed independently from the packed keys and the CN
    // dispatch table. The first case is a spline -> linear boundary.
    let blade = s
        .ensure_avfx("vfx/ws/2kt_ws_s01/eff/2kt_ws01t0t.avfx")
        .unwrap();
    let wind = s
        .ensure_avfx("vfx/action/mgc_2rp_w05/eff/mgc_rp_w05c0h.avfx")
        .unwrap();
    let broil = s
        .ensure_avfx("vfx/action/mgc_swl_mgc014/eff/mgc_swl014c0k1.avfx")
        .unwrap();
    let spread = s
        .ensure_avfx("vfx/action/ab_swl_abl054/eff/ab_swl054t0g.avfx")
        .unwrap();
    for (curve, frame, expected) in [
        (&blade.particles[0].scl.x, 2.75, 0.464651),
        (&wind.binders[0].carry_over_factor, 6.0, 0.3899383),
        (&broil.binders[2].carry_over_factor, 10.0, 0.761942),
        (&spread.particles[0].scl.x, 3.25, 0.4359049),
    ] {
        assert!((curve.evaluate(frame, 0.0) - expected).abs() < 1e-5);
    }
}

#[test]
fn repeated_animation_only_owns_the_new_cast_and_its_attachments() {
    let Some(mut s) = assets() else { return };
    s.preload_skills(&[7477], &[]);
    s.preload_caster_skills(&[7507, 7503], &[], Some(35));
    s.preload_caster_skills(&[25865], &[], Some(28));
    let (o, f) = (Vec3::ZERO, Vec3::NEG_Z);
    for (id, anim) in [
        (7477, 701001),
        (7507, 702009),
        (7503, 702007),
        (25865, 703001),
    ] {
        let skill = s.get_skill(id).unwrap();
        let mut p = AvfxPlayer::new();
        p.set_hit_driven_target_vfx(true);
        p.set_live_target(Some(f * 10.), 1.8);
        let first = p.trigger_skill_for_anim(&skill, o, f);
        assert_eq!(p.bind_active_skill_anim(id, anim), 1);
        for i in 1..=90 {
            p.sync_external_anim(anim, i as f32 / 60.);
            p.update(1. / 60., o, f);
        }
        let old = |p: &AvfxPlayer| {
            p.active_effect_timelines()
                .into_iter()
                .filter(|t| t.cast_id == first && !t.is_detached)
                .map(|t| t.frame_30fps)
                .collect::<Vec<_>>()
        };
        let before = old(&p);
        assert!(!before.is_empty() && before.iter().all(|x| *x > 0.0));
        let second = p.trigger_skill_for_anim(&skill, o, f);
        assert_eq!(p.bind_active_skill_anim(id, anim), 1);
        p.sync_external_anim(anim, 0.);
        assert_eq!(old(&p), before);
        assert_eq!(
            p.find_cast_timeline(second).unwrap().bound_anim_id,
            Some(anim)
        );
        p.update(1. / 60., o, f);
        assert!(old(&p).iter().zip(before).all(|(a, b)| *a > b));
    }
}

#[test]
fn fixed_ground_lb_has_no_capacity_drops_including_the_full_flash() {
    let Some(mut s) = assets() else { return };
    s.preload_caster_skills(&[7862], &[], Some(35));
    let sk = s.get_skill(7862).unwrap();
    let (o, f) = (Vec3::ZERO, Vec3::NEG_Z);
    let vp = Mat4::perspective_infinite_reverse_rh(1., 1.78, 0.1)
        * Mat4::look_to_rh(Vec3::new(0., 2.2, 4.5), f, Vec3::Y);
    let mut p = AvfxPlayer::new();
    p.set_hit_driven_target_vfx(true);
    p.trigger_skill_at_ground_point(&sk, o, f, f * 10., true);
    p.bind_active_skill_anim(7862, 702034);
    let mut peak = 0;
    for t in 1..=720 {
        if t <= 360 {
            p.sync_external_anim(702034, (t - 1) as f32 / 60.);
        }
        p.update(1. / 60., o, f);
        let sub = p.build_frame_submission(&s, true, true, vp, Vec3::X, Vec3::Y, o, f, 0., t);
        assert_eq!(sub.rejected_vertices, 0, "dropped geometry at {t}");
        assert_eq!(
            sub.vertices.len(),
            sub.batches
                .iter()
                .map(|b| b.vertex_count as usize)
                .sum::<usize>()
        );
        peak = peak.max(sub.vertices.len());
        if t == 262 {
            assert!(sub.vertices.len() >= 95_730);
        }
    }
    assert!(peak >= 98_532 && peak <= MAX_AVFX_VERTICES);
    assert_eq!(p.stats().active_effects, 0);
}

#[test]
fn finite_bursts_reach_the_authored_count_including_staggered_items() {
    let Some(mut s) = assets() else { return };
    s.preload_skills(&[25780, 36964], &[]);
    s.preload_caster_skills(&[204, 7510, 7521, 16526, 37006], &[], Some(35));
    s.preload_caster_skills(&[186, 37013], &[], Some(28));
    let (o, f) = (Vec3::ZERO, Vec3::NEG_Z);
    let mut checked = 0;
    for id in [25780, 36964, 204, 7510, 7521, 16526, 37006, 186, 37013] {
        let sk = s.get_skill(id).unwrap();
        let mut p = AvfxPlayer::new();
        p.set_live_target(Some(f * 10.), 1.8);
        p.trigger_skill(&sk, o, f);
        let mut found = std::collections::BTreeMap::new();
        for _ in 0..540 {
            p.update(1. / 60., o, f);
            for effect in &p.effects {
                for em in &effect.emitters {
                    let def = &effect.doc.emitters[em.emit_idx];
                    for (i, item) in def.particles.iter().enumerate() {
                        if !item.enabled || item.create_count <= 8 || item.create_time != 1 {
                            continue;
                        }
                        let entry = found
                            .entry((effect.effect_path.clone(), em.emit_idx, i))
                            .or_insert((item.create_count, 0));
                        entry.1 = entry.1.max(em.spawned_item_counts[i]);
                    }
                }
            }
        }
        assert!(!found.is_empty(), "missing burst for {id}");
        for (key, (authored, actual)) in &found {
            assert_eq!(actual, authored, "{id} {key:?}");
        }
        checked += found.len();
    }
    assert_eq!(checked, 13);
}

#[test]
fn hitch_preserves_free_clock_without_double_advancing_bound_samples() {
    let Some(mut s) = assets() else { return };
    let sk = s.load_skill_by_action_id(7477).unwrap();
    let (o, f) = (Vec3::ZERO, Vec3::NEG_Z);
    let mut p = AvfxPlayer::new();
    let free = p.trigger_skill(&sk, o, f);
    let bound = p.trigger_skill_bound(&sk, o, f, Some(701001));
    p.sync_external_anim(701001, 0.4);
    p.update(13. / 60., o, f);
    assert!((p.find_cast_timeline(free).unwrap().frame_30fps - 6.5).abs() < 1e-4);
    assert!((p.find_cast_timeline(bound).unwrap().frame_30fps - 12.).abs() < 1e-4);
}

#[test]
fn skin_aura_is_identified_and_reported_up_to_the_transition() {
    let Some(mut s) = assets() else { return };
    let skill = s
        .load_tmb_skill("chara/action/magic/swl_summon/mgc035.tmb", None, &[])
        .unwrap();
    assert!(skill
        .unsupported_notes
        .iter()
        .any(|n| n.contains("mgc_swl035c1x.avfx") && n.contains("ModelSkin")));
    for path in [
        "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c1x.avfx",
        "vfx/common/eff/mgc_swl035_off01x.avfx",
    ] {
        let doc = s.ensure_avfx(path).unwrap();
        let pt = &doc.particles[0];
        assert_eq!(pt.variety, ParticleVariety::ModelSkin);
        assert_eq!(pt.aura_targets, 3);
        assert_eq!(pt.fresnel_type, 1);
        assert!(!pt.fresnel_curve.keys.is_empty());
    }
}
