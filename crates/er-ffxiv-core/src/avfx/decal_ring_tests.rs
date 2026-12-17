//! Real CN FFXIV asset regression tests for `PrVT=11 DecalRing` `Data.WID * 2.0`
//! normalization and native radial UV polarity (`+0.5` inner -> `-0.5` outer)
//! while preserving calibrated `isTargetRing` and `Omen` behavior (Invariant #23).

use std::f32::consts::PI;
use std::path::Path;

use glam::{Mat4, Vec3};

use super::*;
use crate::combat::target::TargetPositional;
use crate::ring_pass::TargetRingDraw;
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;

fn open_cn_store() -> Option<AvfxAssetStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        if std::env::var("ERA_REQUIRE_LOCAL_ASSETS").as_deref() == Ok("1") {
            panic!("ERA_REQUIRE_LOCAL_ASSETS=1 but CN FFXIV SqPack missing at {DEFAULT_FFXIV_ROOT}");
        }
        return None;
    }
    Some(AvfxAssetStore::open(root).expect("open CN FFXIV SqPack"))
}

fn address_coord_1d(v: f32, mode: u8) -> f32 {
    match mode {
        // Wrap
        0 => v.rem_euclid(1.0),
        // Clamp
        1 => v.clamp(0.0, 1.0),
        // Mirror
        2 => {
            let p = v.rem_euclid(2.0);
            if p <= 1.0 { p } else { 2.0 - p }
        }
        _ => v.clamp(0.0, 1.0),
    }
}

fn split_uv_mode(mode: UvAddressMode) -> (u8, u8) {
    match mode {
        UvAddressMode::Wrap => (0, 0),
        UvAddressMode::Clamp => (1, 1),
        UvAddressMode::Mirror => (2, 2),
        UvAddressMode::WrapUClampV => (0, 1),
        UvAddressMode::ClampUWrapV => (1, 0),
        UvAddressMode::WrapUMirrorV => (0, 2),
        UvAddressMode::MirrorUWrapV => (2, 0),
        UvAddressMode::ClampUMirrorV => (1, 2),
        UvAddressMode::MirrorUClampV => (2, 1),
    }
}

fn xform_uv(raw_uv: [f32; 2], xf: DecalUvTransform) -> [f32; 2] {
    let (s, c) = xf.rot_rad.sin_cos();
    let rx = raw_uv[0] * c - raw_uv[1] * s;
    let ry = raw_uv[0] * s + raw_uv[1] * c;
    [
        rx * xf.scale[0] + xf.scroll[0] + 0.5,
        ry * xf.scale[1] + xf.scroll[1] + 0.5,
    ]
}

fn sample_tex_bilinear(
    tex: &DecodedAvfxTexture,
    uv: [f32; 2],
    mode: UvAddressMode,
) -> [f32; 4] {
    assert!(
        !tex.is_bc7,
        "expected RGBA8 decoded texture for CPU decal_ps probe, got BC7: {}",
        tex.path
    );
    let (w, h, ref rgba) = tex.mips[0];
    let (mu, mv) = split_uv_mode(mode);
    let u = address_coord_1d(uv[0], mu);
    let v = address_coord_1d(uv[1], mv);
    let fx = u * w as f32 - 0.5;
    let fy = v * h as f32 - 0.5;
    let x0_i = fx.floor() as i32;
    let y0_i = fy.floor() as i32;
    let tx = fx - x0_i as f32;
    let ty = fy - y0_i as f32;

    let wrap_idx = |i: i32, len: u32, m: u8| -> usize {
        let n = len as i32;
        match m {
            0 => i.rem_euclid(n) as usize,
            2 => {
                let p = i.rem_euclid(2 * n);
                (if p < n { p } else { 2 * n - 1 - p }) as usize
            }
            _ => i.clamp(0, n - 1) as usize,
        }
    };

    let fetch = |xi: i32, yi: i32| -> [f32; 4] {
        let x = wrap_idx(xi, w, mu);
        let y = wrap_idx(yi, h, mv);
        let idx = (y * w as usize + x) * 4;
        [
            rgba[idx] as f32 / 255.0,
            rgba[idx + 1] as f32 / 255.0,
            rgba[idx + 2] as f32 / 255.0,
            rgba[idx + 3] as f32 / 255.0,
        ]
    };

    let c00 = fetch(x0_i, y0_i);
    let c10 = fetch(x0_i + 1, y0_i);
    let c01 = fetch(x0_i, y0_i + 1);
    let c11 = fetch(x0_i + 1, y0_i + 1);
    let mut out = [0.0f32; 4];
    for ch in 0..4 {
        let top = c00[ch] * (1.0 - tx) + c10[ch] * tx;
        let bot = c01[ch] * (1.0 - tx) + c11[ch] * tx;
        out[ch] = top * (1.0 - ty) + bot * ty;
    }
    out
}

