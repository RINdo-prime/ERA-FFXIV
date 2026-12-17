//! Authentic CN FFXIV Patch 6.3+ Damage Type Icon & `Action.exd` Regression Tests (`W12d-R3`).
//!
//! Verifies against the live local CN SqPack (`common/font/fonticon_xinput.tex`, `Action.exd`)
//! and end-to-end across `CombatEvent -> FlyingText` and `CombatEvent -> ChatLog`.

use std::path::Path;
use std::sync::Arc;

use glam::Vec3;
use ironworks::sqpack::{Install, SqPack};
use ironworks::Ironworks;
use sha2::{Digest, Sha256};

use crate::combat::events::{
    CombatEvent, CombatEventFeed, CombatEventKind, DamageTakenKind, HitEmphasis,
};
use crate::combat::target::TargetHandleKey;
use crate::ffxiv_assets::{
    client_excel, load_hud_atlas, normalize_ffxiv_root, read_action_damage_type_exd,
    resolve_ffxiv_root, ActionCatalogEntry, DamageType, HudAtlasManifest, HudSprite,
    PackedHudAtlas, DEFAULT_FFXIV_ROOT,
};
use crate::hud::chat_log::{format_combat_event_lines, ChatInlineIcon, ChatLogState};
use crate::hud::flying_text::{FlyingTextConfig, FlyingTextManager};

