//! Samurai-specific FFXIV action catalogs, custom HUD gauge/status sprite IDs,
//! AVFX prewarm manifest, and `.scd` audio probe manifest.

use er_ffxiv_core::ffxiv_assets::{
    ActionCatalogEntry, HudAtlasManifest, HudSheetCrops, TexCropSpec,
};

use crate::samurai::{IaijutsuVariant, SamSkill};

/// Action ID for 雪风 (Yukikaze).
pub const ACTION_YUKIKAZE: u32 = 7480;
/// Action ID for 燕飞 (Enpi).
pub const ACTION_ENPI: u32 = 7486;
/// Action ID for 纷乱雪月花 居合术纳刀蓄力读条 (3-Sen frost cast AVFX, `Action[7487].col6=48`).
pub const ACTION_IAIJUTSU_CAST: u32 = 7867;
/// Action ID for 彼岸花/天下五剑/天道五剑 居合术纳刀蓄力读条 (`Action[7488].col6=40`).
pub const ACTION_IAIJUTSU_CAST_COMMON: u32 = 7868;
/// Synthetic cache ID for Samurai LB3 (`7861`) cast AVFX & audio (`cmkt_castx0t.avfx`).
pub const ACTION_SAM_LB_CAST: u32 = crate::anim::ACTION_SAM_LB_CAST;
/// Synthetic cache ID for Ogi Namikiri (`25781`) cast AVFX & audio (`mgc_2kt008c0x.avfx`).
pub const ACTION_OGI_CAST: u32 = 7870;
/// Synthetic cache ID for Tendo Setsugekka (`36966`) cast AVFX & audio (`mgc_2kt011c0x.avfx`).
pub const ACTION_TENDO_MIDARE_CAST: u32 = 7871;
/// Synthetic cache ID for Melee LB1/LB2 (`200`/`201`) cast AVFX & audio (`cmml_castx1f.avfx` + `lbk_melee_start.tmb`).
pub const ACTION_MELEE_LB_CAST: u32 = 7872;

/// All 6 cached cast-stance AVFX/SCD IDs (used for clean interrupt/completion/dormancy teardown).
pub const ALL_SAM_CAST_CACHE_IDS: [u32; 6] = [
    ACTION_IAIJUTSU_CAST,
    ACTION_IAIJUTSU_CAST_COMMON,
    ACTION_SAM_LB_CAST,
    ACTION_OGI_CAST,
    ACTION_TENDO_MIDARE_CAST,
    ACTION_MELEE_LB_CAST,
];

/// All 26 executable M2 core Samurai Action IDs.
pub const ALL_M2_SAMURAI_ACTION_IDS: [u32; 26] = [
    7477,  // 刃风 (Hakaze)
    7478,  // 阵风 (Jinpu)
    7481,  // 月光 (Gekko)
    7479,  // 士风 (Shifu)
    7482,  // 花车 (Kasha)
    7480,  // 雪风 (Yukikaze)
    7483,  // 风雅 (Fuga)
    7484,  // 满月 (Mangetsu)
    7485,  // 樱花 (Oka)
    7489,  // 彼岸花 (Higanbana - 1 Sen Iaijutsu)
    7488,  // 天下五剑 (Tenka Goken - 2 Sen Iaijutsu)
    7487,  // 纷乱雪月花 (Midare Setsugekka - 3 Sen Iaijutsu)
    16484, // 回返彼岸花 (Kaeshi: Higanbana)
    16485, // 回返五剑 (Kaeshi: Goken)
    16486, // 回返雪月花 (Kaeshi: Setsugekka)
    7486,  // 燕飞 (Enpi)
    7490,  // 必杀剑·震天 (Hissatsu: Shinten)
    7491,  // 必杀剑·九天 (Hissatsu: Kyuten)
    7492,  // 必杀剑·晓天 (Hissatsu: Gyoten)
    7493,  // 必杀剑·夜天 (Hissatsu: Yaten)
    7496,  // 必杀剑·红莲 (Hissatsu: Guren)
    16481, // 必杀剑·闪影 (Hissatsu: Senei)
    16487, // 照破 (Shoha)
    7499,  // 明镜止水 (Meikyo Shisui)
    16482, // 意气冲天 (Ikishoten)
    7498,  // 心眼 (Third Eye)
];

