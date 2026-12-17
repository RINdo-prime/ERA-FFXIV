use er_ffxiv_core::combat::tank::{DarkKnightHudSnapshot, DarkKnightPreset};
use er_ffxiv_core::ffxiv_assets::{load_hud_atlas_with_color_crops, HudSprite, DEFAULT_FFXIV_ROOT};
use er_ffxiv_core::hud::layout::HudLayout;

use crate::actions;
use crate::gauge::{
    compute_gauge_rect, emit_dual_gauge, sprite, variant, GaugeDrawSink, COLOR_CROPS,
    PART_DRK0_BAR_FRAME, PART_DRK0_BAR_TRACK, PART_DRK0_CREST_FRAME, PART_DRK0_GRIT_OFF,
    PART_DRK0_GRIT_ON, PART_DRK0_SIMPLE_GRIT, PART_DRK1_DA_SOCKET, PART_DRK1_DS_BASE,
    PART_DRK1_DS_BLADE, PART_DRK1_SIMPLE_SHADOW, PART_PG_FRAME, PART_PG_TRACK, PART_SIMPLE_SOCKET,
    SHEETS, VAR_DRK0_FILL_HIGH, VAR_DRK0_FILL_LOW, VAR_DRK0_GRIT_RING, VAR_DRK1_DA_GEM_LIT,
    VAR_DRK1_SHADOW_WING, VAR_PG_BLOOD_HIGH, VAR_PG_DARKSIDE, VAR_SIMPLE_DA_ORB,
};

#[derive(Debug, Default)]
struct RecordingSink {
    sprites: Vec<HudSprite>,
    numbers: Vec<String>,
}

impl GaugeDrawSink for RecordingSink {
    fn image(&mut self, sprite_id: HudSprite, _rect: [f32; 4], _alpha: f32) {
        self.sprites.push(sprite_id);
    }
    fn image_mirrored_h(&mut self, sprite_id: HudSprite, _rect: [f32; 4], _alpha: f32) {
        self.sprites.push(sprite_id);
    }
    fn image_rotated(&mut self, sprite_id: HudSprite, _rect: [f32; 4], _radians: f32, _alpha: f32) {
        self.sprites.push(sprite_id);
    }
    fn clipped_h_image(
        &mut self,
        sprite_id: HudSprite,
        _rect: [f32; 4],
        _fill_frac: f32,
        _alpha: f32,
    ) {
        self.sprites.push(sprite_id);
    }
    fn nine_grid_h(&mut self, sprite_id: HudSprite, _rect: [f32; 4], _mx: f32, _fill_frac: f32) {
        self.sprites.push(sprite_id);
    }
    fn number(&mut self, _center: [f32; 2], _height: f32, text: &str, _tint: [f32; 4]) {
        self.numbers.push(text.to_owned());
    }
}

fn pos(list: &[HudSprite], target: HudSprite) -> usize {
    list.iter()
        .position(|&s| s == target)
        .unwrap_or_else(|| panic!("expected sprite {target:?} in draw sequence {list:?}"))
}

fn sample_snapshot() -> DarkKnightHudSnapshot {
    DarkKnightHudSnapshot {
        darkside_remaining_ms: 42_500,
        dark_arts_active: true,
        living_shadow_remaining_ms: 17_200,
        blood: 70,
        grit_active: true,
        preset_mode: DarkKnightPreset::Solo,
        player_buffs: Vec::new(),
        target_debuffs: Vec::new(),
    }
}

#[test]
fn standard_dual_gauge_preserves_wdhd_bottom_to_top_draw_order() {
    let mut sink = RecordingSink::default();
    emit_dual_gauge(&mut sink, &sample_snapshot(), false, 1.25);

    // DRK1: Living Shadow wing -> Darkside baseplate -> lit energy blade -> Dark Arts socket -> lit gem
    assert!(pos(&sink.sprites, variant(VAR_DRK1_SHADOW_WING)) < pos(&sink.sprites, sprite(PART_DRK1_DS_BASE)));
    assert!(pos(&sink.sprites, sprite(PART_DRK1_DS_BASE)) < pos(&sink.sprites, sprite(PART_DRK1_DS_BLADE)));
    assert!(pos(&sink.sprites, sprite(PART_DRK1_DA_SOCKET)) < pos(&sink.sprites, variant(VAR_DRK1_DA_GEM_LIT)));

    // DRK0: dark track -> crimson fill -> metallic frame -> crest frame -> Grit ring -> Grit emblem
    let i_track = pos(&sink.sprites, sprite(PART_DRK0_BAR_TRACK));
    let i_fill = pos(&sink.sprites, variant(VAR_DRK0_FILL_HIGH));
    let i_frame = pos(&sink.sprites, sprite(PART_DRK0_BAR_FRAME));
    let i_crest = pos(&sink.sprites, sprite(PART_DRK0_CREST_FRAME));
    let i_ring = pos(&sink.sprites, variant(VAR_DRK0_GRIT_RING));
    let i_grit = pos(&sink.sprites, sprite(PART_DRK0_GRIT_ON));
    assert!(i_track < i_fill && i_fill < i_frame && i_frame < i_crest && i_crest < i_ring && i_ring < i_grit);
    assert_eq!(sink.numbers, vec!["18", "43", "70"]);

    // Low blood + Grit off switches to blue-violet fill and neutral emblem without Dark Arts gem
    let mut low = RecordingSink::default();
    emit_dual_gauge(
        &mut low,
        &DarkKnightHudSnapshot {
            darkside_remaining_ms: 0,
            dark_arts_active: false,
            living_shadow_remaining_ms: 0,
            blood: 30,
            grit_active: false,
            preset_mode: DarkKnightPreset::Solo,
            player_buffs: Vec::new(),
            target_debuffs: Vec::new(),
        },
        false,
        0.5,
    );
    assert!(low.sprites.contains(&variant(VAR_DRK0_FILL_LOW)));
    assert!(low.sprites.contains(&sprite(PART_DRK0_GRIT_OFF)));
    assert!(!low.sprites.contains(&variant(VAR_DRK1_DA_GEM_LIT)));
    assert_eq!(low.numbers, vec!["0", "30"]);
}

