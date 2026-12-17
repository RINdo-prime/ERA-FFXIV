use super::*;

#[test]
fn real_cn_transition_uses_caster_prop_clip_and_separate_palette() {
    let Some(mut store) = crate::companion_3d::tests::open_store() else {
        assert_ne!(
            std::env::var("ERA_REQUIRE_LOCAL_ASSETS").as_deref(),
            Ok("1")
        );
        return;
    };
    let path = "chara/action/magic/swl_summon/mgc035.tmb";
    let root = glam::Mat4::from_translation(Vec3::new(10.0, 2.0, -3.0));
    let a = store.load_attachment(path).unwrap().expect("C043 + C203");
    assert_eq!((a.cue.start, a.cue.duration, a.anim_start), (1, 54, 2));
    assert_eq!(a.pap.clips[a.clip].name, "cbbw_mgc_sch_3f");
    assert_eq!(a.bundle.mdl.lod0_meshes.len(), 1);
    assert_eq!(a.bundle.mdl.bone_names.len(), 12);
    assert_eq!(a.bundle.skeleton.bone_names.len(), 14);
    assert!(a.bundle.mdl_to_skel_bone.iter().all(|&i| i > 0));
    let mut widths = Vec::new();
    for f in 0..=56 {
        let draw = store.transition_draw(path, f as f32, root);
        assert_eq!(draw.is_some(), (1..55).contains(&f));
        let Some(d) = draw else { continue };
        assert!(d.skin_world_mats.iter().all(|m| m.is_finite()));
        let center = |i: usize| {
            let bi = d.bundle.mdl_to_skel_bone[i];
            let bind = d.bundle.skeleton.inverse_bind_mats[bi].inverse();
            (d.skin_world_mats[i] * bind).w_axis.truncate()
        };
        assert!(center(0).x < 10.0 && center(3).x > 10.0);
        if [2, 30, 50].contains(&f) {
            widths.push(center(3).x - center(0).x);
        }
    }
    eprintln!("[A2] wing prop C043 [1,55) C203 f2, f2/30/50 x spans {widths:?}");
    for (w, expected) in widths.iter().zip([4.26, 2.83, 2.12]) {
        assert!((w - expected).abs() < 0.03);
    }
    let pet = store
        .ensure_model(crate::companion::CompanionModel::Eos)
        .unwrap();
    assert_ne!(pet.model, a.bundle.model);
    assert!(store.transition_draw("", 5.0, root).is_none());
}