/// Complete 46 executable Samurai Action IDs (26 M2 + 20 W07b: 6.0/7.0 + Kaiten + LB1/2/3 + 6 Role Actions).
pub const ALL_SAMURAI_ACTION_IDS: [u32; 46] = [
    // M2 core 26
    7477, 7478, 7481, 7479, 7482, 7480, 7483, 7484, 7485, 7489, 7488, 7487, 16484, 16485, 16486,
    7486, 7490, 7491, 7492, 7493, 7496, 16481, 16487, 7499, 16482, 7498,
    // W07b 20 expansions (Kaiten + 6.0/7.0 + LB1/2/3 + 6 Melee Role Actions)
    7494,  // 必杀剑·回天
    25780, // 风光
    25781, // 奥义斩浪
    25782, // 回返斩浪
    36962, // 天眼通
    36963, // 晓风
    36964, // 残心
    36965, // 天道五剑
    36966, // 天道雪月花
    36967, // 天道回返五剑
    36968, // 天道回返雪月花
    200,   // 勇猛烈斩 (LB1)
    201,   // 刀光剑舞 (LB2)
    7861,  // 生者必灭 (LB3)
    7541,  // 内丹
    7542,  // 浴血
    7546,  // 真北
    7548,  // 亲疏自行
    7549,  // 牵制
    7863,  // 扫腿
];

/// Authentic Phase-1 cast-stance AVFX entries (`(cache_id, source_action_id, label)`).
pub const SAM_CAST_VFX_ENTRIES: [(u32, u32, &str); 6] = [
    (ACTION_IAIJUTSU_CAST, 7487, "居合术·雪月花蓄力"),
    (ACTION_IAIJUTSU_CAST_COMMON, 7488, "居合术·纳刀蓄力"),
    (ACTION_SAM_LB_CAST, 7861, "极限技·生者必灭蓄力"),
    (ACTION_OGI_CAST, 25781, "奥义斩浪蓄力"),
    (ACTION_TENDO_MIDARE_CAST, 36966, "天道雪月花蓄力"),
    (ACTION_MELEE_LB_CAST, 200, "近战极限技蓄力"),
];

/// Authentic Phase-1 cast-stance charging audio entries (`(cache_id, source_action_id, label)`).
/// Resolved 100% data-driven from `Action[src].col6 (ActionCastVFX) -> VFX -> .avfx -> embedded .scd`
/// with automatic `Action[src].col5 (ActionCastTimeline) -> ActionTimeline -> .tmb` fallback for LB1/2.
pub const SAM_CAST_AUDIO_ENTRIES: [(u32, u32, &str); 6] = [
    (ACTION_IAIJUTSU_CAST, 7487, "居合术·雪月花蓄力"),
    (ACTION_IAIJUTSU_CAST_COMMON, 7488, "居合术·纳刀蓄力"),
    (ACTION_SAM_LB_CAST, 7861, "极限技·生者必灭蓄力"),
    (ACTION_OGI_CAST, 25781, "奥义斩浪蓄力"),
    (ACTION_TENDO_MIDARE_CAST, 36966, "天道雪月花蓄力"),
    (ACTION_MELEE_LB_CAST, 200, "近战极限技蓄力"),
];

/// Authentic FFXIV Samurai job-gauge UI audio cue identifiers (verified against CN `SE_UI.scd`).
///
/// Authentic FFXIV Samurai behavior:
/// - Gaining Sen (雪/月/花), crossing 50 Kenki, and Third Eye proc emit NO `SE_UI.scd` gauge cue.
/// - Reaching 100 Kenki triggers `SE_UI[79]` (`wave=153`).
/// - Reaching 3 Meditation stacks triggers `SE_UI[80]` (`wave=155`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SamGaugeCue {
    /// Kenki reached full capacity (`< 100 -> 100`).
    KenkiFull = 0,
    /// Meditation reached full 3 stacks (`< 3 -> 3`, Shoha ready).
    MeditationFull = 1,
}

