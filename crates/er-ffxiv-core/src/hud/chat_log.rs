//! Authentic 1:1 `.uld` bottom-left CN FFXIV Combat ChatLog (`ChatLog.uld` + `ChatLogPanel.uld` +
//! `LogMessage.exd` + `UIColor.exd`, `W06c`).
//!
//! 100% reverse-engineered from local CN FFXIV SqPack (`chatlog_hr1.tex`, `scrollbarb_hr1.tex`,
//! `fonticon_xinput.tex`, `LogMessage.exd`, `UIColor.exd`), packed into the SINGLE static
//! `PackedHudAtlas` (`hud_uploads == 1`):
//! - **Main Panel (`ChatLogPanel.uld` Comp 1005)**:
//!   - `N[5]` Background: **ONLY `part[12]`** (`ChatLogBg`, pure feathered black, zero bright rim,
//!     `9GRID tblr=(20,20,20,20)` SD, default `alpha = 127/255 ~= 0.50`).
//!   - `N[4]` Scrollbar: **LEFT EDGE** (`ScrollBarB_hr1.tex` `part[1]` slim track + `part[0]` pure
//!     white golden-glow thumb, `9GRID tblr=(5,5,6,5)` SD).
//!   - `N[2]` Top-right diagonal resize handle (`Comp 1004`: `part[4]` grey idle / `part[3]` gold hover).
//!   - `N[3]` Compact `14pt` combat log text viewport (~14 crisp lines per screen).
//! - **Bottom Tab Bar (`ChatLog.uld` `wdhd` + `Comp 1011`)**:
//!   - `N[6]` Rounded glossy dark left cap (`part[6]` `ChatLogTabCapLeft`).
//!   - `N[7]` Glossy dark tab strip with vertical dividers (`part[7]` `ChatLogTabBg`, `9GRID tblr=(0,8,8,0)`).
//!   - `Comp 1011 N[2]` Tiny golden glowing dot (`part[9]` `ChatLogTabActiveGlow`, `20x20` icon!)
//!     placed to the LEFT of the active tab label (`• 战斗`).
//! - **Real CN `LogMessage.exd` Battle Format (`LM[533]`/`[510]`/`[448]`/`[511]`/`[451]`/`[504]`/`[601]`/`[557]`)**:
//!   - Action cast line (`UIColor[2]` `#CCCCCC`): `[HH:MM] 褪色者发动了“月光”。`
//!   - Damage hit line (`UIColor[15]` `#E9624C`) with crisp `▶` (`U+E06F`) arrow & inline blue
//!     Physical Sword icon (`fonticon_xinput.tex`): `[HH:MM]   ▶ 直击！训练木桩受到了 [剑]79点伤害。`

use std::collections::VecDeque;

use imgui::{Condition, DrawListMut, FontId, TextureId, Ui, WindowFlags};

use crate::combat::events::{
    CombatEvent, CombatEventFeed, CombatEventKind, DamageTakenKind, HitEmphasis,
};
use crate::ffxiv_assets::{CombatUiColors, DamageType, HudSprite, PackedHudAtlas};
use crate::hud::layout::HudLayout;
use crate::hud::{draw_nine_slice, draw_shadowed_text};
use crate::input_mode::ControlMode;

/// Hard upper bound on retained bottom-left chat log lines (zero unbounded memory growth).
pub const MAX_CHAT_LOG_ENTRIES: usize = 200;
/// Configurable background opacity range (`er_ffxiv_combat.toml`).
pub const CHAT_LOG_BG_ALPHA_MIN: f32 = 0.15;
pub const CHAT_LOG_BG_ALPHA_MAX: f32 = 0.92;
/// Native `ChatLogPanel.uld` Comp 1005 `N[5]` alpha (`127 / 255 = 0.498`, clean translucent black).
pub const CHAT_LOG_BG_ALPHA_DEFAULT: f32 = 0.52;
/// Configurable panel height scale range (`er_ffxiv_combat.toml`).
pub const CHAT_LOG_HEIGHT_SCALE_MIN: f32 = 0.70;
pub const CHAT_LOG_HEIGHT_SCALE_MAX: f32 = 1.50;
pub const CHAT_LOG_HEIGHT_SCALE_DEFAULT: f32 = 1.00;

/// User-facing display preferences for the bottom-left FFXIV combat chat log.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChatLogConfig {
    pub enabled: bool,
    pub bg_alpha: f32,
    pub height_scale: f32,
}

impl Default for ChatLogConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bg_alpha: CHAT_LOG_BG_ALPHA_DEFAULT,
            height_scale: CHAT_LOG_HEIGHT_SCALE_DEFAULT,
        }
    }
}

/// Active channel tab on the bottom-left FFXIV ChatLog (`综合` / `战斗` / `系统`, `W08a` Gate c).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatLogTab {
    /// General channel: all combat + system/party notices.
    General,
    /// Combat channel: damage dealt, DoT, kills, damage taken, healing & mitigation (default).
    #[default]
    Combat,
    /// System channel: weapon/job hot-switch, RL changes, party ally join/defeat, read-only guards.
    System,
}

impl ChatLogTab {
    pub const fn label_cn(self) -> &'static str {
        match self {
            Self::General => "综合",
            Self::Combat => "战斗",
            Self::System => "系统",
        }
    }

    pub const ALL: [Self; 3] = [Self::General, Self::Combat, Self::System];
}

/// Logical channel of a `ChatLogEntry` for tab filtering (`综合` shows all).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatLogChannel {
    Combat,
    System,
}

impl ChatLogTab {
    #[inline]
    pub const fn accepts(self, channel: ChatLogChannel) -> bool {
        match self {
            Self::General => true,
            Self::Combat => matches!(channel, ChatLogChannel::Combat),
            Self::System => matches!(channel, ChatLogChannel::System),
        }
    }
}

