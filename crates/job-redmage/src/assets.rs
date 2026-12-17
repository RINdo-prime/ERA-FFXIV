//! Red Mage FFXIV action catalog, cast VFX/SCD cache IDs, and HUD atlas manifest.
//!
//! All IDs verified directly from local CN FFXIV `2026.11.03` SqPack (`Action.exd`, `Status.exd`,
//! `ActionCastTimeline.exd`, `ActionCastVFX.exd`, `VFX.exd`) via `audit_red_mage --w09b-details`.

use er_ffxiv_core::ffxiv_assets::{ActionCatalogEntry, HudAtlasManifest};

/// Synthetic cache ID for Jolt-family cast VFX & charging audio (`Action[7503]`):
/// `cmrd_castx0h.avfx` + `cmrd_sbwep0h.avfx @ f8` + `cmat_ligct0c.avfx`;
/// `SE_VFX_Wep_Rdm_Cast_c.scd @ f0` + `SE_VFX_Abi_Rdm_SetOrb_c.scd @ f8`.
pub const ACTION_RDM_CAST_VFX_JOLT: u32 = 7910;
/// Synthetic cache ID for Verthunder-family cast VFX & charging audio (`Action[7505]`):
/// `cmbl_castx0c.avfx` + `cmrd_sbwep0h.avfx @ f8` + `cmat_thnct0c.avfx`;
/// `SE_VFX_common.scd @ f0` + `SE_VFX_Abi_Rdm_SetOrb_c.scd @ f8`.
pub const ACTION_RDM_CAST_VFX_THUNDER: u32 = 7911;

pub(crate) const RDM_CAST_ENTRIES: &[(u32, u32, &str)] = &[
    (ACTION_RDM_CAST_VFX_JOLT, 7503, "摇荡系咏唱"),
    (ACTION_RDM_CAST_VFX_THUNDER, 7505, "赤闪雷系咏唱"),
    (40203, 203, "苍穹破碎蓄力"),
    (40204, 204, "星体风暴蓄力"),
    (47862, 7862, "赤红灾变蓄力"),
    (47507, 7507, "赤疾风"),
    (47509, 7509, "散碎"),
    (47510, 7510, "赤火炎"),
    (47511, 7511, "赤飞石"),
    (47514, 7514, "赤治疗"),
    (47523, 7523, "赤复活"),
    (56524, 16524, "赤震雷"),
    (56525, 16525, "赤烈风"),
    (56526, 16526, "冲击"),
    (65856, 25856, "赤暴风"),
    (65880, 25880, "催眠"),
];

pub fn native_media_action_ids() -> Vec<u32> {
    crate::catalog::ALL.iter().map(|data| data.id).collect()
}

/// Red Mage custom `HudSprite` identifiers packed into the job's single static `PackedHudAtlas`.
pub mod sprites {
    use er_ffxiv_core::ffxiv_assets::HudSprite;

    /// `Status[1249]` 连续咏唱 (`icon = 213406`).
    pub const STATUS_DUALCAST: HudSprite = HudSprite::Custom(201);
    /// `Status[1234]` 赤火炎预备 (`icon = 213402`).
    pub const STATUS_VERFIRE_READY: HudSprite = HudSprite::Custom(202);
    /// `Status[1235]` 赤飞石预备 (`icon = 213403`).
    pub const STATUS_VERSTONE_READY: HudSprite = HudSprite::Custom(203);
    pub const STATUS_ACCELERATION: HudSprite = HudSprite::Custom(204);
    pub const STATUS_EMBOLDEN: HudSprite = HudSprite::Custom(205);
    pub const STATUS_SWORDPLAY: HudSprite = HudSprite::Custom(206);
    pub const STATUS_THORNS: HudSprite = HudSprite::Custom(207);
    pub const STATUS_GRAND_IMPACT: HudSprite = HudSprite::Custom(208);
    pub const STATUS_PREFULGENCE: HudSprite = HudSprite::Custom(209);
    pub const STATUS_SWIFTCAST: HudSprite = HudSprite::Custom(210);
    pub const STATUS_LUCID: HudSprite = HudSprite::Custom(211);
    pub const STATUS_SURECAST: HudSprite = HudSprite::Custom(212);
    pub const STATUS_MAGICK_BARRIER: HudSprite = HudSprite::Custom(213);
    /// CN `Status[1203]` (Addle), loaded at high resolution by the shared atlas loader.
    pub const STATUS_ADDLE: HudSprite = HudSprite::Custom(214);
}

pub fn redmage_action_catalog() -> Vec<ActionCatalogEntry> {
    crate::catalog::ALL
        .iter()
        .map(|data| ActionCatalogEntry {
            action_id: data.id,
            fallback_icon_id: data.icon,
            fallback_name_cn: data.name,
            fallback_category_cn: match data.category {
                2 => "魔法",
                3 => "战技",
                4 => "能力",
                _ => "极限技",
            },
            cast_secs: data.cast_secs(),
            recast_secs: data.recast_secs(),
            cost_text: match data.mp_cost() {
                200 => "MP 200",
                300 => "MP 300",
                400 => "MP 400",
                500 => "MP 500",
                800 => "MP 800",
                2400 => "MP 2400",
                _ => "",
            },
            prefer_fallback_on_placeholder: false,
        })
        .collect()
}

/// Red Mage skill icons, statuses, and native Balance Gauge in one D3D12 atlas.
pub fn redmage_hud_manifest() -> HudAtlasManifest {
    HudAtlasManifest {
        actions: redmage_action_catalog(),
        status_icons: vec![
            (sprites::STATUS_DUALCAST, 213406),
            (sprites::STATUS_VERFIRE_READY, 213402),
            (sprites::STATUS_VERSTONE_READY, 213403),
            (sprites::STATUS_ACCELERATION, 213405),
            (sprites::STATUS_EMBOLDEN, 213409),
            (sprites::STATUS_SWORDPLAY, 218665),
            (sprites::STATUS_THORNS, 213411),
            (sprites::STATUS_GRAND_IMPACT, 213412),
            (sprites::STATUS_PREFULGENCE, 213413),
            (sprites::STATUS_SWIFTCAST, 210454),
            (sprites::STATUS_LUCID, 213909),
            (sprites::STATUS_SURECAST, 210452),
            (sprites::STATUS_MAGICK_BARRIER, 213408),
            (sprites::STATUS_ADDLE, 213917),
        ],
        job_sheets: crate::gauge::SHEETS.to_vec(),
    }
}