fn require_local_assets() -> bool {
    std::env::var("ERA_REQUIRE_LOCAL_ASSETS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn local_ffxiv_root() -> Option<std::path::PathBuf> {
    let resolved = resolve_ffxiv_root();
    if resolved.join("game").join("sqpack").is_dir() {
        return Some(resolved);
    }
    let fallback = normalize_ffxiv_root(Path::new(DEFAULT_FFXIV_ROOT));
    if fallback.join("game").join("sqpack").is_dir() {
        return Some(fallback);
    }
    None
}

fn crop_atlas_sprite_pixels(
    atlas: &PackedHudAtlas,
    sprite: HudSprite,
) -> ([u32; 4], Vec<u8>, usize, u8, [f32; 3], [u8; 32]) {
    let uv = atlas
        .sprite_uv(sprite)
        .unwrap_or_else(|| panic!("missing sprite {sprite:?} in PackedHudAtlas"));
    let x0 = (uv.uv0[0] * atlas.width as f32).round() as u32;
    let y0 = (uv.uv0[1] * atlas.height as f32).round() as u32;
    let x1 = (uv.uv1[0] * atlas.width as f32).round() as u32;
    let y1 = (uv.uv1[1] * atlas.height as f32).round() as u32;
    assert_eq!(x1.saturating_sub(x0), 40, "{sprite:?} width must be 40px");
    assert_eq!(y1.saturating_sub(y0), 40, "{sprite:?} height must be 40px");

    let mut pixels = Vec::with_capacity(40 * 40 * 4);
    let mut non_transparent = 0usize;
    let mut max_alpha = 0u8;
    let mut r_sum = 0.0f64;
    let mut g_sum = 0.0f64;
    let mut b_sum = 0.0f64;
    let mut a_sum = 0.0f64;

    for y in y0..y1 {
        for x in x0..x1 {
            let off = ((y * atlas.width + x) * 4) as usize;
            let px = &atlas.rgba[off..off + 4];
            pixels.extend_from_slice(px);
            let a = px[3];
            if a > max_alpha {
                max_alpha = a;
            }
            if a > 16 {
                non_transparent += 1;
                let w = f64::from(a);
                r_sum += f64::from(px[0]) * w;
                g_sum += f64::from(px[1]) * w;
                b_sum += f64::from(px[2]) * w;
                a_sum += w;
            }
        }
    }
    let avg_rgb = if a_sum > 0.0 {
        [
            (r_sum / a_sum) as f32,
            (g_sum / a_sum) as f32,
            (b_sum / a_sum) as f32,
        ]
    } else {
        [0.0; 3]
    };
    let hash: [u8; 32] = Sha256::digest(&pixels).into();
    ([x0, y0, x1, y1], pixels, non_transparent, max_alpha, avg_rgb, hash)
}

fn rects_overlap(a: [u32; 4], b: [u32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn catalog_entry(action_id: u32, fallback_name_cn: &'static str, fallback_category_cn: &'static str) -> ActionCatalogEntry {
    ActionCatalogEntry {
        action_id,
        fallback_icon_id: 3151,
        fallback_name_cn,
        fallback_category_cn,
        cast_secs: 0.0,
        recast_secs: 2.5,
        cost_text: "",
        prefer_fallback_on_placeholder: false,
    }
}

#[test]
fn packed_atlas_damage_type_icons_are_distinct_authentic_and_single_upload() {
    let Some(root) = local_ffxiv_root() else {
        assert!(
            !require_local_assets(),
            "ERA_REQUIRE_LOCAL_ASSETS=1 requires local CN FFXIV installation"
        );
        return;
    };

    let manifest = HudAtlasManifest {
        actions: vec![
            catalog_entry(7477, "刃风", "战技"),
            catalog_entry(7504, "回刺", "战技"),
            catalog_entry(7527, "魔回刺", "战技"),
            catalog_entry(25865, "极炎法", "魔法"),
            catalog_entry(7861, "生者必灭", "极限技"),
            catalog_entry(7862, "赤红灾变", "极限技"),
        ],
        status_icons: Vec::new(),
        job_sheets: Vec::new(),
    };

    let atlas = load_hud_atlas(&root, &manifest).expect("load_hud_atlas must succeed on CN client");
    // Single static RGBA8 atlas buffer -> guarantees `hud_uploads == 1`.
    assert!(atlas.width > 0 && atlas.height > 0);
    assert_eq!(atlas.rgba.len(), (atlas.width * atlas.height * 4) as usize);

    let (r_phys, _, nz_phys, ma_phys, rgb_phys, h_phys) =
        crop_atlas_sprite_pixels(&atlas, HudSprite::DamageTypePhysical);
    let (r_mag, _, nz_mag, ma_mag, rgb_mag, h_mag) =
        crop_atlas_sprite_pixels(&atlas, HudSprite::DamageTypeMagic);
    let (r_uniq, _, nz_uniq, ma_uniq, rgb_uniq, h_uniq) =
        crop_atlas_sprite_pixels(&atlas, HudSprite::DamageTypeUnique);

    // 1. Mutually non-overlapping atlas placements
    assert!(!rects_overlap(r_phys, r_mag), "Physical and Magic rects overlap");
    assert!(!rects_overlap(r_phys, r_uniq), "Physical and Unique rects overlap");
    assert!(!rects_overlap(r_mag, r_uniq), "Magic and Unique rects overlap");

    // 2. Non-transparent authentic pixel density and distinct pixel hashes
    assert!(nz_phys >= 450 && ma_phys == 255, "Physical icon blank: nz={nz_phys}");
    assert!(nz_mag >= 450 && ma_mag == 255, "Magic icon blank: nz={nz_mag}");
    assert!(nz_uniq >= 600 && ma_uniq == 255, "Unique icon blank: nz={nz_uniq}");
    assert_ne!(h_phys, h_mag, "Physical and Magic icons must not share identical pixels");
    assert_ne!(h_phys, h_uniq, "Physical and Unique icons must not share identical pixels");
    assert_ne!(h_mag, h_uniq, "Magic and Unique icons must not share identical pixels");

    // 3. Authentic Patch 6.3+ color signatures from `fonticon_xinput.tex`:
    //    Physical = blue sword, Magic = purple wand, Unique = green starburst.
    assert!(
        rgb_phys[2] > rgb_phys[0] + 60.0,
        "Physical sword must be blue-dominant, got RGB={rgb_phys:?}"
    );
    assert!(
        rgb_mag[0] > rgb_mag[1] + 50.0 && rgb_mag[2] > rgb_mag[1] + 60.0,
        "Magic wand must be purple/magenta-dominant, got RGB={rgb_mag:?}"
    );
    assert!(
        rgb_uniq[1] > rgb_uniq[0] + 40.0 && rgb_uniq[1] > rgb_uniq[2] + 50.0,
        "Unique starburst must be green-dominant, got RGB={rgb_uniq:?}"
    );

    // 4. PackedHudAtlas metadata must reflect live Action.exd AttackType values
    assert_eq!(atlas.action_damage_type(7477), DamageType::Physical);
    assert_eq!(atlas.action_damage_type(7504), DamageType::Physical);
    assert_eq!(atlas.action_damage_type(7527), DamageType::Magic);
    assert_eq!(atlas.action_damage_type(25865), DamageType::Magic);
    assert_eq!(atlas.action_damage_type(7861), DamageType::Unique);
    assert_eq!(atlas.action_damage_type(7862), DamageType::Unique);
    assert_eq!(atlas.action_damage_type(999_999), DamageType::None);
}

#[test]
fn cn_action_exd_classifies_samurai_redmage_and_scholar_damage_types() {
    let Some(root) = local_ffxiv_root() else {
        assert!(
            !require_local_assets(),
            "ERA_REQUIRE_LOCAL_ASSETS=1 requires local CN FFXIV installation"
        );
        return;
    };

    let iw = Arc::new(Ironworks::new().with_resource(SqPack::new(Install::at(&root))));
    let excel = client_excel(iw);

    // Samurai: weaponskills/oGCDs -> Physical (AttackType=-1), LB1-3 -> Unique (AttackType=8)
    let sam_physical = [
        7477, 7478, 7479, 7480, 7481, 7482, 7483, 7484, 7485, 7486, 7487, 7488, 7489, 16484,
        16485, 16486, 7490, 7491, 7492, 7493, 7496, 16481, 16487, 36963, 25780, 25781, 25782,
        36964, 36965, 36966, 36967, 36968, 7863,
    ];
    for id in sam_physical {
        assert_eq!(
            read_action_damage_type_exd(&excel, id),
            Some(DamageType::Physical),
            "SAM action {id} must be Physical in Action.exd"
        );
    }
    for id in [200, 201, 7861] {
        assert_eq!(
            read_action_damage_type_exd(&excel, id),
            Some(DamageType::Unique),
            "SAM LB action {id} has AttackType=8 (Limit Break -> Unique) in Action.exd"
        );
    }
    for id in [7494, 7498, 7499, 16482] {
        assert_eq!(
            read_action_damage_type_exd(&excel, id),
            Some(DamageType::None),
            "SAM buff action {id} has AttackType=0 (None) in Action.exd"
        );
    }

    // Red Mage: unenchanted melee + physical oGCDs -> Physical; enchanted melee + spells -> Magic;
    // LB1-3 (203/204/7862) -> Unique (AttackType=8 Limit Break)
    let rdm_physical = [7504, 7506, 7512, 7513, 7515, 7516, 7517, 7519, 16527, 16529];
    for id in rdm_physical {
        assert_eq!(
            read_action_damage_type_exd(&excel, id),
            Some(DamageType::Physical),
            "RDM physical action {id} must be Physical in Action.exd"
        );
    }
    let rdm_magic = [
        7503, 7505, 7507, 7509, 7510, 7511, 7524, 7525, 7526, 7527, 7528, 7529, 7530, 16524,
        16525, 16526, 16528, 16530, 25855, 25856, 25858, 37002, 37003, 37004, 37005, 37006, 37007,
        45960, 45961, 45962,
    ];
    for id in rdm_magic {
        assert_eq!(
            read_action_damage_type_exd(&excel, id),
            Some(DamageType::Magic),
            "RDM magic/enchanted action {id} must be Magic in Action.exd"
        );
    }
    for id in [203, 204, 7862] {
        assert_eq!(
            read_action_damage_type_exd(&excel, id),
            Some(DamageType::Unique),
            "RDM LB action {id} has AttackType=8 (Limit Break -> Unique) in Action.exd"
        );
    }

    // Scholar: Broil/Ruin/Art of War/Energy Drain/DoT actions -> Magic (AttackType=5); Chain -> None
    let sch_magic = [
        17869, 3584, 7435, 16541, 25865, 178, 17870, 17864, 17865, 16540, 16539, 25866, 167, 37012,
    ];
    for id in sch_magic {
        assert_eq!(
            read_action_damage_type_exd(&excel, id),
            Some(DamageType::Magic),
            "SCH action {id} must be Magic in Action.exd"
        );
    }
    assert_eq!(
        read_action_damage_type_exd(&excel, 7436),
        Some(DamageType::None),
        "SCH Chain Stratagem (7436) has AttackType=0 (None)"
    );
}

#[test]
fn combat_event_syncs_damage_type_icons_across_flying_text_and_chat_log() {
    let mut feed = CombatEventFeed::new();
    let mut fly = FlyingTextManager::new();
    let mut chat = ChatLogState::new();
    let cfg = FlyingTextConfig::default();
    let tgt = TargetHandleKey {
        selector_raw: 0x1010_0042,
        block_id_raw: 7,
    };

    let cases: [(&str, bool, DamageType, DamageType, ChatInlineIcon); 5] = [
        ("回刺", false, DamageType::Physical, DamageType::Physical, ChatInlineIcon::Physical),
        ("魔回刺", false, DamageType::Magic, DamageType::Magic, ChatInlineIcon::Magic),
        ("赤红灾变", false, DamageType::Unique, DamageType::Unique, ChatInlineIcon::Unique),
        ("无属性测试", false, DamageType::None, DamageType::None, ChatInlineIcon::None),
        ("蛊毒法", true, DamageType::Magic, DamageType::None, ChatInlineIcon::None),
    ];

    for (idx, &(label, is_dot, in_dt, exp_fly_dt, exp_chat_icon)) in cases.iter().enumerate() {
        let seq = feed.push(
            idx as f32 * 0.2,
            (12, idx as u8),
            CombatEventKind::DamageDealt {
                target_handle: tgt,
                target_name: "东方木人".to_string(),
                world_pos: Vec3::new(0.0, 1.5, -4.0),
                action_name: label.to_string(),
                amount: 1000 + idx as i32,
                is_dot,
                damage_type: in_dt,
                emphasis: HitEmphasis::Normal,
                killed: false,
            },
        );
        let ev = CombatEvent {
            seq,
            wall_hour: 12,
            wall_min: idx as u8,
            time_secs: idx as f32 * 0.2,
            kind: CombatEventKind::DamageDealt {
                target_handle: tgt,
                target_name: "东方木人".to_string(),
                world_pos: Vec3::new(0.0, 1.5, -4.0),
                action_name: label.to_string(),
                amount: 1000 + idx as i32,
                is_dot,
                damage_type: in_dt,
                emphasis: HitEmphasis::Normal,
                killed: false,
            },
        };
        let lines = format_combat_event_lines(&ev);
        let dmg_line = lines.last().expect("damage line");
        assert_eq!(dmg_line.inline_icon, exp_chat_icon, "ChatLog icon mismatch for {label}");
        assert_eq!(
            dmg_line.inline_icon.hud_sprite(),
            exp_fly_dt.hud_sprite(),
            "ChatLog and FlyingText must resolve the exact same HudSprite for {label}"
        );
    }

    fly.update(0.016, &feed, &cfg);
    chat.update(&feed);
    assert_eq!(fly.active_count(), cases.len());
    for (item, &(label, _, _, exp_fly_dt, _)) in fly.items().iter().zip(cases.iter()) {
        assert_eq!(item.damage_type, exp_fly_dt, "FlyingText icon mismatch for {label}");
    }

    // Verify incoming DamageTaken retains Physical icon for hostile hits and None for environmental
    let hostile = CombatEvent {
        seq: 100,
        wall_hour: 12,
        wall_min: 10,
        time_secs: 5.0,
        kind: CombatEventKind::DamageTaken {
            world_pos: Vec3::ZERO,
            attacker_name: "大树守卫".to_string(),
            action_name: None,
            amount: 250,
            kind: DamageTakenKind::HostileAttack,
            mitigated_label: None,
            mitigated_hp: 0,
            pacing_note: None,
        },
    };
    assert_eq!(format_combat_event_lines(&hostile)[0].inline_icon, ChatInlineIcon::Physical);

    let env = CombatEvent {
        seq: 101,
        wall_hour: 12,
        wall_min: 11,
        time_secs: 6.0,
        kind: CombatEventKind::DamageTaken {
            world_pos: Vec3::ZERO,
            attacker_name: "猩红腐败".to_string(),
            action_name: None,
            amount: 40,
            kind: DamageTakenKind::Environmental,
            mitigated_label: None,
            mitigated_hp: 0,
            pacing_note: None,
        },
    };
    assert_eq!(format_combat_event_lines(&env)[0].inline_icon, ChatInlineIcon::None);
}

#[test]
fn synthetic_fallback_atlas_provides_safe_damage_types_without_local_client() {
    let manifest = HudAtlasManifest {
        actions: vec![
            catalog_entry(7477, "刃风", "战技"),
            catalog_entry(25865, "极炎法", "魔法"),
            catalog_entry(7862, "赤红灾变", "极限技"),
        ],
        status_icons: Vec::new(),
        job_sheets: Vec::new(),
    };
    let atlas = PackedHudAtlas::synthetic_fallback(&manifest);
    assert_eq!(atlas.action_damage_type(7477), DamageType::Physical);
    assert_eq!(atlas.action_damage_type(25865), DamageType::Magic);
    assert_eq!(atlas.action_damage_type(7862), DamageType::Unique);
    assert_eq!(atlas.action_damage_type(0), DamageType::None);
    assert!(atlas.sprite_uv(HudSprite::DamageTypePhysical).is_some());
    assert!(atlas.sprite_uv(HudSprite::DamageTypeMagic).is_some());
    assert!(atlas.sprite_uv(HudSprite::DamageTypeUnique).is_some());
}