/// Color/semantic category of a single pre-formatted chat log entry (mapped live from `UIColor.exd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatLineCategory {
    /// `LM[533]` Skill cast line (`UIColor[2]` `#CCCCCC` soft warm silver-white).
    ActionCast,
    /// `LM[510]/[448]/[511]/[451]` Outgoing battle damage (`UIColor[15]` `#E9624C` warm brick-coral).
    DamageDealt,
    /// Outgoing Crit / Direct-Crit battle damage (bright warm coral-orange).
    DamageDealtCrit,
    /// Outgoing DoT tick damage (`UIColor[563]` `#E9C29C` soft sand-amber).
    DamageDealtDot,
    /// `LM[557]` Enemy defeated (`UIColor[8]`/`31` warm ivory-gold).
    EnemyDefeated,
    /// `LM[504]` Incoming hostile damage taken (`UIColor[508]` `#FF8080` pink-red).
    DamageTaken,
    /// Environmental damage (`UIColor[531]` `#FF8261`).
    DamageTakenEnv,
    /// `LM[601]` Healing recovery (`UIColor[42]` `#97DC60` crisp FFXIV battle green).
    Healing,
    /// `LM[526]` Mitigation / buff status (`UIColor[40]` `#88DCAE` soft teal-green).
    StatusEffect,
    /// System notification (`UIColor[22]` warm ivory-gold: job switch, RL change, read-only guard).
    SystemNotice,
    /// Party / Spirit Ash ally notice (`UIColor[35]` authentic FFXIV party sky-blue).
    PartyNotice,
}

impl ChatLineCategory {
    #[inline]
    pub fn text_color(self, pal: &CombatUiColors) -> [f32; 4] {
        match self {
            Self::ActionCast => pal.chat_action_fg,
            Self::DamageDealt => pal.chat_dealt_fg,
            Self::DamageDealtCrit => [
                (pal.chat_dealt_fg[0] * 0.72 + 1.0 * 0.28).clamp(0.0, 1.0),
                (pal.chat_dealt_fg[1] * 0.72 + 0.56 * 0.28).clamp(0.0, 1.0),
                (pal.chat_dealt_fg[2] * 0.72 + 0.36 * 0.28).clamp(0.0, 1.0),
                1.0,
            ],
            Self::DamageDealtDot => pal.dealt_dot_fg,
            Self::EnemyDefeated => pal.kill_gold_fg,
            Self::DamageTaken => pal.taken_chat_fg,
            Self::DamageTakenEnv => pal.taken_env_fg,
            Self::Healing => pal.chat_heal_fg,
            Self::StatusEffect => pal.chat_status_fg,
            Self::SystemNotice => pal.chat_system_fg,
            Self::PartyNotice => pal.party_ally_fg,
        }
    }

    #[inline]
    pub const fn channel(self) -> ChatLogChannel {
        match self {
            Self::SystemNotice | Self::PartyNotice => ChatLogChannel::System,
            _ => ChatLogChannel::Combat,
        }
    }
}

/// Optional inline damage-type icon placed directly before the damage number
/// (`LM[510]` `SeString Icon 0x76/0x77/0x78`: Physical / Magic / Unique).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatInlineIcon {
    None,
    Physical,
    Magic,
    Unique,
}

impl ChatInlineIcon {
    #[inline]
    pub const fn from_damage_type(dt: DamageType) -> Self {
        match dt {
            DamageType::None => Self::None,
            DamageType::Physical => Self::Physical,
            DamageType::Magic => Self::Magic,
            DamageType::Unique => Self::Unique,
        }
    }

    #[inline]
    pub const fn hud_sprite(self) -> Option<HudSprite> {
        match self {
            Self::None => None,
            Self::Physical => Some(HudSprite::DamageTypePhysical),
            Self::Magic => Some(HudSprite::DamageTypeMagic),
            Self::Unique => Some(HudSprite::DamageTypeUnique),
        }
    }
}

/// Single pre-formatted, read-only combat chat log entry (zero per-frame string allocation).
///
/// Supports optional leading FFXIV `▶` (`U+E06F`) arrow & inline physical sword icon between
/// `prefix` and `suffix` for 1:1 CN `LogMessage.exd` fidelity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLogEntry {
    pub seq: u64,
    pub channel: ChatLogChannel,
    pub timestamp: String,
    /// When `true`, renders the indented FFXIV `▶` (`U+E06F`) directional arrow before `message`.
    pub has_arrow: bool,
    /// Text before any inline icon (or full line text when `inline_icon == None`).
    pub message: String,
    /// Optional inline damage-type icon (rendered right between `message` and `tail`).
    pub inline_icon: ChatInlineIcon,
    /// Text after `inline_icon` (e.g. `"49513点伤害。"`).
    pub tail: String,
    pub category: ChatLineCategory,
}