fn apply_channel_decoded(col: &mut [f32; 4], t: [f32; 4], ch_mode: u8) {
    let c = ch_mode >> 2;
    let a = ch_mode & 3;
    match c {
        0 => {
            col[0] *= t[0];
            col[1] *= t[1];
            col[2] *= t[2];
        }
        1 => {
            let base_luma = (col[0].max(col[1]).max(col[2]) * 2.0).clamp(0.0, 1.0);
            let w = t[3] * (col[3] * col[3]).clamp(0.0, 1.0) * base_luma;
            col[0] += t[0] * w;
            col[1] += t[1] * w;
            col[2] += t[2] * w;
        }
        2 => {
            col[0] = (col[0] - t[0]).max(0.0);
            col[1] = (col[1] - t[1]).max(0.0);
            col[2] = (col[2] - t[2]).max(0.0);
        }
        3 => {
            col[0] = col[0].max(t[0]);
            col[1] = col[1].max(t[1]);
            col[2] = col[2].max(t[2]);
        }
        4 => {
            col[0] = col[0].min(t[0]);
            col[1] = col[1].min(t[1]);
            col[2] = col[2].min(t[2]);
        }
        _ => {}
    }
    match a {
        0 => col[3] *= t[3],
        1 => col[3] = col[3].max(t[3]),
        2 => col[3] = col[3].min(t[3]),
        _ => {}
    }
}

