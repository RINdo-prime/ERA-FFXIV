
use er_ffxiv_core::ffxiv_assets::{self, HudSprite};
use er_ffxiv_core::hud::layout::HudLayout;

use crate::gauge::{
    compute_gauge_rect, emit_dual_gauge, GaugeDrawSink, COLOR_CROPS, PART_PG_FILL, PART_PG_FRAME,
    PART_PG_TRACK, PART_SCH0_BASE, PART_SCH0_GEM, PART_SCH1_AURA, PART_SCH1_BAR_FILL,
    PART_SCH1_BAR_OVERLAY, PART_SCH1_FAERIE, PART_SCH1_FRAME, PART_SCH1_SERAPH_AURA,
    PART_SCH1_SERAPH_BLUE_WING, PART_SCH1_SERAPH_CREST, PART_SCH1_SERAPH_WING,
    PART_SCH1_SIMPLE_ICON, PART_SIMPLE_SOCKET, SHEETS, VAR_PG_FILL_DISSIPATE, VAR_PG_FILL_SERAPH,
    VAR_SCH1_OVERLAY_SERAPH,
};
use crate::hud;
use crate::state::{ScholarGaugeSnapshot, ScholarPreset};

#[derive(Debug, Clone, PartialEq)]
enum Op {
    Img(HudSprite),
    Quad(HudSprite, [[f32; 2]; 4]),
    Clip(HudSprite, f32),
    Nine(HudSprite, f32),
    Num(String),
}

#[derive(Default)]
struct RecordingSink(Vec<Op>);

impl GaugeDrawSink for RecordingSink {
    fn image(&mut self, sprite_id: HudSprite, _: [f32; 4], _: f32) {
        self.0.push(Op::Img(sprite_id));
    }
    fn image_quad(&mut self, sprite_id: HudSprite, corners: [[f32; 2]; 4], _: f32) {
        self.0.push(Op::Quad(sprite_id, corners));
    }
    fn clipped_h_image(&mut self, sprite_id: HudSprite, _: [f32; 4], fill_frac: f32, _: f32) {
        self.0.push(Op::Clip(sprite_id, fill_frac));
    }
    fn nine_grid_h(&mut self, sprite_id: HudSprite, _: [f32; 4], _: f32, fill_frac: f32) {
        self.0.push(Op::Nine(sprite_id, fill_frac));
    }
    fn number(&mut self, _: [f32; 2], _: f32, text: &str, _: [f32; 4]) {
        self.0.push(Op::Num(text.to_owned()));
    }
}

fn snap(stacks: u8, faerie: u8, dissipate_ms: u32) -> ScholarGaugeSnapshot {
    ScholarGaugeSnapshot {
        aetherflow_stacks: stacks,
        faerie_gauge: faerie,
        dissipate_remaining_ms: dissipate_ms,
        mp: 10_000,
        preset: ScholarPreset::SoloTactician,
        faerie_suppressed: dissipate_ms > 0,
        fairy_summoned: dissipate_ms == 0,
        ..ScholarGaugeSnapshot::default()
    }
}