impl SamGaugeCue {
    pub const COUNT: usize = 2;

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn label_cn(self) -> &'static str {
        match self {
            Self::KenkiFull => "剑气蓄满(100)",
            Self::MeditationFull => "三档剑压(3)",
        }
    }
}

/// Read-only CN FFXIV `sound/system/SE_UI.scd` (`CRI HCA 0x1A`) source specification for Samurai
/// job-gauge cues. Decoded natively via `er-ffxiv-core`'s pure-Rust CRI HCA decoder using
/// verified official 1-based FFXIV `SE_UI` Sound IDs:
/// - `KenkiFull`: `SE_UI[79]` (`wave=153`, 1.34s, `peak=0.97`)
/// - `MeditationFull`: `SE_UI[80]` (`wave=155`, 2.00s, `peak=1.00`)
#[derive(Debug, Clone, Copy)]
pub struct SamGaugeCueSpec {
    pub cue: SamGaugeCue,
    /// Official 1-based FFXIV `SE_UI.scd` Sound Entry ID (`1..=80`).
    pub se_ui_sound_id: u32,
    pub relative_gain: f32,
}

pub const SAM_GAUGE_CUE_SPECS: [SamGaugeCueSpec; SamGaugeCue::COUNT] = [
    SamGaugeCueSpec {
        cue: SamGaugeCue::KenkiFull,
        se_ui_sound_id: 79,
        relative_gain: 0.95,
    },
    SamGaugeCueSpec {
        cue: SamGaugeCue::MeditationFull,
        se_ui_sound_id: 80,
        relative_gain: 0.95,
    },
];

/// Samurai-specific `HudSprite::Custom(id)` sprite identifiers.
pub mod sprites {
    use er_ffxiv_core::ffxiv_assets::HudSprite;

    // Sen Gauge (`ui/uld/jobhudsam1_hr1.tex`)
    pub const SEN_SETSU_LIT: HudSprite = HudSprite::Custom(101);
    pub const SEN_GETSU_LIT: HudSprite = HudSprite::Custom(102);
    pub const SEN_KA_LIT: HudSprite = HudSprite::Custom(103);
    pub const SEN_SETSU_DARK: HudSprite = HudSprite::Custom(104);
    pub const SEN_GETSU_DARK: HudSprite = HudSprite::Custom(105);
    pub const SEN_KA_DARK: HudSprite = HudSprite::Custom(106);
    pub const SEN_SETSU_KANJI: HudSprite = HudSprite::Custom(107);
    pub const SEN_GETSU_KANJI: HudSprite = HudSprite::Custom(108);
    pub const SEN_KA_KANJI: HudSprite = HudSprite::Custom(109);
    pub const SEN_SETSU_HALO: HudSprite = HudSprite::Custom(110);
    pub const SEN_GETSU_HALO: HudSprite = HudSprite::Custom(111);
    pub const SEN_KA_HALO: HudSprite = HudSprite::Custom(112);
    // Authentic `jobhudsam1.uld` 49-timeline light-up transition layers (flash core, dual-layer kanji, pulse)
    pub const SEN_FLASH_CORE: HudSprite = HudSprite::Custom(113);
    pub const SEN_SETSU_KANJI_WHITE: HudSprite = HudSprite::Custom(114);
    pub const SEN_SETSU_KANJI_GLOW: HudSprite = HudSprite::Custom(115);
    pub const SEN_GETSU_KANJI_WHITE: HudSprite = HudSprite::Custom(116);
    pub const SEN_GETSU_KANJI_GLOW: HudSprite = HudSprite::Custom(117);
    pub const SEN_KA_KANJI_WHITE: HudSprite = HudSprite::Custom(118);
    pub const SEN_KA_KANJI_GLOW: HudSprite = HudSprite::Custom(119);
    pub const SEN_SETSU_PULSE: HudSprite = HudSprite::Custom(150);
    pub const SEN_GETSU_PULSE: HudSprite = HudSprite::Custom(151);
    pub const SEN_KA_PULSE: HudSprite = HudSprite::Custom(152);