/// Exact CPU mirror of `decal_ps.hlsl` + `common_samplers.hlsl::eval_avfx_layers`
/// at normalized radial distance `r ∈ [0, 1]` and azimuth fraction `ang_f ∈ [0, 1)`.
fn eval_decal_ps_rgba(
    dec: &AvfxDecalDraw,
    store: &AvfxAssetStore,
    r: f32,
    ang_f: f32,
    native_polarity: bool,
    ring_width_override: Option<f32>,
) -> [f32; 4] {
    let wid = ring_width_override.unwrap_or(dec.ring_width).max(0.04);
    let r_in = 1.0 - wid;
    if r < r_in || r > 1.0 || ang_f > dec.ring_fan {
        return [0.0; 4];
    }
    let rad_u = if !native_polarity || dec.is_target_ring {
        ((r - r_in) / wid) - 0.5
    } else {
        0.5 - ((r - r_in) / wid)
    };
    let raw_uv = [rad_u, ang_f - 0.5];

    let mut uv1 = xform_uv(raw_uv, dec.uv1_xform);
    let mut uv2 = xform_uv(raw_uv, dec.uv2_xform);
    let mut uv3 = xform_uv(raw_uv, dec.uv3_xform);
    let mut uv4 = xform_uv(raw_uv, dec.uv4_xform);
    let uv_td = xform_uv(raw_uv, dec.uv_td_xform);

    if let Some(ref td_path) = dec.td_path {
        if dec.td_power.abs() > 1e-4 {
            if let Some(td_tex) = store.get_texture(td_path) {
                let td_s = sample_tex_bilinear(&td_tex, uv_td, dec.td_mode);
                let disp = [(td_s[0] - 0.5) * dec.td_power, (td_s[1] - 0.5) * dec.td_power];
                let inv1 = [
                    1.0 / dec.uv1_xform.scale[0].abs().max(1.0),
                    1.0 / dec.uv1_xform.scale[1].abs().max(1.0),
                ];
                let inv2 = [
                    1.0 / dec.uv2_xform.scale[0].abs().max(1.0),
                    1.0 / dec.uv2_xform.scale[1].abs().max(1.0),
                ];
                if (dec.td_affect_mask & 1) != 0 {
                    uv1[0] += disp[0] * inv1[0];
                    uv1[1] += disp[1] * inv1[1];
                }
                if (dec.td_affect_mask & 2) != 0 {
                    uv2[0] += disp[0] * inv2[0];
                    uv2[1] += disp[1] * inv2[1];
                }
                if (dec.td_affect_mask & 4) != 0 {
                    uv3[0] += disp[0];
                    uv3[1] += disp[1];
                }
                if (dec.td_affect_mask & 8) != 0 {
                    uv4[0] += disp[0];
                    uv4[1] += disp[1];
                }
            }
        }
    }

    let mut t1 = [1.0f32; 4];
    if let Some(ref p1) = dec.tex1_path {
        let tex1 = store.get_texture(p1).expect("tex1 decoded in store");
        t1 = sample_tex_bilinear(&tex1, uv1, dec.uv1_mode);
    }
    if dec.color_to_alpha_1 {
        t1[3] = t1[0].max(t1[1]).max(t1[2]).clamp(0.0, 1.0);
    }
    let mut col = [
        dec.color[0] * t1[0],
        dec.color[1] * t1[1],
        dec.color[2] * t1[2],
        dec.color[3] * t1[3],
    ];
    if col[3] <= 0.004 {
        return col;
    }

    let layers = [
        (&dec.tex2_path, uv2, dec.uv2_mode, dec.color_to_alpha_2, dec.tc2_ch_mode),
        (&dec.tex3_path, uv3, dec.uv3_mode, dec.color_to_alpha_3, dec.tc3_ch_mode),
        (&dec.tex4_path, uv4, dec.uv4_mode, dec.color_to_alpha_4, dec.tc4_ch_mode),
    ];
    for (tp, uv, mode, c2a, ch_mode) in layers {
        if let Some(ref path) = tp {
            let tex = store.get_texture(path).expect("layer tex decoded in store");
            let mut t = sample_tex_bilinear(&tex, uv, mode);
            if c2a {
                t[3] = t[0].max(t[1]).max(t[2]).clamp(0.0, 1.0);
            }
            apply_channel_decoded(&mut col, t, ch_mode);
            if col[3] <= 0.004 {
                return col;
            }
        }
    }
    col
}

fn avg_alpha_64(
    decals: &[&AvfxDecalDraw],
    store: &AvfxAssetStore,
    r: f32,
    native_polarity: bool,
    wid_scale_factor: f32,
) -> f32 {
    const N: usize = 64;
    let mut total = 0.0f32;
    for d in decals {
        let wid_override = if (wid_scale_factor - 1.0).abs() > 1e-4 {
            Some((d.ring_width * wid_scale_factor).clamp(0.05, 0.98))
        } else {
            None
        };
        let mut sum = 0.0f32;
        for k in 0..N {
            let ang_f = k as f32 / N as f32;
            sum += eval_decal_ps_rgba(d, store, r, ang_f, native_polarity, wid_override)[3];
        }
        total += sum / N as f32;
    }
    total
}