/// Format a `CombatEvent` into 1..=3 authentic CN FFXIV `LogMessage.exd` combat log entries
/// (pure function, 100% unit-testable offline).
pub fn format_combat_event_lines(ev: &CombatEvent) -> Vec<ChatLogEntry> {
    let ts = format!("[{:02}:{:02}]", ev.wall_hour % 24, ev.wall_min % 60);
    let mut out = Vec::with_capacity(3);

    match &ev.kind {
        CombatEventKind::DamageDealt {
            target_name,
            action_name,
            amount,
            is_dot,
            damage_type,
            emphasis,
            killed,
            ..
        } => {
            if *is_dot {
                let clean = action_name.trim_end_matches("DoT");
                out.push(ChatLogEntry {
                    seq: ev.seq,
                    channel: ChatLogChannel::Combat,
                    timestamp: ts.clone(),
                    has_arrow: true,
                    message: format!("{target_name}受到了"),
                    inline_icon: ChatInlineIcon::None,
                    tail: format!("{amount}点伤害。（{clean}）"),
                    category: ChatLineCategory::DamageDealtDot,
                });
            } else {
                // `LM[533]` Action cast line: `褪色者发动了“月光”。`
                if !action_name.is_empty() {
                    out.push(ChatLogEntry {
                        seq: ev.seq,
                        channel: ChatLogChannel::Combat,
                        timestamp: ts.clone(),
                        has_arrow: false,
                        message: format!("褪色者发动了“{action_name}”。"),
                        inline_icon: ChatInlineIcon::None,
                        tail: String::new(),
                        category: ChatLineCategory::ActionCast,
                    });
                }
                // `LM[510]/[448]/[511]/[451]` Damage hit line with `▶` + inline blue sword icon!
                let (qual, cat) = match emphasis {
                    HitEmphasis::Normal => ("", ChatLineCategory::DamageDealt),
                    HitEmphasis::DirectHit => ("直击！ ", ChatLineCategory::DamageDealtCrit),
                    HitEmphasis::Critical => ("暴击！ ", ChatLineCategory::DamageDealtCrit),
                    HitEmphasis::CriticalDirectHit => {
                        ("直击加暴击！ ", ChatLineCategory::DamageDealtCrit)
                    }
                };
                out.push(ChatLogEntry {
                    seq: ev.seq,
                    channel: ChatLogChannel::Combat,
                    timestamp: ts.clone(),
                    has_arrow: true,
                    message: format!("{qual}{target_name}受到了"),
                    inline_icon: ChatInlineIcon::from_damage_type(*damage_type),
                    tail: format!("{amount}点伤害。"),
                    category: cat,
                });
            }

            if *killed {
                // `LM[557]` Kill line: `褪色者将<目标>打倒了。`
                out.push(ChatLogEntry {
                    seq: ev.seq,
                    channel: ChatLogChannel::Combat,
                    timestamp: ts,
                    has_arrow: false,
                    message: format!("褪色者将{target_name}打倒了。"),
                    inline_icon: ChatInlineIcon::None,
                    tail: String::new(),
                    category: ChatLineCategory::EnemyDefeated,
                });
            }
        }
        CombatEventKind::DamageTaken {
            attacker_name,
            action_name,
            amount,
            kind,
            mitigated_label,
            mitigated_hp,
            pacing_note,
            ..
        } => {
            let cat = match kind {
                DamageTakenKind::HostileAttack => ChatLineCategory::DamageTaken,
                DamageTakenKind::Environmental => ChatLineCategory::DamageTakenEnv,
            };
            let mut mit_suffix = String::new();
            if let Some(note) = pacing_note.as_deref().filter(|s| !s.is_empty()) {
                mit_suffix.push_str(&format!("（{note}）"));
            }
            if let Some(lbl) = mitigated_label {
                if *mitigated_hp > 0 {
                    mit_suffix.push_str(&format!("（{lbl}减免{mitigated_hp}）"));
                }
            }
            if let Some(act) = action_name.as_deref().filter(|s| !s.is_empty()) {
                out.push(ChatLogEntry {
                    seq: ev.seq,
                    channel: ChatLogChannel::Combat,
                    timestamp: ts.clone(),
                    has_arrow: false,
                    message: format!("{attacker_name}发动了“{act}”。"),
                    inline_icon: ChatInlineIcon::None,
                    tail: String::new(),
                    category: ChatLineCategory::ActionCast,
                });
                out.push(ChatLogEntry {
                    seq: ev.seq,
                    channel: ChatLogChannel::Combat,
                    timestamp: ts,
                    has_arrow: true,
                    message: "褪色者受到了".to_string(),
                    inline_icon: ChatInlineIcon::Physical,
                    tail: format!("{amount}点伤害。{mit_suffix}"),
                    category: cat,
                });
            } else {
                // `LM[504]` Auto-attack / ambient hit line
                let prefix = match kind {
                    DamageTakenKind::HostileAttack => format!("{attacker_name}发动攻击 "),
                    DamageTakenKind::Environmental => format!("{attacker_name} "),
                };
                out.push(ChatLogEntry {
                    seq: ev.seq,
                    channel: ChatLogChannel::Combat,
                    timestamp: ts,
                    has_arrow: true,
                    message: format!("{prefix}褪色者受到了"),
                    inline_icon: if *kind == DamageTakenKind::HostileAttack {
                        ChatInlineIcon::Physical
                    } else {
                        ChatInlineIcon::None
                    },
                    tail: format!("{amount}点伤害。{mit_suffix}"),
                    category: cat,
                });
            }
        }
        CombatEventKind::Healing {
            party_ally,
            source_name,
            amount,
            ..
        } => {
            // `LM[601]` / `LF[55]` Healing line
            let recipient = if party_ally.is_some() { "小队成员" } else { "褪色者" };
            let msg = if source_name.is_empty() {
                format!("{recipient}恢复了{amount}点体力。")
            } else {
                format!("“{source_name}”恢复了{recipient}{amount}点体力。")
            };
            out.push(ChatLogEntry {
                seq: ev.seq,
                channel: ChatLogChannel::Combat,
                timestamp: ts,
                has_arrow: true,
                message: msg,
                inline_icon: ChatInlineIcon::None,
                tail: String::new(),
                category: ChatLineCategory::Healing,
            });
        }
        CombatEventKind::Mitigation { source_name, amount, .. } => {
            out.push(ChatLogEntry {
                seq: ev.seq,
                channel: ChatLogChannel::Combat,
                timestamp: ts,
                has_arrow: true,
                message: format!("“{source_name}”抵消了{amount}点伤害。"),
                inline_icon: ChatInlineIcon::None,
                tail: String::new(),
                category: ChatLineCategory::Healing,
            });
        }
    }

    out
}

/// Stateful bottom-left FFXIV combat chat log buffer & scroll controller owned by `HostOverlay`.
#[derive(Debug)]
pub struct ChatLogState {
    entries: VecDeque<ChatLogEntry>,
    active_tab: ChatLogTab,
    last_seen_seq: u64,
    /// Lines scrolled upward from the bottom (`0` = auto-stick to latest message).
    scroll_offset_lines: usize,
    /// Number of unread lines arrived while scrolled up away from bottom.
    unread_while_scrolled: usize,
}

impl Default for ChatLogState {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatLogState {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(MAX_CHAT_LOG_ENTRIES),
            active_tab: ChatLogTab::Combat,
            last_seen_seq: 0,
            scroll_offset_lines: 0,
            unread_while_scrolled: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn active_tab(&self) -> ChatLogTab {
        self.active_tab
    }