#[test]
fn simple_dual_gauge_preserves_track_fill_frame_and_dark_arts_order() {
    let mut sink = RecordingSink::default();
    emit_dual_gauge(&mut sink, &sample_snapshot(), true, 0.0);

    assert!(sink.sprites.contains(&sprite(PART_DRK1_SIMPLE_SHADOW)));
    assert!(sink.sprites.contains(&sprite(PART_DRK0_SIMPLE_GRIT)));
    let i_ds_fill = pos(&sink.sprites, variant(VAR_PG_DARKSIDE));
    let i_bl_fill = pos(&sink.sprites, variant(VAR_PG_BLOOD_HIGH));
    let tracks: Vec<_> = sink
        .sprites
        .iter()
        .enumerate()
        .filter_map(|(i, &s)| (s == sprite(PART_PG_TRACK)).then_some(i))
        .collect();
    let frames: Vec<_> = sink
        .sprites
        .iter()
        .enumerate()
        .filter_map(|(i, &s)| (s == sprite(PART_PG_FRAME)).then_some(i))
        .collect();
    assert_eq!(tracks.len(), 2);
    assert_eq!(frames.len(), 2);
    assert!(tracks[0] < i_ds_fill && i_ds_fill < frames[0]);
    assert!(tracks[1] < i_bl_fill && i_bl_fill < frames[1]);
    assert!(pos(&sink.sprites, sprite(PART_SIMPLE_SOCKET)) < pos(&sink.sprites, variant(VAR_SIMPLE_DA_ORB)));
    assert_eq!(sink.numbers, vec!["18", "43", "70"]);
}

#[test]
fn gauge_anchors_cleanly_above_quick_item_bar_inside_safe_region() {
    for (vw, vh) in [(1920.0, 1080.0), (2560.0, 1440.0)] {
        let layout = HudLayout::compute(vw, vh);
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
            assert!(!rect.overlaps(layout.quick_item_bar));
        }
    }
}

#[test]
fn real_cn_sqpack_packs_all_drk_gauge_sheets_and_color_variants_into_one_atlas() {
    let root = std::path::Path::new(DEFAULT_FFXIV_ROOT);
    if !root.exists() {
        return;
    }
    let manifest = actions::manifest();
    assert_eq!(manifest.job_sheets.len(), SHEETS.len());
    let atlas = load_hud_atlas_with_color_crops(root, &manifest, COLOR_CROPS)
        .expect("CN SqPack DRK HUD atlas loads cleanly");
    assert!(atlas.width > 0 && atlas.height > 0);
    for sheet in SHEETS {
        for crop in sheet.crops {
            let uv = atlas
                .sprite_uv(crop.sprite)
                .unwrap_or_else(|| panic!("missing base sprite {:?} from {}", crop.sprite, sheet.tex_path));
            assert!(uv.width > 0 && uv.height > 0);
        }
    }
    for color in COLOR_CROPS {
        let uv = atlas
            .sprite_uv(color.sprite)
            .unwrap_or_else(|| panic!("missing color variant {:?}", color.sprite));
        assert!(uv.width > 0 && uv.height > 0);
    }
    // Status icons (TBN, Living Dead/Walking Dead/Undead Rebirth, Grit, Delirium, Reprisal, etc.)
    for &(sp, icon_id) in &manifest.status_icons {
        let uv = atlas
            .sprite_uv(sp)
            .unwrap_or_else(|| panic!("missing status icon {:?} (icon {icon_id})", sp));
        assert!(uv.width > 0 && uv.height > 0);
    }
}

#[test]
fn packed_mod_assets_event_and_state_tables_match_drk_bindings_without_bom_or_nul() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let event_path = root.join("mod-assets/action/eventNameId.txt");
    let state_path = root.join("mod-assets/action/stateNameId.txt");
    if !event_path.is_file() || !state_path.is_file() {
        return;
    }
    let event_raw = std::fs::read(&event_path).expect("read eventNameId.txt");
    let state_raw = std::fs::read(&state_path).expect("read stateNameId.txt");
    assert!(!event_raw.starts_with(&[0xEF, 0xBB, 0xBF]), "UTF-8 BOM in eventNameId.txt");
    assert!(!state_raw.starts_with(&[0xEF, 0xBB, 0xBF]), "UTF-8 BOM in stateNameId.txt");
    assert!(!event_raw.contains(&0), "NUL byte in eventNameId.txt");
    assert!(!state_raw.contains(&0), "NUL byte in stateNameId.txt");
    let event_text = String::from_utf8_lossy(&event_raw);
    let names: std::collections::HashSet<&str> = event_text
        .lines()
        .filter_map(|line| line.split_once('=').map(|(_, rhs)| rhs.trim().trim_matches('"')))
        .collect();
    for event in crate::SLOT_BINDINGS
        .iter()
        .map(|b| b.hkb_event)
        .chain(["W_Idle"])
    {
        assert!(
            names.contains(event),
            "packed eventNameId.txt missing required DRK HKB event {event}"
        );
    }
}