#[test]
fn seraph_draws_blue_silver_n8_layers_hides_green_n9_and_uses_ice_white_simple_fill() {
    let seraph_snap = ScholarGaugeSnapshot {
        seraph_remaining_ms: 21_120,
        ..snap(0, 65, 0)
    };
    // 1. Standard mode: WDHD bottom-to-top N[24] -> N[22] -> N[20] -> N[19](part10) -> N[18](part12) -> N[16]
    let mut std_sink = RecordingSink::default();
    emit_dual_gauge(&mut std_sink, &seraph_snap, false, 0.0);

    let frame = std_sink
        .0
        .iter()
        .position(|op| op == &Op::Img(HudSprite::Custom(50_000 + PART_SCH1_FRAME)))
        .expect("N[24] frame");
    let fill = std_sink
        .0
        .iter()
        .position(|op| matches!(op, Op::Clip(HudSprite::Custom(51_002), f) if (*f - 0.65).abs() < 1e-4))
        .expect("N[22] faerie gauge fill");
    let overlay = std_sink
        .0
        .iter()
        .position(|op| op == &Op::Img(HudSprite::Custom(51_000 + VAR_SCH1_OVERLAY_SERAPH)))
        .expect("N[20] Seraph blue-white overlay");
    let wing = std_sink
        .0
        .iter()
        .position(|op| {
            op == &Op::Quad(
                HudSprite::Custom(50_000 + PART_SCH1_SERAPH_BLUE_WING),
                [[16.0, 80.0], [16.0, 4.0], [204.0, 4.0], [204.0, 80.0]],
            )
        })
        .expect("N[19] part=10 blue-silver wing quad");
    let crest = std_sink
        .0
        .iter()
        .position(|op| {
            op == &Op::Quad(
                HudSprite::Custom(50_000 + PART_SCH1_SERAPH_CREST),
                [[3.0, 94.0], [3.0, 50.0], [83.0, 50.0], [83.0, 94.0]],
            )
        })
        .expect("N[18] part=12 silver-blue crest quad");
    let countdown = std_sink
        .0
        .iter()
        .position(|op| op == &Op::Num("22".into()))
        .expect("N[16] Seraph countdown");
    assert!(
        frame < fill && fill < overlay && overlay < wing && wing < crest && crest < countdown,
        "WDHD bottom-to-top order violated: frame={frame} fill={fill} ov={overlay} wing={wing} crest={crest} cd={countdown}"
    );

    // Strictly ZERO green N[9] sprites (part=4, part=8, part=3, part=9) during Seraph
    let forbidden = [
        HudSprite::Custom(50_000 + PART_SCH1_FAERIE),
        HudSprite::Custom(50_000 + PART_SCH1_AURA),
        HudSprite::Custom(50_000 + PART_SCH1_SERAPH_AURA),
        HudSprite::Custom(50_000 + PART_SCH1_SERAPH_WING),
    ];
    for op in &std_sink.0 {
        let sp = match op {
            Op::Img(s) | Op::Quad(s, _) | Op::Clip(s, _) | Op::Nine(s, _) => Some(*s),
            Op::Num(_) => None,
        };
        if let Some(s) = sp {
            assert!(
                !forbidden.contains(&s),
                "Seraph standard gauge must hide green N[9] sprite {s:?}"
            );
        }
    }

    // 2. Simple mode: Seraph uses TL[3] f31..40 ice-white fill + part=14 mini icon; Dissipate uses f41..50 dim gray
    let mut smp_seraph = RecordingSink::default();
    emit_dual_gauge(&mut smp_seraph, &seraph_snap, true, 0.0);
    assert!(
        smp_seraph
            .0
            .iter()
            .any(|op| matches!(op, Op::Nine(HudSprite::Custom(id), f) if *id == 51_000 + VAR_PG_FILL_SERAPH && (*f - 0.65).abs() < 1e-4)),
        "Simple Seraph mode must use VAR_PG_FILL_SERAPH"
    );
    assert!(
        smp_seraph
            .0
            .iter()
            .any(|op| op == &Op::Img(HudSprite::Custom(50_000 + PART_SCH1_SIMPLE_ICON))),
        "Simple Seraph mode must draw part=14 mini icon"
    );
    assert!(smp_seraph.0.iter().any(|op| op == &Op::Num("22".into())));

    let mut smp_diss = RecordingSink::default();
    emit_dual_gauge(&mut smp_diss, &snap(0, 65, 10_000), true, 0.0);
    assert!(
        smp_diss
            .0
            .iter()
            .any(|op| matches!(op, Op::Nine(HudSprite::Custom(id), f) if *id == 51_000 + VAR_PG_FILL_DISSIPATE && (*f - 0.65).abs() < 1e-4)),
        "Simple Dissipated mode must use VAR_PG_FILL_DISSIPATE"
    );
}

