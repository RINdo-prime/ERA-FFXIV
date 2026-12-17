use std::path::Path;
use std::sync::Arc;

use ironworks::sqpack::{Install, SqPack};
use ironworks::Ironworks;

use crate::ffxiv_assets::{
    client_excel, load_hud_atlas, ActionCatalogEntry, HudAtlasManifest, HudSprite,
    DEFAULT_FFXIV_ROOT,
};
use crate::hud::layout::{HudLayout, Rect};
use crate::hud::self_buff_bar::{
    compute_self_buff_row_layout, hit_test_self_buff_hover, SelfBuffEntry,
};
use crate::hud::target_bar::{
    compute_target_debuff_rects, hit_test_target_debuff_hover, TargetDebuffDisplay,
};
use crate::hud::tooltip::format_status_remaining_label;
use crate::input_mode::ControlMode;

use super::load_status_exd_cache;

fn assert_clean_cn_text(label: &str, text: &str) {
    assert!(!text.is_empty(), "{label}: empty text");
    for ch in text.chars() {
        assert!(
            ch == '\n' || !ch.is_control(),
            "{label}: residual control char {:?} in {text:?}",
            ch
        );
        assert_ne!(ch, '\u{FFFD}', "{label}: replacement char in {text:?}");
    }
}

#[test]
fn real_cn_status_exd_parses_rampart_1191_and_four_job_statuses_cleanly() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }

    let iw = Arc::new(Ironworks::new().with_resource(SqPack::new(Install::at(root))));
    let excel = client_excel(iw);
    let (by_id, by_icon) = load_status_exd_cache(&excel);
    assert!(
        by_id.len() > 2000,
        "expected >2000 Status.exd rows, got {}",
        by_id.len()
    );

    // Rampart (1191 铁壁): nested If(Level >= 94, If(ClassJob == tank, ...)) must format cleanly!
    let rampart = by_id.get(&1191).expect("Status[1191] Rampart");
    assert_eq!(rampart.name_cn, "铁壁");
    assert_eq!(rampart.category, 1, "Rampart must be Buff (category=1)");
    assert_clean_cn_text("Status[1191].desc", &rampart.description_cn);
    assert!(
        rampart.description_cn.contains("减轻所受到的伤害"),
        "Status[1191] missing base text: {:?}",
        rampart.description_cn
    );
    assert!(
        rampart.description_cn.contains("自身所受的治疗效果提高"),
        "Status[1191] missing nested If text: {:?}",
        rampart.description_cn
    );

    // Core statuses across DRK, SCH, SAM, RDM (including SeString macro rows 742, 810, 811, 1209, 1896, 1238)
    for (sid, expected_name, expected_cat) in [
        // DRK
        (751u32, "暗黑", 1u8),
        (752, "暗技", 1),
        (743, "深恶痛绝", 1),
        (3836, "血乱", 1),
        (742, "嗜血", 1),
        (749, "腐秽大地", 1),
        (810, "行尸走肉", 1),
        (811, "死而不僵", 2),
        (1178, "至黑之夜", 1),
        (1193, "雪仇", 2),
        (1209, "亲疏自行", 1),
        (194, "铜墙铁盾", 1),
        (195, "坚守要塞", 1),
        (864, "暗黑之力", 1),
        // SCH
        (179, "毒菌", 2),
        (189, "猛毒菌", 2),
        (1895, "蛊毒法", 2),
        (1221, "连环计", 2),
        (1896, "秘策", 1),
        (297, "鼓舞", 1),
        (3884, "炽天附体", 1),
        // SAM
        (1298, "风月", 1),
        (1299, "风花", 1),
        (1233, "明镜止水", 1),
        (1228, "彼岸花", 2),
        (1195, "牵制", 2),
        // RDM
        (1249, "连续咏唱", 1),
        (1234, "赤火炎预备", 1),
        (1235, "赤飞石预备", 1),
        (1238, "促进", 1),
        (1239, "鼓励", 1),
        (1203, "昏乱", 2),
        (2707, "抗死", 1),
    ] {
        let meta = by_id
            .get(&sid)
            .unwrap_or_else(|| panic!("Status[{sid}] ({expected_name}) missing"));
        assert_eq!(meta.name_cn, expected_name, "Status[{sid}] name mismatch");
        assert_eq!(meta.category, expected_cat, "Status[{sid}] category mismatch");
        assert_clean_cn_text(&format!("Status[{sid}]"), &meta.description_cn);
    }

    // Verify icon_id fallback resolution used by icon-keyed statuses (SAM / RDM)
    for (icon_id, expected_name) in [
        (213311u32, "风月"),
        (213312, "风花"),
        (219641, "明镜止水"),
        (213406, "连续咏唱"),
        (213917, "昏乱"),
    ] {
        let sid = by_icon
            .get(&icon_id)
            .unwrap_or_else(|| panic!("icon {icon_id} missing from status_by_icon"));
        let meta = by_id.get(sid).expect("indexed status row");
        assert_eq!(meta.name_cn, expected_name);
    }

    // Verify PackedHudAtlas::lookup_status_meta works with both exact status_id and icon_id fallback
    let manifest = HudAtlasManifest {
        actions: vec![ActionCatalogEntry {
            action_id: 7531,
            fallback_icon_id: 801,
            fallback_name_cn: "铁壁",
            fallback_category_cn: "能力",
            cast_secs: 0.0,
            recast_secs: 90.0,
            cost_text: "",
            prefer_fallback_on_placeholder: false,
        }],
        status_icons: vec![
            (HudSprite::Custom(130), 213311),
            (HudSprite::Custom(1191), 213911),
        ],
        job_sheets: Vec::new(),
    };
    let atlas = load_hud_atlas(root, &manifest).expect("load CN HUD atlas");
    let exact = atlas
        .lookup_status_meta(Some(1191), HudSprite::Custom(1191))
        .expect("exact 1191 lookup");
    assert_eq!(exact.name_cn, "铁壁");
    let fallback = atlas
        .lookup_status_meta(None, HudSprite::Custom(130))
        .expect("icon fallback lookup for SAM Fugetsu");
    assert_eq!(fallback.name_cn, "风月");
}