    // Kenki Katana & Meditation 3-Diamond Gauge (`ui/uld/jobhudsam0_hr1.tex`)
    pub const KENKI_HILT: HudSprite = HudSprite::Custom(120);
    pub const KENKI_BLADE_SILVER: HudSprite = HudSprite::Custom(121);
    pub const KENKI_BLADE_RED: HudSprite = HudSprite::Custom(122);
    pub const KENKI_BLADE_GLOW: HudSprite = HudSprite::Custom(123);
    pub const MEDITATION_TRAY: HudSprite = HudSprite::Custom(124);
    pub const MEDITATION_GEM: HudSprite = HudSprite::Custom(125);
    pub const MEDITATION_GLOW: HudSprite = HudSprite::Custom(126);
    // Authentic `jobhudsam0.uld` ink number plate, blade slash flare, starburst & hilt tassel
    pub const KENKI_NUM_BG: HudSprite = HudSprite::Custom(127);
    pub const KENKI_SLASH_FLARE: HudSprite = HudSprite::Custom(128);
    pub const KENKI_STAR_BURST: HudSprite = HudSprite::Custom(129);
    pub const KENKI_TASSEL: HudSprite = HudSprite::Custom(153);

    // SAM Status Buff & Target Debuff Icons (`ui/icon/213000/*_hr1.tex`, `219000/*_hr1.tex`, reverse-engineered from CN Status.exd)
    pub const STATUS_FUGETSU: HudSprite = HudSprite::Custom(130);
    pub const STATUS_FUKA: HudSprite = HudSprite::Custom(131);
    pub const STATUS_MEIKYO: HudSprite = HudSprite::Custom(132);
    pub const STATUS_THIRD_EYE: HudSprite = HudSprite::Custom(133);
    pub const STATUS_HIGANBANA: HudSprite = HudSprite::Custom(134);
    pub const STATUS_ENHANCED_ENPI: HudSprite = HudSprite::Custom(135);
    pub const STATUS_KAITEN: HudSprite = HudSprite::Custom(136);
    pub const STATUS_OGI_READY: HudSprite = HudSprite::Custom(137);
    pub const STATUS_ZANSHIN_READY: HudSprite = HudSprite::Custom(138);
    pub const STATUS_TENDO: HudSprite = HudSprite::Custom(139);
    pub const STATUS_TENGENTSU: HudSprite = HudSprite::Custom(140);
    pub const STATUS_TENGENTSU_HOT: HudSprite = HudSprite::Custom(141);
    pub const STATUS_TRUE_NORTH: HudSprite = HudSprite::Custom(142);
    pub const STATUS_BLOODBATH: HudSprite = HudSprite::Custom(143);
    pub const STATUS_ARMS_LENGTH: HudSprite = HudSprite::Custom(144);
    pub const STATUS_FEINT: HudSprite = HudSprite::Custom(145);
    /// CN `Status[3852] 燕回返预备` (`icon=213315`, 30s).
    pub const STATUS_TSUBAME_READY: HudSprite = HudSprite::Custom(146);