#[test]
fn w12d_r2_tendo_cast_decal_ring_wid_x2_and_native_radial_polarity() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    const CAST_CACHE_ID: u32 = 907_872;
    let skill = store
        .load_direct_avfx(CAST_CACHE_ID, "vfx/common/eff/mgc_2kt011c0x.avfx", "Tendo Cast")
        .expect("load vfx/common/eff/mgc_2kt011c0x.avfx");
    let doc = &skill.avfx_triggers[0].doc;

    // Confirm real CN asset structure: Ptcl[4/17/18/19] are DecalRing with WID=0.5,
    // Tex[14]=bis_mask_grd01c.atex and Tex[15]=mask_rock02at.atex.
    assert!(
        doc.textures.get(14).is_some_and(|p| p.ends_with("bis_mask_grd01c.atex")),
        "mgc_2kt011c0x Tex[14] must be bis_mask_grd01c.atex, got {:?}",
        doc.textures.get(14)
    );
    assert!(
        doc.textures.get(15).is_some_and(|p| p.ends_with("mask_rock02at.atex")),
        "mgc_2kt011c0x Tex[15] must be mask_rock02at.atex, got {:?}",
        doc.textures.get(15)
    );
    for idx in [4usize, 17, 18, 19] {
        assert_eq!(
            doc.particles[idx].variety,
            ParticleVariety::DecalRing,
            "mgc_2kt011c0x Ptcl[{idx}] must be DecalRing"
        );
    }

    let sample_at = |steps: usize, dt: f32| -> Vec<AvfxDecalDraw> {
        let mut player = AvfxPlayer::new();
        let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::NEG_Z);
        player.set_live_skeleton(skel);
        player.trigger_cast_skill(&skill, Vec3::ZERO, Vec3::NEG_Z);
        for _ in 0..steps {
            player.update(dt, Vec3::ZERO, Vec3::NEG_Z);
        }
        let sub = player.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::NEG_Z,
            dt,
            steps as u64,
        );
        sub.decals
    };

    let has_mask_tex = |d: &AvfxDecalDraw| -> bool {
        [&d.tex1_path, &d.tex2_path, &d.tex3_path, &d.tex4_path]
            .iter()
            .any(|opt| {
                opt.as_deref().is_some_and(|p| {
                    p.ends_with("bis_mask_grd01c.atex") || p.ends_with("mask_rock02at.atex")
                })
            })
    };

    // 1) f = 6.3 (0.21s): 21 steps of 0.01s
    let decals_63 = sample_at(21, 0.01);
    for (i, d) in decals_63.iter().enumerate() {
        println!(
            "  f=6.3 decal[{i}]: ring={} wid={:.3} a={:.3} t1={:?} t2={:?} t3={:?} t4={:?} td={:?}",
            d.is_ring, d.ring_width, d.color[3], d.tex1_path, d.tex2_path, d.tex3_path, d.tex4_path, d.td_path
        );
    }
    let rings_63: Vec<&AvfxDecalDraw> = decals_63
        .iter()
        .filter(|d| d.is_ring && !d.is_target_ring && has_mask_tex(d))
        .collect();
    assert!(
        !rings_63.is_empty(),
        "mgc_2kt011c0x must emit Ptcl[4/17/18/19] DecalRing draws at f=6.3 (0.21s), total decals={}",
        decals_63.len()
    );
    for (i, d) in rings_63.iter().enumerate() {
        assert!(
            d.ring_width >= 0.99,
            "f=6.3 DecalRing[{i}] ring_width must be >= 0.99 (r_in <= 0.01), got {}",
            d.ring_width
        );
    }

    let b63_05 = avg_alpha_64(&rings_63, &store, 0.05, false, 0.5);
    let b63_95 = avg_alpha_64(&rings_63, &store, 0.95, false, 0.5);
    let b63_99 = avg_alpha_64(&rings_63, &store, 0.99, false, 0.5);
    let a63_05 = avg_alpha_64(&rings_63, &store, 0.05, true, 1.0);
    let a63_95 = avg_alpha_64(&rings_63, &store, 0.95, true, 1.0);
    let a63_99 = avg_alpha_64(&rings_63, &store, 0.99, true, 1.0);
    println!(
        "DECAL_RING mgc_2kt011c0x f=6.3 (n={}) | BEFORE(wid=0.50,inv) r0.05={b63_05:.4} r0.95={b63_95:.4} r0.99={b63_99:.4} | AFTER(wid={:.3},nat) r0.05={a63_05:.4} r0.95={a63_95:.4} r0.99={a63_99:.4}",
        rings_63.len(),
        rings_63[0].ring_width
    );
    assert!(
        a63_05 > 0.20,
        "f=6.3 center core avgA(r=0.05) must be > 0.20, got {a63_05:.4} (BEFORE={b63_05:.4})"
    );
    assert!(
        a63_95 < 0.01 && a63_99 < 0.01,
        "f=6.3 outer rim avgA(r=0.95..0.99) must be < 0.01 (no hard-cut ring), got r0.95={a63_95:.4} r0.99={a63_99:.4} (BEFORE r0.99={b63_99:.4})"
    );

    // Verify per-layer metrics too: each active DecalRing has center > 0.20 and outer < 0.01 at f=6.3.
    for (i, d) in rings_63.iter().enumerate() {
        let la05 = avg_alpha_64(&[*d], &store, 0.05, true, 1.0);
        let la95 = avg_alpha_64(&[*d], &store, 0.95, true, 1.0);
        let la99 = avg_alpha_64(&[*d], &store, 0.99, true, 1.0);
        assert!(
            la05 > 0.20 && la95 < 0.01 && la99 < 0.01,
            "f=6.3 layer[{i}] must have center > 0.20 & outer < 0.01, got r0.05={la05:.4} r0.95={la95:.4} r0.99={la99:.4}"
        );
    }

    // 2) f = 29.0: 29 steps of 1/30s
    let decals_29 = sample_at(29, 1.0 / 30.0);
    for (i, d) in decals_29.iter().enumerate() {
        println!(
            "  f=29.0 decal[{i}]: ring={} wid={:.3} a={:.3} t1={:?} t2={:?} t3={:?} t4={:?} td={:?}",
            d.is_ring, d.ring_width, d.color[3], d.tex1_path, d.tex2_path, d.tex3_path, d.tex4_path, d.td_path
        );
    }
    let rings_29: Vec<&AvfxDecalDraw> = decals_29
        .iter()
        .filter(|d| d.is_ring && !d.is_target_ring && has_mask_tex(d))
        .collect();
    assert!(
        !rings_29.is_empty(),
        "mgc_2kt011c0x must emit Ptcl[4/17/18/19] DecalRing draws at f=29.0"
    );
    for (i, d) in rings_29.iter().enumerate() {
        assert!(
            d.ring_width >= 0.99,
            "f=29.0 DecalRing[{i}] ring_width must be >= 0.99 (r_in <= 0.01), got {}",
            d.ring_width
        );
    }

    let b29_05 = avg_alpha_64(&rings_29, &store, 0.05, false, 0.5);
    let b29_40 = avg_alpha_64(&rings_29, &store, 0.40, false, 0.5);
    let b29_95 = avg_alpha_64(&rings_29, &store, 0.95, false, 0.5);
    let b29_99 = avg_alpha_64(&rings_29, &store, 0.99, false, 0.5);
    let a29_05 = avg_alpha_64(&rings_29, &store, 0.05, true, 1.0);
    let a29_20 = avg_alpha_64(&rings_29, &store, 0.20, true, 1.0);
    let a29_40 = avg_alpha_64(&rings_29, &store, 0.40, true, 1.0);
    let a29_95 = avg_alpha_64(&rings_29, &store, 0.95, true, 1.0);
    let a29_99 = avg_alpha_64(&rings_29, &store, 0.99, true, 1.0);
    println!(
        "DECAL_RING mgc_2kt011c0x f=29.0 (n={}) | BEFORE(wid=0.50,inv) r0.05={b29_05:.4} r0.40={b29_40:.4} r0.95={b29_95:.4} r0.99={b29_99:.4} | AFTER(wid={:.3},nat) r0.05={a29_05:.4} r0.20={a29_20:.4} r0.40={a29_40:.4} r0.95={a29_95:.4} r0.99={a29_99:.4}",
        rings_29.len(),
        rings_29[0].ring_width
    );
    assert!(
        a29_05 >= 1.15 && a29_20 >= 1.15 && a29_40 >= 1.15,
        "f=29.0 center r=0.05..0.40 must be fully revealed avgA >= 1.15, got r0.05={a29_05:.4} r0.20={a29_20:.4} r0.40={a29_40:.4}"
    );
    assert!(
        a29_95 < 0.01 && a29_99 < 0.01,
        "f=29.0 outer rim r>=0.95 must fade to < 0.01, got r0.95={a29_95:.4} r0.99={a29_99:.4}"
    );
}