#[test]
fn mmo_mode_hits_self_buff_and_target_debuff_icons_while_souls_mode_never_triggers() {
    let layout = HudLayout::compute(1920.0, 1080.0);
    let entries = [
        SelfBuffEntry {
            sprite: HudSprite::Custom(1191),
            remaining_secs: 18.4,
            stacks: None,
            accent: [1.0, 1.0, 1.0, 1.0],
            status_id: Some(1191),
            fallback_name_cn: Some("铁壁"),
            fallback_desc_cn: None,
        },
        SelfBuffEntry {
            sprite: HudSprite::Custom(3836),
            remaining_secs: 11.2,
            stacks: Some(3),
            accent: [1.0, 0.9, 0.5, 1.0],
            status_id: Some(3836),
            fallback_name_cn: Some("血乱"),
            fallback_desc_cn: None,
        },
    ];
    let row = compute_self_buff_row_layout(&layout, entries.len());
    let slot1 = row.slots[1].icon_rect;
    let center1 = [slot1.center_x(), slot1.y + slot1.h * 0.5];

    // MMO mode: hovering slot 1 hits status 3836 with stacks=Some(3), is_debuff=false
    let hit = hit_test_self_buff_hover(&layout, &entries, center1, ControlMode::Mmo)
        .expect("MMO mode must hit hovered self-buff icon");
    assert_eq!(hit.status_id, Some(3836));
    assert_eq!(hit.stacks, Some(3));
    assert!(!hit.is_debuff);

    // Outside icon rect: no hit even in MMO mode
    assert!(hit_test_self_buff_hover(&layout, &entries, [5.0, 5.0], ControlMode::Mmo).is_none());

    // Souls mode: strictly passive (never triggers even dead-center over icon)
    assert!(hit_test_self_buff_hover(&layout, &entries, center1, ControlMode::Souls).is_none());

    // Target debuff bar hit-test
    let debuffs = [
        TargetDebuffDisplay {
            sprite: HudSprite::Custom(1193),
            label_cn: "雪仇",
            remaining_secs: 14.2,
            status_id: Some(1193),
            fallback_desc_cn: None,
        },
        TargetDebuffDisplay {
            sprite: HudSprite::Custom(9),
            label_cn: "减速",
            remaining_secs: 8.5,
            status_id: Some(9),
            fallback_desc_cn: None,
        },
    ];
    let bar_box_h = (32.0 * layout.scale).round().clamp(24.0, 40.0);
    let bar_y = layout.target_bar.y + 24.0;
    let rects = compute_target_debuff_rects(layout.target_bar, layout.scale, bar_y, bar_box_h, debuffs.len());
    assert_eq!(rects.len(), 2);
    let d0: Rect = rects[0];
    let d0_center = [d0.center_x(), d0.y + d0.h * 0.5];

    let debuff_hit = hit_test_target_debuff_hover(&rects, &debuffs, d0_center, ControlMode::Mmo)
        .expect("MMO mode must hit hovered target debuff icon");
    assert_eq!(debuff_hit.status_id, Some(1193));
    assert!(debuff_hit.is_debuff);
    assert_eq!(debuff_hit.fallback_name_cn, Some("雪仇"));

    assert!(hit_test_target_debuff_hover(&rects, &debuffs, [5.0, 5.0], ControlMode::Mmo).is_none());
    assert!(hit_test_target_debuff_hover(&rects, &debuffs, d0_center, ControlMode::Souls).is_none());

    assert_eq!(format_status_remaining_label(14.25), "剩余 14.2s");
    assert_eq!(format_status_remaining_label(f32::INFINITY), "常驻");
}