#[test]
fn standard_wdhd_draws_baseplates_under_fills_and_gems_with_timer_and_value() {
    let mut rec = RecordingSink::default();
    emit_dual_gauge(&mut rec, &snap(3, 70, 12_400), false, 1.0);

    let sch1_frame = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Img(HudSprite::Custom(51001))))
        .expect("dissipated SCH1 frame drawn");
    let sch1_fill = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Clip(HudSprite::Custom(51003), f) if (*f - 0.70).abs() < 1e-4))
        .expect("SCH1 fill drawn");
    let sch1_overlay = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Img(HudSprite::Custom(51004))))
        .expect("SCH1 overlay drawn");
    let timer_pos = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Num(t) if t == "13"))
        .expect("dissipation countdown drawn");
    let gauge_val = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Num(t) if t == "70"))
        .expect("faerie gauge numeric readout drawn");
    assert!(sch1_frame < sch1_fill && sch1_fill < sch1_overlay && sch1_overlay < timer_pos && timer_pos < gauge_val);

    let sch0_base = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Img(HudSprite::Custom(id)) if *id == 50_000 + PART_SCH0_BASE))
        .expect("SCH0 baseplate drawn");
    let first_gem = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Img(HudSprite::Custom(id)) if *id == 50_000 + PART_SCH0_GEM))
        .expect("SCH0 gems drawn");
    let gem_count = rec
        .0
        .iter()
        .filter(|op| matches!(op, Op::Img(HudSprite::Custom(id)) if *id == 50_000 + PART_SCH0_GEM))
        .count();
    assert!(sch0_base < first_gem, "SCH0 baseplate must render underneath gems");
    assert_eq!(gem_count, 3);
}

#[test]
fn simple_wdhd_branch_is_mutually_exclusive_and_draws_track_fill_frame_order() {
    let mut rec = RecordingSink::default();
    emit_dual_gauge(&mut rec, &snap(2, 60, 5_000), true, 0.5);

    assert!(
        !rec.0.iter().any(|op| matches!(op, Op::Img(HudSprite::Custom(id)) if *id == 50_000 + PART_SCH0_BASE || *id == 50_000 + PART_SCH1_FRAME)),
        "simple mode must not emit standard baseplates"
    );
    let track = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Img(HudSprite::Custom(id)) if *id == 50_000 + PART_PG_TRACK))
        .unwrap();
    let fill = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Nine(HudSprite::Custom(51011), f) if (*f - 0.60).abs() < 1e-4))
        .unwrap();
    let frame = rec
        .0
        .iter()
        .position(|op| matches!(op, Op::Img(HudSprite::Custom(id)) if *id == 50_000 + PART_PG_FRAME))
        .unwrap();
    assert!(track < fill && fill < frame);
    let sockets = rec
        .0
        .iter()
        .filter(|op| matches!(op, Op::Img(HudSprite::Custom(id)) if *id == 50_000 + PART_SIMPLE_SOCKET))
        .count();
    let lit = rec
        .0
        .iter()
        .filter(|op| matches!(op, Op::Img(HudSprite::Custom(51000))))
        .count();
    assert_eq!(sockets, 3);
    assert_eq!(lit, 2);
}

#[test]
fn dual_gauge_fits_safe_region_above_quick_item_bar_across_resolutions() {
    for (vw, vh) in [(1280.0, 720.0), (1920.0, 1080.0), (2560.0, 1440.0)] {
        for d_scale in [0.85, 1.0, 1.2] {
            let layout = HudLayout::compute_with_options(vw, vh, 1.0, d_scale);
            let safe = layout.job_gauge_safe_region();
            for simple in [false, true] {
                let (rect, scale) = compute_gauge_rect(
                    safe,
                    layout.quick_item_bar,
                    layout.scale * layout.desktop_scale,
                    simple,
                );
                assert!(scale > 0.2);
                assert!(rect.x >= safe.x - 1.0 && rect.right() <= safe.right() + 1.0);
                assert!(rect.y >= safe.y - 1.0 && rect.bottom() <= safe.bottom() + 1.0);
                assert!(rect.bottom() <= layout.quick_item_bar.y + 1.0);
            }
        }
    }
}