    pub fn set_active_tab(&mut self, tab: ChatLogTab) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.scroll_to_bottom();
        }
    }

    pub fn scroll_offset_lines(&self) -> usize {
        self.scroll_offset_lines
    }

    pub fn unread_while_scrolled(&self) -> usize {
        self.unread_while_scrolled
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset_lines = 0;
        self.unread_while_scrolled = 0;
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.scroll_offset_lines = 0;
        self.unread_while_scrolled = 0;
    }

    /// Count entries currently matching `self.active_tab` (`综合` = all, `战斗` = combat, `系统` = system).
    pub fn visible_entry_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| self.active_tab.accepts(e.channel))
            .count()
    }

    /// Push a structured System or Party notice into the bounded ring buffer (`W08a` Gate c).
    pub fn push_system_message(
        &mut self,
        wall_hhmm: (u8, u8),
        category: ChatLineCategory,
        message: impl Into<String>,
    ) {
        let msg = message.into();
        if msg.trim().is_empty() {
            return;
        }
        let ts = format!("[{:02}:{:02}]", wall_hhmm.0 % 24, wall_hhmm.1 % 60);
        let entry = ChatLogEntry {
            seq: 0,
            channel: ChatLogChannel::System,
            timestamp: ts,
            has_arrow: false,
            message: msg,
            inline_icon: ChatInlineIcon::None,
            tail: String::new(),
            category,
        };
        if self.entries.len() >= MAX_CHAT_LOG_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
        if self.scroll_offset_lines > 0 && self.active_tab.accepts(ChatLogChannel::System) {
            let vis = self.visible_entry_count();
            self.scroll_offset_lines = (self.scroll_offset_lines + 1).min(vis.saturating_sub(1));
            self.unread_while_scrolled = self.unread_while_scrolled.saturating_add(1);
        }
    }

    /// Apply mouse wheel delta (`wheel > 0` scrolls up into history; `wheel < 0` scrolls down toward latest).
    pub fn apply_wheel_delta(&mut self, wheel_y: f32, visible_lines: usize) {
        if !wheel_y.is_finite() || wheel_y.abs() < 1e-3 {
            return;
        }
        let total = self.visible_entry_count();
        let max_scroll = total.saturating_sub(visible_lines.max(1));
        if max_scroll == 0 {
            self.scroll_to_bottom();
            return;
        }
        let step = (wheel_y.abs().ceil() as usize).clamp(1, 5) * 2;
        if wheel_y > 0.0 {
            self.scroll_offset_lines = (self.scroll_offset_lines + step).min(max_scroll);
        } else {
            self.scroll_offset_lines = self.scroll_offset_lines.saturating_sub(step);
            if self.scroll_offset_lines == 0 {
                self.unread_while_scrolled = 0;
            }
        }
    }

    /// Consume any new events from `CombatEventFeed` into the bounded 200-entry ring buffer.
    pub fn update(&mut self, feed: &CombatEventFeed) {
        let new_events: Vec<&CombatEvent> = feed.drain_for_consumer(&mut self.last_seen_seq).collect();
        for ev in new_events {
            for line in format_combat_event_lines(ev) {
                let ch = line.channel;
                if self.entries.len() >= MAX_CHAT_LOG_ENTRIES {
                    self.entries.pop_front();
                }
                self.entries.push_back(line);
                if self.scroll_offset_lines > 0 && self.active_tab.accepts(ch) {
                    let vis = self.visible_entry_count();
                    self.scroll_offset_lines =
                        (self.scroll_offset_lines + 1).min(vis.saturating_sub(1));
                    self.unread_while_scrolled = self.unread_while_scrolled.saturating_add(1);
                }
            }
        }
    }
}

fn chat_window_flags(interactive: bool) -> WindowFlags {
    let base = WindowFlags::NO_TITLE_BAR
        | WindowFlags::NO_RESIZE
        | WindowFlags::NO_MOVE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_BACKGROUND
        | WindowFlags::NO_SAVED_SETTINGS
        | WindowFlags::NO_FOCUS_ON_APPEARING
        | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS;
    if interactive {
        base
    } else {
        base | WindowFlags::NO_INPUTS
    }
}

#[inline]
fn draw_sprite_if(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    sprite: HudSprite,
    p_min: [f32; 2],
    p_max: [f32; 2],
    tint: [f32; 4],
) {
    if let Some(uv) = atlas.sprite_uv(sprite) {
        dl.add_image(tex_id, p_min, p_max)
            .uv_min(uv.uv0)
            .uv_max(uv.uv1)
            .col(tint)
            .build();
    }
}

/// Crisp vector rendering of FFXIV's `` (`U+E06F`) directional combat arrow (`▶`) so it never
/// falls back to a missing-glyph box in Windows CJK fonts.
fn draw_ffxiv_log_arrow(dl: &DrawListMut<'_>, x: f32, y_center: f32, size: f32, col: [f32; 4]) {
    let h = size * 0.44;
    let w = size * 0.62;
    let sh = [0.0, 0.0, 0.0, col[3] * 0.72];
    dl.add_triangle(
        [x + 1.0, y_center - h + 1.0],
        [x + w + 1.0, y_center + 1.0],
        [x + 1.0, y_center + h + 1.0],
        sh,
    )
    .filled(true)
    .build();
    dl.add_triangle(
        [x, y_center - h],
        [x + w, y_center],
        [x, y_center + h],
        col,
    )
    .filled(true)
    .build();
}