    pub const ALL_SAM_CUSTOM: [HudSprite; 50] = [
        SEN_SETSU_LIT,
        SEN_GETSU_LIT,
        SEN_KA_LIT,
        SEN_SETSU_DARK,
        SEN_GETSU_DARK,
        SEN_KA_DARK,
        SEN_SETSU_KANJI,
        SEN_GETSU_KANJI,
        SEN_KA_KANJI,
        SEN_SETSU_HALO,
        SEN_GETSU_HALO,
        SEN_KA_HALO,
        SEN_FLASH_CORE,
        SEN_SETSU_KANJI_WHITE,
        SEN_SETSU_KANJI_GLOW,
        SEN_GETSU_KANJI_WHITE,
        SEN_GETSU_KANJI_GLOW,
        SEN_KA_KANJI_WHITE,
        SEN_KA_KANJI_GLOW,
        SEN_SETSU_PULSE,
        SEN_GETSU_PULSE,
        SEN_KA_PULSE,
        KENKI_HILT,
        KENKI_BLADE_SILVER,
        KENKI_BLADE_RED,
        KENKI_BLADE_GLOW,
        MEDITATION_TRAY,
        MEDITATION_GEM,
        MEDITATION_GLOW,
        KENKI_NUM_BG,
        KENKI_SLASH_FLARE,
        KENKI_STAR_BURST,
        KENKI_TASSEL,
        STATUS_FUGETSU,
        STATUS_FUKA,
        STATUS_MEIKYO,
        STATUS_THIRD_EYE,
        STATUS_HIGANBANA,
        STATUS_ENHANCED_ENPI,
        STATUS_KAITEN,
        STATUS_OGI_READY,
        STATUS_ZANSHIN_READY,
        STATUS_TENDO,
        STATUS_TENGENTSU,
        STATUS_TENGENTSU_HOT,
        STATUS_TRUE_NORTH,
        STATUS_BLOODBATH,
        STATUS_ARMS_LENGTH,
        STATUS_FEINT,
        STATUS_TSUBAME_READY,
    ];
}

const SAM_SEN_SHEET_CROPS: [TexCropSpec; 22] = [
    TexCropSpec { sprite: sprites::SEN_SETSU_LIT, x: 0, y: 0, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_GETSU_LIT, x: 160, y: 0, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_KA_LIT, x: 320, y: 0, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_SETSU_DARK, x: 0, y: 160, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_GETSU_DARK, x: 160, y: 160, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_KA_DARK, x: 320, y: 160, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_SETSU_KANJI, x: 0, y: 320, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_GETSU_KANJI, x: 160, y: 320, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_KA_KANJI, x: 320, y: 320, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_SETSU_HALO, x: 0, y: 480, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_GETSU_HALO, x: 160, y: 480, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_KA_HALO, x: 320, y: 480, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_FLASH_CORE, x: 636, y: 480, w: 108, h: 108, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_SETSU_KANJI_WHITE, x: 480, y: 0, w: 116, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_SETSU_KANJI_GLOW, x: 596, y: 0, w: 116, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_KA_KANJI_WHITE, x: 480, y: 160, w: 116, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_KA_KANJI_GLOW, x: 596, y: 160, w: 116, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_GETSU_KANJI_WHITE, x: 480, y: 320, w: 116, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_GETSU_KANJI_GLOW, x: 596, y: 320, w: 116, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_SETSU_PULSE, x: 0, y: 640, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_GETSU_PULSE, x: 160, y: 640, w: 160, h: 160, clamp_edge: false },
    TexCropSpec { sprite: sprites::SEN_KA_PULSE, x: 320, y: 640, w: 160, h: 160, clamp_edge: false },
];

const SAM_KENKI_SHEET_CROPS: [TexCropSpec; 11] = [
    TexCropSpec { sprite: sprites::KENKI_HILT, x: 0, y: 0, w: 232, h: 100, clamp_edge: false },
    TexCropSpec { sprite: sprites::KENKI_BLADE_RED, x: 232, y: 0, w: 556, h: 100, clamp_edge: false },
    TexCropSpec { sprite: sprites::KENKI_BLADE_SILVER, x: 232, y: 100, w: 556, h: 100, clamp_edge: false },
    TexCropSpec { sprite: sprites::KENKI_BLADE_GLOW, x: 232, y: 200, w: 556, h: 100, clamp_edge: false },
    TexCropSpec { sprite: sprites::MEDITATION_TRAY, x: 0, y: 352, w: 204, h: 124, clamp_edge: false },
    TexCropSpec { sprite: sprites::MEDITATION_GEM, x: 132, y: 156, w: 48, h: 40, clamp_edge: false },
    TexCropSpec { sprite: sprites::MEDITATION_GLOW, x: 132, y: 196, w: 92, h: 92, clamp_edge: false },
    TexCropSpec { sprite: sprites::KENKI_NUM_BG, x: 204, y: 352, w: 124, h: 68, clamp_edge: true },
    TexCropSpec { sprite: sprites::KENKI_SLASH_FLARE, x: 232, y: 300, w: 380, h: 52, clamp_edge: false },
    TexCropSpec { sprite: sprites::KENKI_STAR_BURST, x: 0, y: 232, w: 120, h: 120, clamp_edge: false },
    TexCropSpec { sprite: sprites::KENKI_TASSEL, x: 0, y: 100, w: 64, h: 132, clamp_edge: false },
];