#[test]
fn local_cn_sqpack_packs_all_scholar_gauge_sprites_and_status_icons_in_single_atlas() {
    let root = er_ffxiv_core::ffxiv_assets::resolve_ffxiv_root();
    if !root.join("game/sqpack").is_dir() {
        assert!(std::env::var_os("ERA_REQUIRE_LOCAL_ASSETS").is_none(), "missing local SqPack");
        return;
    }
    let manifest = hud::manifest();
    let atlas = ffxiv_assets::load_hud_atlas_with_color_crops(&root, &manifest, COLOR_CROPS)
        .expect("Scholar HUD atlas should load cleanly from CN SqPack");
    assert!(atlas.width > 0 && atlas.height > 0);
    for sheet in SHEETS {
        for crop in sheet.crops {
            assert!(
                atlas.sprite_uv(crop.sprite).is_some(),
                "missing gauge sprite {:?} from {}",
                crop.sprite,
                sheet.tex_path
            );
        }
    }
    for var in COLOR_CROPS {
        assert!(
            atlas.sprite_uv(var.sprite).is_some(),
            "missing color variant {:?}",
            var.sprite
        );
    }
    for &(sprite, icon_id) in &manifest.status_icons {
        assert!(
            atlas.sprite_uv(sprite).is_some(),
            "missing Scholar status icon {icon_id} ({sprite:?})"
        );
    }
    // Verify JobHudSCH1 bar fill (`part 2`) has visible opaque pixels and overlay (`part 1`) does not
    // occlude the fill bar as a solid opaque plate.
    let fill_uv = atlas
        .sprite_uv(HudSprite::Custom(50_000 + PART_SCH1_BAR_FILL))
        .unwrap();
    let ov_uv = atlas
        .sprite_uv(HudSprite::Custom(50_000 + PART_SCH1_BAR_OVERLAY))
        .unwrap();
    let faerie_uv = atlas
        .sprite_uv(HudSprite::Custom(50_000 + PART_SCH1_FAERIE))
        .unwrap();
    assert!(fill_uv.width == 348 && fill_uv.height == 88);
    assert!(ov_uv.width == 348 && ov_uv.height == 88);
    assert!(faerie_uv.width == 136 && faerie_uv.height == 152);
    let blue_wing_uv = atlas
        .sprite_uv(HudSprite::Custom(50_000 + PART_SCH1_SERAPH_BLUE_WING))
        .unwrap();
    let crest_uv = atlas
        .sprite_uv(HudSprite::Custom(50_000 + PART_SCH1_SERAPH_CREST))
        .unwrap();
    let pg_seraph_uv = atlas
        .sprite_uv(HudSprite::Custom(51_000 + VAR_PG_FILL_SERAPH))
        .unwrap();
    let pg_diss_uv = atlas
        .sprite_uv(HudSprite::Custom(51_000 + VAR_PG_FILL_DISSIPATE))
        .unwrap();
    assert_eq!((blue_wing_uv.width, blue_wing_uv.height), (152, 376));
    assert_eq!((crest_uv.width, crest_uv.height), (88, 160));
    // Inspect real decoded alpha & RGB distribution of packed CN JobHudSCH1 & Parameter_Gauge sprites
    let sample_rgba = |uv: ffxiv_assets::SpriteUv| -> (usize, usize, f32, [f32; 3]) {
        let x0 = (uv.uv0[0] * atlas.width as f32).round() as usize;
        let y0 = (uv.uv0[1] * atlas.height as f32).round() as usize;
        let mut opaque = 0usize;
        let mut mid = 0usize;
        let mut sum_a = 0u64;
        let mut sum_rgb = [0u64; 3];
        let mut vis = 0u64;
        let w = uv.width as usize;
        let h = uv.height as usize;
        for y in y0..(y0 + h).min(atlas.height as usize) {
            for x in x0..(x0 + w).min(atlas.width as usize) {
                let idx = (y * atlas.width as usize + x) * 4;
                let a = atlas.rgba[idx + 3];
                sum_a += u64::from(a);
                if a >= 240 {
                    opaque += 1;
                } else if a >= 20 {
                    mid += 1;
                }
                if a >= 32 {
                    sum_rgb[0] += u64::from(atlas.rgba[idx]);
                    sum_rgb[1] += u64::from(atlas.rgba[idx + 1]);
                    sum_rgb[2] += u64::from(atlas.rgba[idx + 2]);
                    vis += 1;
                }
            }
        }
        let d = vis.max(1) as f32;
        (
            opaque,
            mid,
            sum_a as f32 / (w * h).max(1) as f32,
            [sum_rgb[0] as f32 / d, sum_rgb[1] as f32 / d, sum_rgb[2] as f32 / d],
        )
    };
    let (fill_op, fill_mid, fill_avg, _) = sample_rgba(fill_uv);
    let (wing_op, wing_mid, _, wing_rgb) = sample_rgba(blue_wing_uv);
    let (crest_op, crest_mid, _, crest_rgb) = sample_rgba(crest_uv);
    let (_, _, _, pg_seraph_rgb) = sample_rgba(pg_seraph_uv);
    let (_, _, _, pg_diss_rgb) = sample_rgba(pg_diss_uv);
    let luma = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let seraph_luma = luma(pg_seraph_rgb);
    let diss_luma = luma(pg_diss_rgb);
    eprintln!(
        "SCH1 part[10] wing_rgb={wing_rgb:.1?} part[12] crest_rgb={crest_rgb:.1?} | Simple PG Seraph luma={seraph_luma:.1} ({pg_seraph_rgb:.1?}) vs Dissipate luma={diss_luma:.1} ({pg_diss_rgb:.1?})"
    );
    assert!(wing_op + wing_mid > 1000 && crest_op + crest_mid > 500);
    assert!(
        wing_rgb[2] > wing_rgb[1] && wing_rgb[1] > wing_rgb[0],
        "part[10] Seraph wing must be blue-silver (B > G > R), got {wing_rgb:.1?}"
    );
    assert!(
        crest_rgb[2] > crest_rgb[1] && crest_rgb[1] > crest_rgb[0],
        "part[12] Seraph crest must be silver-blue (B > G > R), got {crest_rgb:.1?}"
    );
    assert!(
        seraph_luma > diss_luma + 80.0,
        "Simple Seraph ice-white fill ({seraph_luma:.1}) must be much brighter than Dissipate gray ({diss_luma:.1})"
    );
    let (ov_op, ov_mid, ov_avg, _) = sample_rgba(ov_uv);
    eprintln!(
        "SCH1_BAR_FILL(part2): opaque={fill_op} mid={fill_mid} avg_a={fill_avg:.1} | SCH1_BAR_OVERLAY(part1): opaque={ov_op} mid={ov_mid} avg_a={ov_avg:.1}"
    );
    assert!(fill_op + fill_mid > 1000, "SCH1 bar fill must have visible pixels");
    assert!(
        atlas.sprite_uv(HudSprite::Custom(50_000 + PART_PG_FILL)).is_some()
            && atlas.sprite_uv(HudSprite::Custom(50_000 + PART_PG_FRAME)).is_some()
            && atlas.sprite_uv(HudSprite::Custom(50_000 + PART_PG_TRACK)).is_some()
    );
}