#[test]
fn w12d_r2_general_1bf_ptcl2_and_iaijutsu_ice_ring_decal_polarity() {
    let Some(mut store) = open_cn_store() else {
        return;
    };

    // 1) general_1bf Ptcl[2] (Rot ≈ π): under native rad_u = 0.5 - (r - r_in)/wid,
    //    r=0.99 hits the bright outer rim and r=0.50 falls back to the dark interior.
    const OMEN_TEST_ID: u32 = 907_873;
    let omen = store
        .load_direct_avfx(OMEN_TEST_ID, "vfx/omen/eff/general_1bf.avfx", "General 1bf")
        .expect("load vfx/omen/eff/general_1bf.avfx");
    let omen_doc = &omen.avfx_triggers[0].doc;
    let pt2 = &omen_doc.particles[2];
    assert_eq!(pt2.variety, ParticleVariety::DecalRing);
    let rot_f15 = pt2
        .uv_sets
        .get(pt2.tc1.uv_set_idx)
        .map(|s| s.rot.evaluate(15.0, 0.0))
        .unwrap_or(0.0);
    assert!(
        (rot_f15.abs() - PI).abs() < 0.05,
        "general_1bf Ptcl[2] must have Rot ≈ ±π, got {rot_f15:.4}"
    );

    let mut p_omen = AvfxPlayer::new();
    let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::NEG_Z);
    p_omen.set_live_skeleton(skel);
    p_omen.trigger_skill(&omen, Vec3::ZERO, Vec3::NEG_Z);
    for _ in 0..15 {
        p_omen.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }
    let sub_omen = p_omen.build_frame_submission(
        &store,
        true,
        true,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::ZERO,
        Vec3::NEG_Z,
        1.0 / 30.0,
        15,
    );
    let omen_pt2_draws: Vec<&AvfxDecalDraw> = sub_omen
        .decals
        .iter()
        .filter(|d| {
            d.is_ring
                && !d.is_target_ring
                && d.blend_mode == AvfxBlendMode::Additive
                && (d.uv1_xform.rot_rad.abs() - PI).abs() < 0.05
        })
        .collect();
    assert!(
        !omen_pt2_draws.is_empty(),
        "general_1bf must emit Ptcl[2] Additive DecalRing with Rot ≈ π at f=15"
    );
    let omen_b50 = avg_alpha_64(&omen_pt2_draws, &store, 0.50, false, 0.5);
    let omen_b99 = avg_alpha_64(&omen_pt2_draws, &store, 0.99, false, 0.5);
    let omen_a50 = avg_alpha_64(&omen_pt2_draws, &store, 0.50, true, 1.0);
    let omen_a99 = avg_alpha_64(&omen_pt2_draws, &store, 0.99, true, 1.0);
    println!(
        "DECAL_RING general_1bf Ptcl[2] (wid={:.3}, rot={:.3}) | BEFORE r0.50={omen_b50:.4} r0.99={omen_b99:.4} | AFTER r0.50={omen_a50:.4} r0.99={omen_a99:.4}",
        omen_pt2_draws[0].ring_width,
        omen_pt2_draws[0].uv1_xform.rot_rad
    );
    assert!(
        omen_a99 > 0.25 && omen_a99 > omen_a50 * 3.0 && omen_a50 < 0.10,
        "general_1bf Ptcl[2] must highlight outer rim r=0.99 ({omen_a99:.4}) and fall to dark at r=0.50 ({omen_a50:.4})"
    );
    assert!(
        omen_b50 > omen_b99 * 3.0,
        "BEFORE inverted polarity sanity check: r=0.50 ({omen_b50:.4}) should have wrongly exceeded r=0.99 ({omen_b99:.4})"
    );

    // 2) vfx/common/eff/mgc_2kt001c1t.avfx Ptcl[3] (Samurai Iaijutsu ground frost ring):
    //    f=6..55 expands smoothly inner -> outer with zero outer hard-cut at r=0.99.
    const IAI_TEST_ID: u32 = 907_874;
    let iai = store
        .load_direct_avfx(IAI_TEST_ID, "vfx/common/eff/mgc_2kt001c1t.avfx", "Iaijutsu Ice Ring")
        .expect("load vfx/common/eff/mgc_2kt001c1t.avfx");
    let iai_doc = &iai.avfx_triggers[0].doc;
    let iai_pt3 = &iai_doc.particles[3];
    assert_eq!(
        iai_pt3.variety,
        ParticleVariety::DecalRing,
        "mgc_2kt001c1t Ptcl[3] must be DecalRing"
    );
    let pt3_tex1 = iai_pt3
        .tc1
        .tex_indices
        .first()
        .and_then(|&ti| iai_doc.textures.get(ti as usize))
        .cloned()
        .expect("mgc_2kt001c1t Ptcl[3] tc1 texture");

    let mut p_iai = AvfxPlayer::new();
    p_iai.set_live_skeleton(skel);
    p_iai.trigger_skill(&iai, Vec3::ZERO, Vec3::NEG_Z);

    let radii = [0.10f32, 0.25, 0.40, 0.55, 0.70, 0.85, 0.99];
    let mut frame_centroids: Vec<(usize, f32, f32, f32, f32)> = Vec::new();
    let mut max_outer_99_early_after = 0.0f32;
    let mut max_outer_99_after = 0.0f32;
    let mut max_outer_99_before = 0.0f32;
    for f in 1..=55usize {
        p_iai.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
        if f < 6 {
            continue;
        }
        let sub = p_iai.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::NEG_Z,
            1.0 / 30.0,
            f as u64,
        );
        let ring_draws: Vec<&AvfxDecalDraw> = sub
            .decals
            .iter()
            .filter(|d| d.is_ring && !d.is_target_ring && d.tex1_path.as_deref() == Some(pt3_tex1.as_str()))
            .collect();
        if ring_draws.is_empty() {
            continue;
        }
        let mut w_sum = 0.0f32;
        let mut rw_sum = 0.0f32;
        for &r in &radii {
            let a = avg_alpha_64(&ring_draws, &store, r, true, 1.0);
            w_sum += a;
            rw_sum += r * a;
        }
        let outer_a = avg_alpha_64(&ring_draws, &store, 0.99, true, 1.0);
        let outer_b = avg_alpha_64(&ring_draws, &store, 0.99, false, 0.5);
        if f <= 35 {
            max_outer_99_early_after = max_outer_99_early_after.max(outer_a);
        }
        max_outer_99_after = max_outer_99_after.max(outer_a);
        max_outer_99_before = max_outer_99_before.max(outer_b);
        if w_sum > 0.01 {
            let centroid = rw_sum / w_sum;
            let span_x = ring_draws[0].box_world.x_axis.truncate().length();
            frame_centroids.push((f, centroid, span_x, outer_a, outer_b));
        }
    }
    assert!(
        frame_centroids.len() >= 10,
        "mgc_2kt001c1t Ptcl[3] must be active over >= 10 frames in f=6..55, got {}",
        frame_centroids.len()
    );
    let first = frame_centroids.first().unwrap();
    let mid = &frame_centroids[frame_centroids.len() / 2];
    let last = frame_centroids.last().unwrap();
    println!(
        "DECAL_RING mgc_2kt001c1t Ptcl[3] (frames={}, tex={}) | f={} (r_c={:.3} span={:.2}m out99={:.4}) -> f={} (r_c={:.3} span={:.2}m out99={:.4}) -> f={} (r_c={:.3} span={:.2}m out99={:.4}) | max_out99(f<=35)={max_outer_99_early_after:.4} max_out99(f<=55) BEFORE={max_outer_99_before:.4} AFTER={max_outer_99_after:.4}",
        frame_centroids.len(),
        pt3_tex1,
        first.0, first.1, first.2, first.3,
        mid.0, mid.1, mid.2, mid.3,
        last.0, last.1, last.2, last.3,
    );
    // Smooth inner->outer expansion from early to late frames with outer hard-cut eliminated:
    // f<=35 stays < 0.01 (vs BEFORE 1.0862 opaque outer wall), and full f=6..55 peak stays soft (< 0.20, >5x lower than BEFORE).
    assert!(
        last.1 > mid.1 && mid.1 > first.1 && last.1 * last.2 > first.1 * first.2 * 2.0,
        "mgc_2kt001c1t Ptcl[3] must expand inner -> outer over f=6..55: first={first:?}, mid={mid:?}, last={last:?}"
    );
    assert!(
        max_outer_99_early_after < 0.01
            && max_outer_99_after < 0.20
            && max_outer_99_before > 0.80
            && max_outer_99_after < max_outer_99_before * 0.20,
        "mgc_2kt001c1t Ptcl[3] must eliminate outer hard-cut at r=0.99: f<=35 max={max_outer_99_early_after:.4}, f<=55 max={max_outer_99_after:.4} (BEFORE={max_outer_99_before:.4})"
    );
}