/// Render the authentic 1:1 `.uld` bottom-left CN FFXIV Combat ChatLog.
/// Returns `true` when the mouse hovers the panel in MMO mode (caller blocks attacks/world pick).
#[allow(clippy::too_many_arguments)]
pub fn render_chat_log(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_hd_font: Option<FontId>,
    state: &mut ChatLogState,
    layout: &HudLayout,
    mode: ControlMode,
    cfg: &ChatLogConfig,
) -> bool {
    if !cfg.enabled {
        return false;
    }

    let r = layout.chat_log_rect;
    let s = layout.scale;
    let interactive = mode == ControlMode::Mmo;
    let bg_alpha = if cfg.bg_alpha.is_finite() {
        cfg.bg_alpha.clamp(CHAT_LOG_BG_ALPHA_MIN, CHAT_LOG_BG_ALPHA_MAX)
    } else {
        CHAT_LOG_BG_ALPHA_DEFAULT
    };
    let pal = &atlas.combat_colors;
    let mut hovered = false;

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_combat_chat_log")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(chat_window_flags(interactive))
        .build(|| {
            let _hd_font = cjk_hd_font.map(|f| ui.push_font(f));
            if interactive && ui.is_window_hovered() {
                hovered = true;
            }
            let dl = ui.get_window_draw_list();

            // `ChatLog.uld` `wdhd`: glossy bottom tab bar scaled cleanly for 1440p readability (~34px @1440p)
            let tab_bar_h = (34.0 * s).round().clamp(26.0, 38.0);
            let panel_p0 = [r.x, r.y];
            let panel_p1 = [r.right(), r.bottom() - tab_bar_h + 2.0];
            let bg_scale = (0.52 * s).clamp(0.34, 0.74);

            // 1. `ChatLogPanel.uld` Comp 1005 N[5]: ONLY `part[12]` (`ChatLogBg`, pure feathered black,
            //    `9GRID tblr=(20,20,20,20)` SD = 40px HD; ZERO `part[13]` grey popup border!)
            if let Some(bg_uv) = atlas.sprite_uv(HudSprite::ChatLogBg) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    bg_uv,
                    panel_p0,
                    panel_p1,
                    40.0,
                    40.0,
                    40.0,
                    40.0,
                    bg_scale,
                    [1.0, 1.0, 1.0, bg_alpha],
                );
            } else {
                dl.add_rect(panel_p0, panel_p1, [0.02, 0.02, 0.03, bg_alpha])
                    .filled(true)
                    .rounding(6.0)
                    .build();
            }

            // 2. `ChatLogPanel.uld` Comp 1005 N[4]: Authentic LEFT-EDGE `ScrollBarB_hr1.tex` (`pos=(12,12) w=12`)
            let scroll_w = (13.0 * s).round().clamp(10.0, 15.0);
            let track_x0 = panel_p0[0] + (9.0 * s).round().max(5.0);
            let track_x1 = track_x0 + scroll_w;
            let pad_y = (11.0 * s).round().max(7.0);
            let track_y0 = panel_p0[1] + pad_y;
            let track_y1 = (panel_p1[1] - pad_y).max(track_y0 + 24.0);
            let track_h = (track_y1 - track_y0).max(20.0);

            // 3. `ChatLogPanel.uld` Comp 1005 N[3]: Crisp CN 1440p log text (~20.5px HD font, ~22.5px line pitch)
            let text_x0 = track_x1 + (7.0 * s).round().max(5.0);
            let text_x1 = (panel_p1[0] - (10.0 * s).round().max(6.0)).max(text_x0 + 80.0);
            let text_y0 = track_y0;
            let text_y1 = track_y1;

            // Matches real CN 1440p ChatLog proportion (~20.5px text / ~22.5px line pitch -> ~13-14 lines)
            let font_scale = if cjk_hd_font.is_some() {
                (0.74 * s).clamp(0.56, 1.00)
            } else {
                (1.22 * s).clamp(0.92, 1.55)
            };
            ui.set_window_font_scale(font_scale);
            let text_h = ui.text_line_height();
            let line_h = (text_h + 2.0 * s).max(16.0);
            let visible_lines = (((text_y1 - text_y0) / line_h).floor() as usize).max(1);

            if interactive && hovered {
                let wheel = ui.io().mouse_wheel;
                if wheel.abs() > 1e-4 {
                    state.apply_wheel_delta(wheel, visible_lines);
                }
            }

            let filtered_indices: Vec<usize> = state
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| state.active_tab.accepts(e.channel).then_some(i))
                .collect();
            let total = filtered_indices.len();
            let max_scroll = total.saturating_sub(visible_lines);
            if state.scroll_offset_lines > max_scroll {
                state.scroll_offset_lines = max_scroll;
            }
            let end_idx = total.saturating_sub(state.scroll_offset_lines);
            let start_idx = end_idx.saturating_sub(visible_lines);

            let icon_sz = (text_h * 0.92).round().clamp(14.0, 22.0);

            dl.with_clip_rect([text_x0 - 2.0, text_y0 - 2.0], [text_x1 + 2.0, text_y1 + 2.0], || {
                if total == 0 {
                    let hint = match state.active_tab {
                        ChatLogTab::Combat => "战斗记录就绪（命中敌人、受到伤害或治疗时实时播报）",
                        ChatLogTab::General => "综合频道就绪（战斗、小队与系统事件均同步记录于此）",
                        ChatLogTab::System => "系统频道就绪（武器切职业、友灵入队与只读提示将在此显示）",
                    };
                    draw_shadowed_text(
                        &dl,
                        [text_x0, text_y1 - line_h],
                        [
                            pal.chat_timestamp_fg[0],
                            pal.chat_timestamp_fg[1],
                            pal.chat_timestamp_fg[2],
                            0.82,
                        ],
                        hint,
                    );
                } else {
                    let shown_count = end_idx.saturating_sub(start_idx);
                    let mut y = text_y1 - (shown_count as f32) * line_h;
                    if y < text_y0 {
                        y = text_y0;
                    }
                    for &entry_idx in &filtered_indices[start_idx..end_idx] {
                        let entry = &state.entries[entry_idx];
                        let msg_col = entry.category.text_color(pal);
                        let mut x = text_x0;

                        // `[HH:MM]` timestamp in subtle grey (`UIColor[3]`)
                        let [ts_w, _] = ui.calc_text_size(&entry.timestamp);
                        draw_shadowed_text(&dl, [x, y], pal.chat_timestamp_fg, &entry.timestamp);
                        x += ts_w + (4.0 * s).round();

                        // Authentic FFXIV `▶` (`U+E06F`) directional arrow
                        if entry.has_arrow {
                            let arrow_sz = (text_h * 0.52).clamp(8.0, 13.0);
                            x += (4.0 * s).round();
                            draw_ffxiv_log_arrow(&dl, x, y + text_h * 0.52, arrow_sz, msg_col);
                            x += arrow_sz + (4.0 * s).round();
                        }

                        // Main text segment
                        if !entry.message.is_empty() {
                            draw_shadowed_text(&dl, [x, y], msg_col, &entry.message);
                            let [mw, _] = ui.calc_text_size(&entry.message);
                            x += mw;
                        }

                        // Inline Patch 6.3+ Damage Type icon before damage number (`LM[510]` 0x76/0x77/0x78)
                        if let Some(sprite) = entry.inline_icon.hud_sprite() {
                            if let Some(uv) = atlas.sprite_uv(sprite) {
                                x += (2.0 * s).round();
                                let iy = (y + (text_h - icon_sz) * 0.5).round();
                                dl.add_image(tex_id, [x, iy], [x + icon_sz, iy + icon_sz])
                                    .uv_min(uv.uv0)
                                    .uv_max(uv.uv1)
                                    .col([1.0, 1.0, 1.0, 0.98])
                                    .build();
                                x += icon_sz + (2.0 * s).round();
                            }
                        }

                        // Trailing damage number & suffix (`"49513点伤害。"`)
                        if !entry.tail.is_empty() {
                            draw_shadowed_text(&dl, [x, y], msg_col, &entry.tail);
                        }

                        y += line_h;
                    }
                }
            });

            // Render LEFT-EDGE `ScrollBarB_hr1.tex` track & golden thumb (`Comp 1001/1002`, `tblr=5/5/6/5` SD = 10/10/12/10 HD)
            let sb_scale = (0.50 * s).clamp(0.32, 0.70);
            if let Some(track_uv) = atlas.sprite_uv(HudSprite::ChatLogScrollTrack) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    track_uv,
                    [track_x0, track_y0],
                    [track_x1, track_y1],
                    10.0,
                    10.0,
                    12.0,
                    10.0,
                    sb_scale,
                    [1.0, 1.0, 1.0, if interactive { 0.88 } else { 0.58 }],
                );
            }
            if let Some(thumb_uv) = atlas.sprite_uv(HudSprite::ChatLogScrollThumb) {
                let ratio = if total <= visible_lines {
                    1.0
                } else {
                    (visible_lines as f32 / total as f32).clamp(0.14, 1.0)
                };
                let thumb_h = (track_h * ratio).clamp(20.0, track_h);
                let scroll_frac = if max_scroll == 0 {
                    1.0
                } else {
                    1.0 - (state.scroll_offset_lines as f32 / max_scroll as f32).clamp(0.0, 1.0)
                };
                let thumb_y0 = track_y0 + (track_h - thumb_h) * scroll_frac;
                draw_nine_slice(
                    &dl,
                    tex_id,
                    thumb_uv,
                    [track_x0, thumb_y0],
                    [track_x1, thumb_y0 + thumb_h],
                    10.0,
                    10.0,
                    12.0,
                    10.0,
                    sb_scale,
                    [1.0, 1.0, 1.0, if interactive { 0.96 } else { 0.72 }],
                );

                if interactive && ui.is_mouse_clicked(imgui::MouseButton::Left) {
                    let [mx, my] = ui.io().mouse_pos;
                    if mx >= track_x0 - 2.0
                        && mx <= track_x1 + 2.0
                        && my >= track_y0
                        && my <= track_y1
                        && max_scroll > 0
                    {
                        let click_frac = ((my - track_y0) / track_h).clamp(0.0, 1.0);
                        let new_off = ((1.0 - click_frac) * (max_scroll as f32)).round() as usize;
                        state.scroll_offset_lines = new_off.min(max_scroll);
                        if state.scroll_offset_lines == 0 {
                            state.unread_while_scrolled = 0;
                        }
                    }
                }
            }

            // 4. `ChatLogPanel.uld` Comp 1004 N[2]: TOP-RIGHT diagonal resize handle (`part[4]` idle, `part[3]` hover)
            let grip_sz = (24.0 * s).round().clamp(16.0, 28.0);
            let grip_p0 = [panel_p1[0] - grip_sz - (6.0 * s).round(), panel_p0[1] + (6.0 * s).round()];
            let grip_p1 = [grip_p0[0] + grip_sz, grip_p0[1] + grip_sz];
            let [mx, my] = ui.io().mouse_pos;
            let grip_hov = interactive
                && mx >= grip_p0[0]
                && mx <= grip_p1[0]
                && my >= grip_p0[1]
                && my <= grip_p1[1];
            draw_sprite_if(
                &dl,
                tex_id,
                atlas,
                if grip_hov {
                    HudSprite::ChatLogCornerGrip
                } else {
                    HudSprite::ChatLogResizeIdle
                },
                grip_p0,
                grip_p1,
                [1.0, 1.0, 1.0, if grip_hov { 0.92 } else { 0.55 }],
            );

            // 5. Jump-to-bottom pill when scrolled up into history
            if state.scroll_offset_lines > 0 {
                let pill_text = if state.unread_while_scrolled > 0 {
                    format!("↓ 新消息({}) 回到底部", state.unread_while_scrolled)
                } else {
                    "↓ 回到底部".to_string()
                };
                let [pw, ph] = ui.calc_text_size(&pill_text);
                let bx1 = text_x1 - 4.0;
                let bx0 = (bx1 - pw - 14.0).max(text_x0);
                let by1 = text_y1 - 2.0;
                let by0 = (by1 - ph - 6.0).max(text_y0);
                let pill_hov = interactive
                    && mx >= bx0
                    && mx <= bx1
                    && my >= by0
                    && my <= by1;
                dl.add_rect(
                    [bx0, by0],
                    [bx1, by1],
                    if pill_hov {
                        [0.24, 0.19, 0.08, 0.94]
                    } else {
                        [0.10, 0.09, 0.07, 0.88]
                    },
                )
                .filled(true)
                .rounding(4.0)
                .build();
                dl.add_rect([bx0, by0], [bx1, by1], [0.85, 0.70, 0.36, 0.85])
                    .rounding(4.0)
                    .build();
                draw_shadowed_text(&dl, [bx0 + 7.0, by0 + 3.0], pal.kill_gold_fg, &pill_text);
                if pill_hov && ui.is_mouse_clicked(imgui::MouseButton::Left) {
                    state.scroll_to_bottom();
                }
            }

            // 6. `ChatLog.uld` `wdhd` + `Comp 1011`: Authentic Glossy Dark Bottom Tab Bar!
            //    `N[6]` left rounded cap (`part[6]`) + `N[7]` continuous glossy tab strip (`part[7]`)
            //    with evenly proportioned tabs (`综合` | `战斗` | `系统` |) cleanly after the left cap!
            let tab_y0 = panel_p1[1] - 1.0;
            let tab_y1 = r.bottom();
            let cap_w = (tab_bar_h * 0.54).round().clamp(14.0, 22.0);
            let cap_x0 = r.x;

            // Continuous glossy tab strip spanning the full bottom width behind the tabs
            let strip_x0 = cap_x0 + cap_w - 2.0;
            let strip_x1 = r.right();
            if let Some(tab_bg_uv) = atlas.sprite_uv(HudSprite::ChatLogTabBg) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    tab_bg_uv,
                    [strip_x0, tab_y0],
                    [strip_x1, tab_y1],
                    4.0,
                    10.0,
                    0.0,
                    16.0,
                    (0.48 * s).clamp(0.32, 0.68),
                    [1.0, 1.0, 1.0, 0.90],
                );
            }

            // Left rounded glossy cap (`part[6]`, cleanly clipped to its left half so there's zero seam over Tab 0)
            if let Some(cap_uv) = atlas.sprite_uv(HudSprite::ChatLogTabCapLeft) {
                let half_u = cap_uv.uv0[0] + (cap_uv.uv1[0] - cap_uv.uv0[0]) * 0.54;
                dl.add_image(tex_id, [cap_x0, tab_y0], [cap_x0 + cap_w, tab_y1])
                    .uv_min(cap_uv.uv0)
                    .uv_max([half_u, cap_uv.uv1[1]])
                    .col([1.0, 1.0, 1.0, 0.92])
                    .build();
            }

            // Evenly proportioned tabs cleanly aligned after the left cap (`综合` | `战斗` | `系统` |)
            let tab_font_scale = if cjk_hd_font.is_some() {
                (0.66 * s).clamp(0.50, 0.88)
            } else {
                (1.08 * s).clamp(0.84, 1.38)
            };
            ui.set_window_font_scale(tab_font_scale);
            let avail_tabs_w = (strip_x1 - strip_x0 - (8.0 * s).round()).max(150.0);
            let tab_w = (96.0 * s)
                .round()
                .clamp(70.0, 114.0)
                .min((avail_tabs_w / (ChatLogTab::ALL.len() as f32)).floor());
            let mut tab_x = strip_x0 + (2.0 * s).round();

            for (ti, tab) in ChatLogTab::ALL.iter().copied().enumerate() {
                let is_active = state.active_tab == tab;
                let tp0 = [tab_x, tab_y0];
                let tp1 = [tab_x + tab_w, tab_y1];
                let tab_hov = interactive
                    && mx >= tp0[0]
                    && mx <= tp1[0]
                    && my >= tp0[1]
                    && my <= tp1[1];

                // Subtle active/hover glossy lift strictly inside this tab cell
                if is_active {
                    dl.add_rect(
                        [tp0[0] + 1.0, tab_y0 + 2.0],
                        [tp1[0] - 1.0, tab_y1 - 2.0],
                        [1.0, 0.96, 0.84, 0.08],
                    )
                    .filled(true)
                    .build();
                } else if tab_hov {
                    dl.add_rect(
                        [tp0[0] + 1.0, tab_y0 + 2.0],
                        [tp1[0] - 1.0, tab_y1 - 2.0],
                        [1.0, 1.0, 1.0, 0.05],
                    )
                    .filled(true)
                    .build();
                }

                // Crisp vertical separator on the right edge of EVERY tab (including after `系统`!)
                dl.add_line(
                    [tp1[0], tab_y0 + 5.0 * s],
                    [tp1[0], tab_y1 - 5.0 * s],
                    [0.64, 0.60, 0.52, 0.40],
                )
                .thickness(1.0)
                .build();
                if ti == 0 {
                    // Subtle left separator only if needed — omit so Tab 0 flows smoothly from left rounded cap
                }

                let label = tab.label_cn();
                let [lw, lh] = ui.calc_text_size(label);
                let dot_sz = (18.0 * s).round().clamp(14.0, 22.0);
                let dot_gap = (2.0 * s).round();
                let content_w = if is_active { dot_sz + dot_gap + lw } else { lw };
                let cx0 = (tp0[0] + (tab_w - content_w) * 0.5).round();
                let ly = (tab_y0 + (tab_bar_h - lh) * 0.5 - 1.0).round();

                if is_active {
                    let dot_y = (tab_y0 + (tab_bar_h - dot_sz) * 0.5).round();
                    draw_sprite_if(
                        &dl,
                        tex_id,
                        atlas,
                        HudSprite::ChatLogTabActiveGlow,
                        [cx0, dot_y],
                        [cx0 + dot_sz, dot_y + dot_sz],
                        [1.0, 1.0, 1.0, 0.96],
                    );
                }
                let lx = if is_active { cx0 + dot_sz + dot_gap } else { cx0 };
                let txt_col = if is_active {
                    [1.0, 0.98, 0.90, 1.0]
                } else if tab_hov {
                    pal.chat_tab_fg
                } else {
                    [
                        pal.chat_tab_fg[0] * 0.72,
                        pal.chat_tab_fg[1] * 0.72,
                        pal.chat_tab_fg[2] * 0.72,
                        0.85,
                    ]
                };
                draw_shadowed_text(&dl, [lx, ly], txt_col, label);

                if tab_hov && ui.is_mouse_clicked(imgui::MouseButton::Left) {
                    state.set_active_tab(tab);
                    state.scroll_to_bottom();
                }

                tab_x += tab_w;
            }

            ui.set_window_font_scale(1.0);
        });

    hovered
}