/// Complete authoritative list of all 48 SAM action IDs
/// (32 base/expansion slots + 6 classic Iai/Kaeshi + 3 7.0 upgrades + 1 Kaeshi Namikiri + 4 Tendo + 2 LB2/LB3).
pub fn all_sam_action_catalog() -> Vec<ActionCatalogEntry> {
    let mut list = Vec::with_capacity(48);
    for skill in SamSkill::ALL {
        let m = skill.meta();
        let fallback_icon_id = match skill {
            SamSkill::Hakaze => 3151,
            SamSkill::Jinpu => 3152,
            SamSkill::Gekko => 3158,
            SamSkill::Shifu => 3156,
            SamSkill::Kasha => 3164,
            SamSkill::Yukikaze => 3166,
            SamSkill::Fuga => 3157,
            SamSkill::Mangetsu => 3163,
            SamSkill::Oka => 3165,
            SamSkill::Enpi => 3155,
            SamSkill::Iaijutsu => 3159,
            SamSkill::TsubameGaeshi => 3180,
            SamSkill::HissatsuShinten => 3173,
            SamSkill::HissatsuKyuten => 3174,
            SamSkill::HissatsuGyoten => 3169,
            SamSkill::HissatsuYaten => 3170,
            SamSkill::HissatsuGuren => 3177,
            SamSkill::HissatsuSenei => 3178,
            SamSkill::Shoha => 3184,
            SamSkill::MeikyoShisui => 3167,
            SamSkill::Ikishoten => 3179,
            SamSkill::ThirdEye => 3153,
            // W07b 10 expansion slots (Kaiten 7494 uses clean golden aura HD icon 003176_hr1.tex since 003171 has a baked red slash in 7.x!)
            SamSkill::HissatsuKaiten => 3176,
            SamSkill::OgiNamikiri => 3187,
            SamSkill::Zanshin => 3192,
            SamSkill::LimitBreak => 103,
            SamSkill::SecondWind => 821,
            SamSkill::Bloodbath => 823,
            SamSkill::TrueNorth => 827,
            SamSkill::ArmsLength => 822,
            SamSkill::Feint => 828,
            SamSkill::LegSweep => 824,
        };
        let cost_text = match skill {
            SamSkill::HissatsuShinten
            | SamSkill::HissatsuKyuten
            | SamSkill::HissatsuGuren
            | SamSkill::HissatsuSenei => "25 剑气",
            SamSkill::HissatsuGyoten | SamSkill::HissatsuYaten => "10 剑气",
            SamSkill::HissatsuKaiten => "20 剑气",
            SamSkill::Zanshin => "30 剑气",
            SamSkill::Shoha => "3 层剑压",
            SamSkill::Iaijutsu => "1–3 闪",
            SamSkill::TsubameGaeshi => "燕回返预备",
            SamSkill::OgiNamikiri => "奥义斩浪预备",
            SamSkill::LimitBreak => "极限槽 1–3 段",
            _ => "",
        };
        list.push(ActionCatalogEntry {
            action_id: m.action_id,
            fallback_icon_id,
            fallback_name_cn: m.name_cn,
            fallback_category_cn: if skill == SamSkill::LimitBreak {
                "极限技"
            } else if m.is_gcd {
                "战技"
            } else {
                "能力"
            },
            cast_secs: m.cast_secs,
            recast_secs: if m.is_gcd && m.cooldown_secs <= 0.0 {
                2.5
            } else {
                m.cooldown_secs
            },
            cost_text,
            prefer_fallback_on_placeholder: skill == SamSkill::HissatsuKaiten,
        });
    }

    for (variant, iai_icon, kaeshi_icon, sen_cost) in [
        (IaijutsuVariant::Higanbana, 3160u32, 3181u32, "1 闪"),
        (IaijutsuVariant::TenkaGoken, 3161u32, 3182u32, "2 闪"),
        (IaijutsuVariant::MidareSetsugekka, 3162u32, 3183u32, "3 闪"),
    ] {
        list.push(ActionCatalogEntry {
            action_id: variant.iaijutsu_action_id(),
            fallback_icon_id: iai_icon,
            fallback_name_cn: variant.iaijutsu_name_cn(),
            fallback_category_cn: "战技",
            cast_secs: 1.3,
            recast_secs: 2.5,
            cost_text: sen_cost,
            prefer_fallback_on_placeholder: false,
        });
        list.push(ActionCatalogEntry {
            action_id: variant.kaeshi_action_id(),
            fallback_icon_id: kaeshi_icon,
            fallback_name_cn: variant.kaeshi_name_cn(),
            fallback_category_cn: "战技",
            cast_secs: 0.0,
            recast_secs: 2.5,
            cost_text: "燕回返预备",
            prefer_fallback_on_placeholder: true,
        });
    }

    // Dynamic morphed / upgraded W07b action IDs (all verified in local CN EXD)
    let extra_morphs: &[(u32, u32, &str, &str, f32, f32, &str)] = &[
        (36963, 3191, "晓风", "战技", 0.0, 2.5, ""),
        (25780, 3186, "风光", "战技", 0.0, 2.5, ""),
        (36962, 3190, "天眼通", "能力", 0.0, 15.0, ""),
        (25782, 3188, "回返斩浪", "战技", 0.0, 2.5, "回返斩浪预备"),
        (36965, 3193, "天道五剑", "战技", 1.3, 2.5, "2 闪 + 天道"),
        (36967, 3195, "天道回返五剑", "战技", 0.0, 2.5, "燕回返预备"),
        (36966, 3194, "天道雪月花", "战技", 1.3, 2.5, "3 闪 + 天道"),
        (36968, 3196, "天道回返雪月花", "战技", 0.0, 2.5, "燕回返预备"),
        (201, 103, "刀光剑舞", "极限技", 3.0, 0.0, "极限槽 2 段"),
        (7861, 103, "生者必灭", "极限技", 4.0, 0.0, "极限槽 3 段"),
    ];
    for &(aid, icon, name, cat, cast_s, rec_s, cost) in extra_morphs {
        list.push(ActionCatalogEntry {
            action_id: aid,
            fallback_icon_id: icon,
            fallback_name_cn: name,
            fallback_category_cn: cat,
            cast_secs: cast_s,
            recast_secs: rec_s,
            cost_text: cost,
            prefer_fallback_on_placeholder: false,
        });
    }

    list
}