#[test]
fn w12d_r2_target_ring_preserves_calibrated_width_and_polarity() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let assets = store
        .preload_target_ring_assets()
        .expect("preload TargetRing assets");
    let mut decals = Vec::new();
    AvfxDecalDraw::append_authentic_target_ring(
        &mut decals,
        &assets,
        &TargetRingDraw {
            center: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            radius: 1.5,
            positional: TargetPositional::Front,
            show_positional_sectors: true,
            is_hard_locked: true,
            is_boss: false,
            in_combat: true,
            is_friendly: false,
            time_secs: 0.0,
        },
    );
    let target_rings: Vec<&AvfxDecalDraw> = decals
        .iter()
        .filter(|d| d.is_ring && d.is_target_ring)
        .collect();
    assert!(
        !target_rings.is_empty(),
        "append_authentic_target_ring must emit is_target_ring DecalRing draws"
    );
    for d in &target_rings {
        assert!(
            (d.ring_width - assets.ring_width.max(0.29)).abs() < 1e-5,
            "TargetRing calibrated ring_width must remain 0.29, got {}",
            d.ring_width
        );
        // Verify `isTargetRing` evaluates identically under native_polarity=true vs false.
        for &r in &[0.75f32, 0.85, 0.95] {
            let a_old = eval_decal_ps_rgba(d, &store, r, 0.5, false, None);
            let a_new = eval_decal_ps_rgba(d, &store, r, 0.5, true, None);
            for ch in 0..4 {
                assert!(
                    (a_old[ch] - a_new[ch]).abs() < 1e-6,
                    "isTargetRing channel {ch} drifted at r={r}: old={} new={}",
                    a_old[ch], a_new[ch]
                );
            }
        }
    }
}