#[cfg(test)]
mod tests {
    use glam::Vec3;

    use super::*;
    use crate::combat::target::TargetHandleKey;

    #[test]
    fn chat_log_formats_cn_combat_lines_and_kill_line_cleanly() {
        let dealt_crit_kill = CombatEvent {
            seq: 1,
            wall_hour: 9,
            wall_min: 5,
            time_secs: 1.0,
            kind: CombatEventKind::DamageDealt {
                target_handle: TargetHandleKey::EMPTY,
                target_name: "葛瑞克士兵".to_string(),
                world_pos: Vec3::ZERO,
                action_name: "纷乱雪月花".to_string(),
                amount: 1420,
                is_dot: false,
                damage_type: DamageType::Physical,
                emphasis: HitEmphasis::CriticalDirectHit,
                killed: true,
            },
        };
        let lines = format_combat_event_lines(&dealt_crit_kill);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].timestamp, "[09:05]");
        assert_eq!(lines[0].category, ChatLineCategory::ActionCast);
        assert!(lines[0].message.contains("发动了“纷乱雪月花”"));
        assert!(lines[1].has_arrow);
        assert_eq!(lines[1].inline_icon, ChatInlineIcon::Physical);
        assert!(lines[1].message.contains("直击加暴击！") && lines[1].message.contains("葛瑞克士兵受到了"));
        assert!(lines[1].tail.contains("1420点伤害"));
        assert_eq!(lines[2].category, ChatLineCategory::EnemyDefeated);
        assert!(lines[2].message.contains("将葛瑞克士兵打倒了"));

        let dot_ev = CombatEvent {
            seq: 2,
            wall_hour: 9,
            wall_min: 6,
            time_secs: 4.0,
            kind: CombatEventKind::DamageDealt {
                target_handle: TargetHandleKey::EMPTY,
                target_name: "大树守卫".to_string(),
                world_pos: Vec3::ZERO,
                action_name: "彼岸花DoT".to_string(),
                amount: 38,
                is_dot: true,
                damage_type: DamageType::None,
                emphasis: HitEmphasis::Normal,
                killed: false,
            },
        };
        let dlines = format_combat_event_lines(&dot_ev);
        assert_eq!(dlines.len(), 1);
        assert_eq!(dlines[0].category, ChatLineCategory::DamageDealtDot);
        assert!(dlines[0].has_arrow);
        assert!(dlines[0].tail.contains("彼岸花") && dlines[0].tail.contains("38点伤害"));

        let taken_ev = CombatEvent {
            seq: 3,
            wall_hour: 9,
            wall_min: 7,
            time_secs: 6.0,
            kind: CombatEventKind::DamageTaken {
                world_pos: Vec3::ZERO,
                attacker_name: "大树守卫".to_string(),
                action_name: Some("黄金戟横扫".to_string()),
                amount: 312,
                kind: DamageTakenKind::HostileAttack,
                mitigated_label: Some("心眼".to_string()),
                mitigated_hp: 48,
                pacing_note: Some("橙圈重罚 +15%".to_string()),
            },
        };
        let tlines = format_combat_event_lines(&taken_ev);
        assert_eq!(tlines.len(), 2);
        assert!(tlines[0].message.contains("大树守卫发动了“黄金戟横扫”"));
        assert_eq!(tlines[1].category, ChatLineCategory::DamageTaken);
        assert!(
            tlines[1].tail.contains("312点伤害")
                && tlines[1].tail.contains("橙圈重罚 +15%")
                && tlines[1].tail.contains("心眼减免48")
        );

        let heal_ev = CombatEvent {
            seq: 4,
            wall_hour: 9,
            wall_min: 8,
            time_secs: 8.0,
            kind: CombatEventKind::Healing {
                party_ally: None,
                world_pos: Vec3::ZERO,
                source_name: "红露滴圣杯瓶".to_string(),
                amount: 450,
            },
        };
        let hlines = format_combat_event_lines(&heal_ev);
        assert_eq!(hlines.len(), 1);
        assert_eq!(hlines[0].category, ChatLineCategory::Healing);
        assert!(hlines[0].has_arrow && hlines[0].message.contains("450点体力"));
    }

    #[test]
    fn chat_log_ring_buffer_caps_at_200_and_scroll_tracks_unread() {
        let mut feed = CombatEventFeed::new();
        let mut log = ChatLogState::new();

        for i in 0..240 {
            feed.push(
                i as f32 * 0.1,
                (14, (i % 60) as u8),
                CombatEventKind::Healing {
                    party_ally: None,
                    world_pos: Vec3::ZERO,
                    source_name: "恢复".to_string(),
                    amount: 100 + i,
                },
            );
        }
        log.update(&feed);
        assert_eq!(log.len(), MAX_CHAT_LOG_ENTRIES);
        assert_eq!(log.scroll_offset_lines(), 0);
        assert_eq!(log.unread_while_scrolled(), 0);

        log.apply_wheel_delta(2.0, 12);
        assert!(log.scroll_offset_lines() > 0);
        let prev_off = log.scroll_offset_lines();

        feed.push(
            99.0,
            (15, 0),
            CombatEventKind::Healing {
                party_ally: None,
                world_pos: Vec3::ZERO,
                source_name: "圣杯瓶".to_string(),
                amount: 500,
            },
        );
        log.update(&feed);
        assert_eq!(log.len(), MAX_CHAT_LOG_ENTRIES);
        assert_eq!(log.unread_while_scrolled(), 1);
        assert_eq!(log.scroll_offset_lines(), prev_off + 1);

        log.scroll_to_bottom();
        assert_eq!(log.scroll_offset_lines(), 0);
        assert_eq!(log.unread_while_scrolled(), 0);
    }

    #[test]
    fn chat_log_three_tabs_route_combat_and_system_messages_independently() {
        let mut feed = CombatEventFeed::new();
        let mut log = ChatLogState::new();
        feed.push(
            1.0,
            (10, 15),
            CombatEventKind::Healing {
                party_ally: None,
                world_pos: Vec3::ZERO,
                source_name: "圣杯瓶".to_string(),
                amount: 320,
            },
        );
        log.update(&feed);
        log.push_system_message(
            (10, 16),
            ChatLineCategory::PartyNotice,
            "骨灰友灵「仿身泪滴」加入了小队。",
        );
        log.push_system_message(
            (10, 17),
            ChatLineCategory::SystemNotice,
            "已切换职业：武士 (SAM)",
        );

        assert_eq!(log.len(), 3);
        log.set_active_tab(ChatLogTab::Combat);
        assert_eq!(log.visible_entry_count(), 1);
        log.set_active_tab(ChatLogTab::System);
        assert_eq!(log.visible_entry_count(), 2);
        log.set_active_tab(ChatLogTab::General);
        assert_eq!(log.visible_entry_count(), 3);
    }
}