/// Complete Samurai HUD atlas manifest consumed by `er_ffxiv_core::ffxiv_assets::load_hud_atlas`.
pub fn samurai_hud_manifest() -> HudAtlasManifest {
    HudAtlasManifest {
        actions: all_sam_action_catalog(),
        status_icons: vec![
            (sprites::STATUS_FUGETSU, 213311),
            (sprites::STATUS_FUKA, 213312),
            (sprites::STATUS_MEIKYO, 219641),
            (sprites::STATUS_THIRD_EYE, 213307),
            (sprites::STATUS_HIGANBANA, 213304),
            (sprites::STATUS_ENHANCED_ENPI, 213310),
            (sprites::STATUS_KAITEN, 213305),
            (sprites::STATUS_OGI_READY, 213313),
            (sprites::STATUS_ZANSHIN_READY, 213318),
            (sprites::STATUS_TENDO, 213319),
            (sprites::STATUS_TENGENTSU, 213316),
            (sprites::STATUS_TENGENTSU_HOT, 213317),
            (sprites::STATUS_TRUE_NORTH, 213903),
            (sprites::STATUS_BLOODBATH, 213913),
            (sprites::STATUS_ARMS_LENGTH, 213915),
            (sprites::STATUS_FEINT, 213904),
            (sprites::STATUS_TSUBAME_READY, 213315),
        ],
        job_sheets: vec![
            HudSheetCrops {
                tex_path: "ui/uld/jobhudsam1_hr1.tex",
                crops: &SAM_SEN_SHEET_CROPS,
                rgb_offsets: &[],
            },
            HudSheetCrops {
                tex_path: "ui/uld/jobhudsam0_hr1.tex",
                crops: &SAM_KENKI_SHEET_CROPS,
                rgb_offsets: &[],
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use er_ffxiv_core::ffxiv_assets::{
        load_hud_atlas, HudSprite, PackedHudAtlas, SpriteUv, DEFAULT_FFXIV_ROOT,
    };

    use super::*;

    fn assert_valid_uv(uv: SpriteUv, label: &str) {
        assert!(
            uv.uv0[0] >= 0.0 && uv.uv0[1] >= 0.0 && uv.uv1[0] <= 1.0 && uv.uv1[1] <= 1.0,
            "UV out of [0,1] for {label}: {uv:?}"
        );
        assert!(
            uv.uv0[0] < uv.uv1[0] && uv.uv0[1] < uv.uv1[1],
            "degenerate UV for {label}: {uv:?}"
        );
        assert!(uv.width > 0 && uv.height > 0, "zero dims for {label}");
    }

    #[test]
    fn synthetic_samurai_hud_atlas_covers_all_48_actions_and_sprites() {
        let manifest = samurai_hud_manifest();
        assert_eq!(manifest.actions.len(), 48);
        let atlas = PackedHudAtlas::synthetic_fallback(&manifest);
        assert_eq!(atlas.rgba.len(), (atlas.width * atlas.height * 4) as usize);
        for skill in SamSkill::ALL {
            let aid = skill.meta().action_id;
            assert!(atlas.action_uvs.contains_key(&aid));
            assert_valid_uv(atlas.action_uv(aid), skill.meta().name_cn);
        }
        for &sp in HudSprite::ALL_SHARED_UI
            .iter()
            .chain(sprites::ALL_SAM_CUSTOM.iter())
        {
            assert!(atlas.sprite_uv(sp).is_some(), "missing sprite {sp:?}");
        }
    }

    #[test]
    fn load_full_authentic_cn_samurai_hud_atlas_if_present() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let manifest = samurai_hud_manifest();
        let atlas =
            load_hud_atlas(root, &manifest).expect("build full authentic CN SAM HUD static atlas");
        assert_eq!(atlas.width, 2048);
        assert!(
            atlas.height >= 256 && atlas.height <= 4096,
            "unexpected atlas height {}",
            atlas.height
        );
        assert_eq!(atlas.action_uvs.len(), 48);
        assert_eq!(atlas.action_meta.len(), 48);
        assert!(
            atlas.exd_hits >= 47,
            "at least 47/48 SAM actions should resolve CN EXD descriptions (got {})",
            atlas.exd_hits
        );
        // Verify Kaiten (7494) resolves clean golden aura HD icon 3176 instead of placeholder 786 or red-slashed 3171.
        assert_eq!(atlas.action_meta.get(&7494).unwrap().icon_id, 3176);

        for &sp in HudSprite::ALL_SHARED_UI
            .iter()
            .chain(sprites::ALL_SAM_CUSTOM.iter())
        {
            let uv = atlas
                .sprite_uv(sp)
                .unwrap_or_else(|| panic!("missing sprite {sp:?}"));
            assert_valid_uv(uv, &format!("{sp:?}"));
        }

        // Verify zero UV overlap across all packed action icons & UI sprites.
        let all_uvs: Vec<SpriteUv> = atlas
            .action_uvs
            .values()
            .chain(atlas.sprites.values())
            .copied()
            .collect();
        for i in 0..all_uvs.len() {
            for j in (i + 1)..all_uvs.len() {
                let a = all_uvs[i];
                let b = all_uvs[j];
                let overlaps = a.uv0[0] < b.uv1[0]
                    && a.uv1[0] > b.uv0[0]
                    && a.uv0[1] < b.uv1[1]
                    && a.uv1[1] > b.uv0[1];
                assert!(!overlaps, "atlas UV overlap between {a:?} and {b:?}");
            }
        }
    }
}
