//! Bottom-right authentic `MainCommand.uld` micro-menu & strictly read-only 1:1 `.uld`
//! Character (`WindowA` + `character.uld` + `characterstatus.uld`) & Inventory (`inventory.uld` +
//! `inventorygrid.uld`) desktop panels (`W08a` Round 2).
//!
//! **Strict Red Line #7 Compliance (100% Read-Only)**:
//! - NEVER writes to `PlayerGameData`, `EquipGameData`, `ChrAsm`, or Elden Ring inventory memory.
//! - Clicking any equipped gear slot or trying to bind an unequipped consumable displays a gentle
//!   FFXIV toast AND logs a structured line into `ChatLog` `系统` guiding the player to press `Esc`
//!   to manage equipment/quick slots natively.
//! - Dragging (or assigning) an **already-equipped** consumable onto the right-side quick-item
//!   bar's top 3 slots stores only a safe reference `param_id` in `er_ffxiv_combat.toml` and
//!   dispatches exclusively through `HotbarClick::NativeQuickItemSlot(slot_index)`.

use imgui::{Condition, DrawListMut, FontId, MouseButton, StyleVar, TextureId, Ui, WindowFlags};

use crate::combat::damage_bridge::{request_party_hit_probe, PartyHitProbe};
use crate::combat::test_spirit;
use crate::desktop_data::{
    EquippedGearSlot, InventoryConsumableItem, PlayerDesktopSnapshot, QUICK_BAR_REF_SLOT_COUNT,
};
use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::hotbar::{quick_item_top_slot_rects, skill_slot_drag};
use crate::hud::layout::HudLayout;
use crate::hud::{draw_glow_text, draw_shadowed_text, draw_three_slice_h};
use crate::input_mode::ControlMode;
use crate::keybinds::{HotbarAction, KeybindProfile, Preset, SLOT_COUNT};
use crate::plugin::{HotkeyInput, JobId};

/// Verified `UIColor.exd` palette for `WindowA` + `character.uld` + `inventory.uld`.
const UICOLOR_TITLE: [f32; 4] = [0.800, 0.800, 0.800, 1.0]; // UIColor[2] #cccccc
const UICOLOR_LABEL_MUTED: [f32; 4] = [0.627, 0.627, 0.627, 1.0]; // UIColor[3] #a0a0a0
const UICOLOR_IVORY_VAL: [f32; 4] = [0.933, 0.882, 0.773, 1.0]; // UIColor[8] #eee1c5
const UICOLOR_GOLD_NAME: [f32; 4] = [0.847, 0.733, 0.490, 1.0]; // UIColor[22] #d8bb7d
const UICOLOR_BONUS_GREEN: [f32; 4] = [0.459, 0.733, 0.000, 1.0]; // UIColor[44] #75bb00
const UICOLOR_STACK_FG: [f32; 4] = [1.0, 1.0, 1.0, 1.0]; // UIColor[50] #ffffff
const UICOLOR_STACK_EDGE: [f32; 4] = [0.0, 0.0, 0.0, 0.96]; // UIColor[51] #000000

/// Filter tab inside the strictly read-only Inventory (`inventory.uld`) window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InventoryFilterTab {
    /// Only consumables currently equipped in Elden Ring's 10-slot native quick bar.
    #[default]
    EquippedQuickBar,
    /// All usable consumables owned in the player's inventory (read-only view).
    AllConsumables,
}

impl InventoryFilterTab {
    pub const fn label_cn(self) -> &'static str {
        match self {
            Self::EquippedQuickBar => "快捷栏",
            Self::AllConsumables => "消耗品",
        }
    }
}

/// Active mouse-drag payload when dragging an inventory consumable onto the quick-item bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraggingConsumable {
    pub param_id: u32,
    pub name_cn: String,
    pub equipped_quick_slot: Option<usize>,
}

/// Stateful controller for bottom-right micro-menu, read-only Character/Inventory windows, and toast.
#[derive(Debug, Default)]
pub struct DesktopPanelsState {
    pub character_open: bool,
    pub inventory_open: bool,
    pub inventory_tab: InventoryFilterTab,
    pub selected_inventory_param_id: u32,
    pub dragging: Option<DraggingConsumable>,
    toast_text: Option<String>,
    toast_remaining_secs: f32,
}

impl DesktopPanelsState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn close_all(&mut self) {
        self.character_open = false;
        self.inventory_open = false;
        self.dragging = None;
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    pub fn any_floating_panel_open(&self) -> bool {
        self.character_open || self.inventory_open
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, duration_secs: f32) {
        self.toast_text = Some(msg.into());
        self.toast_remaining_secs = duration_secs.clamp(0.5, 8.0);
    }

    pub fn active_toast(&self) -> Option<(&str, f32)> {
        if self.toast_remaining_secs > 0.01 {
            self.toast_text
                .as_deref()
                .map(|t| (t, self.toast_remaining_secs))
        } else {
            None
        }
    }

    pub fn tick(&mut self, dt: f32) {
        if self.toast_remaining_secs > 0.0 {
            self.toast_remaining_secs = (self.toast_remaining_secs - dt.clamp(0.0, 0.25)).max(0.0);
            if self.toast_remaining_secs <= 0.0 {
                self.toast_text = None;
            }
        }
    }

    /// Validate a safe read-only binding attempt from the Inventory window to top quick-bar slot
    /// `ref_slot_idx` (`0..3`). Returns `Ok(param_id)` if already equipped in ER's quick bar, or
    /// `Err(read_only_notice)` if not equipped (strictly ZERO memory writes!).
    pub fn validate_quick_ref_bind(
        &mut self,
        ref_slot_idx: usize,
        param_id: u32,
        name_cn: &str,
        equipped_quick_slot: Option<usize>,
    ) -> Result<u32, String> {
        if ref_slot_idx >= QUICK_BAR_REF_SLOT_COUNT || param_id == 0 {
            let msg = "无效的快捷槽位索引，未改动任何装备。".to_string();
            self.show_toast(msg.clone(), 3.2);
            return Err(msg);
        }
        if let Some(er_slot) = equipped_quick_slot {
            let msg = format!(
                "已将「{name_cn}」绑定至右侧快捷栏上排 #{}（安全引用原版槽 #{}）。",
                ref_slot_idx + 1,
                er_slot + 1
            );
            self.show_toast(msg, 3.0);
            Ok(param_id)
        } else {
            let msg = format!(
                "只读安全保护：「{name_cn}」尚未放入法环原生快捷栏，请按 Esc 在原版装备栏装入后再绑定。"
            );
            self.show_toast(msg.clone(), 4.2);
            Err(msg)
        }
    }

    /// Standard read-only guard triggered when clicking a gear slot inside the Character panel.
    pub fn trigger_gear_readonly_guard(&mut self, slot_label: &str, item_name: &str) -> String {
        let msg = format!(
            "只读安全保护：「{slot_label} · {item_name}」仅支持查看，请按 Esc 打开原版装备菜单更换。"
        );
        self.show_toast(msg.clone(), 3.8);
        msg
    }
}

/// Frame output emitted by the bottom-right micro-menu and read-only Character / Inventory panels.
#[derive(Debug, Default)]
pub struct DesktopPanelsOutput {
    pub any_hud_hovered: bool,
    pub toggle_keybinds_clicked: bool,
    /// Safe reference binding `(ref_slot_idx 0..3, goods_param_id)` persisted to `er_ffxiv_combat.toml`.
    pub bind_quick_ref: Option<(usize, u32)>,
    /// Clear a custom reference binding on top quick-bar slot `0..3`.
    pub clear_quick_ref: Option<usize>,
    /// Directly trigger an already-equipped native quick-bar slot `0..10`.
    pub trigger_quick_slot: Option<usize>,
    /// Structured system notices to record in bottom-left `ChatLog` `系统` tab.
    pub system_log_notices: Vec<String>,
}

#[derive(Default)]
pub struct KeybindEditorState {
    selected: usize,
    pub recording: bool,
    conflict: Option<usize>,
    notice: String,
}

impl KeybindEditorState {
    pub fn record(&mut self, profile: &mut KeybindProfile, input: HotkeyInput) {
        if !self.recording {
            return;
        }
        self.conflict = None;
        let Some(chord) = input.chord() else {
            self.notice = "此键受保护或无法录制，请按其他键。".into();
            return;
        };
        if let Some(other) = profile.conflict(self.selected, chord) {
            self.conflict = Some(other);
            self.notice = format!("{} 已绑定第 {} 行第 {} 格。", chord.label(false), other / 12 + 1, other % 12 + 1);
            return;
        }
        profile.keys[self.selected] = Some(chord);
        self.finish_recording();
    }

    fn finish_recording(&mut self) {
        self.recording = false;
        self.conflict = None;
        self.notice.clear();
    }

    pub fn save_failed(&mut self) {
        self.notice = "保存失败，已保留上一版键位。".into();
    }
}

/// Dark Knight appearance toggles rendered inside the `[F10]` window (`W13c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DarkKnightAppearanceUi {
    pub chaos_attire: bool,
    pub show_helmet: bool,
}

/// The editor uses the same WindowA chrome, hotbar sprites and action UVs as the desktop HUD.
#[allow(clippy::too_many_arguments)]
pub fn render_keybind_editor(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    layout: &HudLayout,
    catalog: &[Option<HotbarAction>; SLOT_COUNT],
    profile: &mut KeybindProfile,
    state: &mut KeybindEditorState,
    hotbar_move: &mut Option<(usize, usize)>,
    active_job: Option<&dyn crate::plugin::JobPlugin>,
    drk_appearance: &mut DarkKnightAppearanceUi,
) -> bool {
    let job_settings = active_job.filter(|job| job.has_combat_settings());
    let show_spirit_test = active_job.is_some_and(|job| job.id() == JobId::Scholar);
    let show_drk_attire = active_job.is_some_and(|job| job.id() == JobId::DarkKnight);
    let width = (660.0 * layout.scale).clamp(470.0, 880.0).min((layout.viewport_w - 20.0).max(240.0));
    let u = (width / 640.0).clamp(0.7, 1.3);
    let height = 296.0 * u + 72.0
        + if job_settings.is_some() { 42.0 * u } else { 0.0 }
        + if show_spirit_test { 4.0 * ui.frame_height_with_spacing() + 10.0 } else { 0.0 }
        + if show_drk_attire { 2.0 * ui.frame_height_with_spacing() + 10.0 } else { 0.0 };
    let size = [width, height];
    let pad = 16.0 * u;
    let gap = 4.0 * u;
    let cell = (width - 2.0 * pad - 11.0 * gap) / 12.0;
    let _padding = ui.push_style_var(StyleVar::WindowPadding([pad, pad]));
    let _border = ui.push_style_var(StyleVar::WindowBorderSize(0.0));
    ui.window("##ffxiv_window_a_keybinds")
        .position([layout.viewport_w * 0.5, layout.viewport_h * 0.42], Condition::Appearing)
        .position_pivot([0.5, 0.5])
        .size(size, Condition::Always)
        .flags(window_a_flags())
        .build(|| {
            let pos = ui.window_pos();
            let dl = ui.get_window_draw_list();
            if draw_window_a_chrome(ui, &dl, tex_id, atlas, pos, size, u, "热键栏键位设置") {
                return true;
            }
            ui.set_cursor_pos([pad, 43.0 * u]);
            if ui.button("法环零冲突默认预设") {
                profile.apply_preset(Preset::EldenRing);
                state.finish_recording();
            }
            ui.same_line();
            if ui.button("FFXIV 肌肉记忆预设") {
                profile.apply_preset(Preset::Ffxiv);
                state.finish_recording();
            }
            ui.same_line();
            if ui.button("恢复默认技能布局") {
                profile.restore_default_actions(catalog);
                state.finish_recording();
            }
            ui.text_disabled("点击槽位录制 · 拖拽交换技能，按键留在原槽");
            let grid_y = ui.cursor_pos()[1] + gap;
            for (index, action) in profile.actions.iter().enumerate() {
                let x = pos[0] + pad + (index % 12) as f32 * (cell + gap);
                let y = pos[1] + grid_y + (index / 12) as f32 * (cell + gap);
                let p0 = [x, y];
                let p1 = [x + cell, y + cell];
                let meta = catalog.iter().flatten().find(|meta| Some(meta.id) == *action);
                let _id = ui.push_id_usize(index);
                ui.set_cursor_screen_pos(p0);
                if ui.invisible_button("##edit_slot", [cell, cell]) {
                    state.selected = index;
                    state.finish_recording();
                    state.recording = true;
                }
                let hovered = ui.is_item_hovered();
                if let Some(movement) = skill_slot_drag(ui, index, meta.map(|meta| meta.name)) {
                    *hotbar_move = Some(movement);
                    state.selected = index;
                    state.finish_recording();
                }
                if let Some(meta) = meta {
                    let icon = atlas.action_uv(meta.id);
                    dl.add_image(tex_id, p0, p1).uv_min(icon.uv0).uv_max(icon.uv1).build();
                    if hovered {
                        ui.tooltip_text(meta.name);
                    }
                } else {
                    draw_sprite(&dl, tex_id, atlas, HudSprite::SlotEmpty, p0, p1, [0.85, 0.85, 0.85, 0.8]);
                }
                let label = profile.keys[index].map(|key| key.label(true)).unwrap_or_default();
                draw_shadowed_text(&dl, [x + 3.0, y + 2.0], UICOLOR_STACK_FG, &label);

                let border = if state.conflict == Some(index) {
                    [1.0, 0.26, 0.23, 1.0]
                } else if state.selected == index {
                    UICOLOR_GOLD_NAME
                } else {
                    [0.55, 0.44, 0.30, 0.6]
                };
                dl.add_rect(p0, p1, border).rounding(3.0).thickness(1.5).build();
            }
            ui.set_cursor_pos([pad, grid_y + 3.0 * (cell + gap) + 4.0 * u]);
            let selected = state.selected;
            let skill = catalog.iter().flatten().find(|meta| Some(meta.id) == profile.actions[selected]);
            let key = profile.keys[selected];
            let binding = key.map(|key| key.label(false)).unwrap_or_else(|| "未绑定".into());
            ui.text(format!("第 {} 行第 {} 格 · {binding}", selected / 12 + 1, selected % 12 + 1));
            ui.set_next_item_width(166.0 * u);
            if let Some(_combo) = ui.begin_combo("##hotbar_action", skill.map_or("选择技能", |meta| meta.name)) {
                for action in catalog.iter().flatten() {
                    let _id = ui.push_id_usize(action.id as usize);
                    if ui.selectable_config(action.name).selected(Some(action.id) == profile.actions[selected]).build() {
                        profile.actions[selected] = Some(action.id);
                        state.finish_recording();
                    }
                }
            }
            ui.same_line();
            if ui.button("清空按键") {
                profile.keys[selected] = None;
                state.finish_recording();
            }
            ui.same_line();
            if ui.button("移除技能") {
                profile.actions[selected] = None;
                state.finish_recording();
            }
            if state.recording {
                ui.same_line();
                if ui.button("取消录制") {
                    state.finish_recording();
                }
            }
            if !state.notice.is_empty() {
                ui.text_colored([1.0, 0.42, 0.36, 1.0], &state.notice);
            } else if state.recording {
                ui.text_colored(UICOLOR_GOLD_NAME, "按键盘键或鼠标侧键（可加 Shift / Ctrl / Alt）");
            } else if let Some(key) = key.filter(|_| skill.is_some()) {
                let hint = if !key.is_single() {
                    "组合键匹配完整修饰键。同键的单键绑定仍有优先权。"
                } else if matches!(key.vk(), 0xbd | 0xbb) {
                    "单键冲突：此槽优先于原有药瓶快捷键。"
                } else {
                    "职业激活时，此槽单键优先于同键的法环操作。"
                };
                ui.text_disabled(hint);
            }
            if let Some(job) = job_settings {
                ui.separator();
                job.render_combat_settings(ui);
            }
            if show_drk_attire {
                ui.checkbox("穿戴混沌套装 AF2 (e0264)##drk_f10_chaos", &mut drk_appearance.chaos_attire);
                ui.same_line();
                ui.checkbox("显示头盔（混沌轻盔）##drk_f10_helmet", &mut drk_appearance.show_helmet);
                ui.same_line();
                ui.text_disabled(crate::appearance::status_label());
            }
            if show_spirit_test {
                render_scholar_spirit_test(ui);
            }
            false
        })
        .unwrap_or(false)
}

fn render_scholar_spirit_test(ui: &Ui) {
    ui.separator();
    if ui.small_button("召唤 / 移除测试友灵 (Ctrl+Shift+F7)") {
        test_spirit::request_toggle();
    }
    ui.same_line();
    if ui.small_button("友灵受击 -600 HP") {
        request_party_hit_probe(PartyHitProbe::SpiritChip);
    }
    if ui.small_button("友灵重击（115% 当前HP · 验黄盾防秒杀）") {
        request_party_hit_probe(PartyHitProbe::SpiritHeavy);
    }
    if ui.small_button("玩家重击（115% 当前HP · 验黄盾防秒杀）") {
        request_party_hit_probe(PartyHitProbe::PlayerHeavy);
    }
}

fn menu_window_flags(interactive: bool) -> WindowFlags {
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

fn window_a_flags() -> WindowFlags {
    WindowFlags::NO_TITLE_BAR
        | WindowFlags::NO_RESIZE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_BACKGROUND
        | WindowFlags::NO_SAVED_SETTINGS
}

#[inline]
fn draw_sprite(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    sprite: HudSprite,
    p0: [f32; 2],
    p1: [f32; 2],
    tint: [f32; 4],
) {
    if let Some(uv) = atlas.sprite_uv(sprite) {
        dl.add_image(tex_id, p0, p1)
            .uv_min(uv.uv0)
            .uv_max(uv.uv1)
            .col(tint)
            .build();
    }
}

#[inline]
fn job_icon_sprite(job: JobId) -> HudSprite {
    match job {
        JobId::Samurai => HudSprite::JobIconSamurai,
        JobId::RedMage => HudSprite::JobIconRedMage,
        JobId::Scholar => HudSprite::JobIconScholar,
        JobId::DarkKnight => HudSprite::JobIconDarkKnight,
        JobId::VanillaFallback => HudSprite::JobIconAlly,
    }
}

/// Render an authentic 9-part CN FFXIV `WindowA` charcoal+bronze rounded window chrome,
/// including `WindowGradation` top highlight, `UIColor[2]` title, `WindowHeaderLine` divider,
/// and clickable `WindowCloseBtn` at top-right. Returns `true` when the close button is clicked.
#[allow(clippy::too_many_arguments)]
fn draw_window_a_chrome(
    ui: &Ui,
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    pos: [f32; 2],
    size: [f32; 2],
    u: f32,
    title: &str,
) -> bool {
    let x0 = pos[0];
    let y0 = pos[1];
    let x3 = x0 + size[0];
    let y3 = y0 + size[1];

    // Native `WindowA_Bg_hr1.tex` 9-part geometry (SD: corner_w=16, top_h=44, bot_h=16).
    let cw = (16.0 * u).round().clamp(10.0, size[0] * 0.25);
    let th = (42.0 * u).round().clamp(28.0, size[1] * 0.25);
    let bh = (16.0 * u).round().clamp(10.0, size[1] * 0.25);
    let x1 = x0 + cw;
    let x2 = (x3 - cw).max(x1);
    let y1 = y0 + th;
    let y2 = (y3 - bh).max(y1);

    let tint = [1.0, 1.0, 1.0, 0.97];
    if atlas.sprite_uv(HudSprite::WindowBgCenter).is_some() {
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgCornerTL, [x0, y0], [x1, y1], tint);
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgEdgeTop, [x1, y0], [x2, y1], tint);
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgCornerTR, [x2, y0], [x3, y1], tint);
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgEdgeLeft, [x0, y1], [x1, y2], tint);
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgCenter, [x1, y1], [x2, y2], tint);
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgEdgeRight, [x2, y1], [x3, y2], tint);
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgCornerBL, [x0, y2], [x1, y3], tint);
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgEdgeBot, [x1, y2], [x2, y3], tint);
        draw_sprite(dl, tex_id, atlas, HudSprite::WindowBgCornerBR, [x2, y2], [x3, y3], tint);
        // Subtle `WindowA_Gradation` top highlight inside the header bar
        draw_sprite(
            dl,
            tex_id,
            atlas,
            HudSprite::WindowGradation,
            [x0 + 8.0 * u, y0 + 5.0 * u],
            [x3 - 8.0 * u, y0 + 29.0 * u],
            [1.0, 1.0, 1.0, 0.35],
        );
    } else {
        dl.add_rect([x0, y0], [x3, y3], [0.11, 0.11, 0.13, 0.95])
            .filled(true)
            .rounding(8.0)
            .build();
        dl.add_rect([x0, y0], [x3, y3], [0.64, 0.54, 0.34, 0.92])
            .rounding(8.0)
            .thickness(1.5)
            .build();
    }

    // Authentic `WindowA` title (`UIColor[2]` `#cccccc`, warm soft shadow)
    let title_y = y0 + (11.0 * u).round();
    draw_glow_text(
        dl,
        [x0 + (16.0 * u).round(), title_y],
        UICOLOR_TITLE,
        [0.06, 0.05, 0.04, 0.95],
        1.1,
        title,
    );

    // Authentic gold header divider line (`windowa_line_hr1.tex`)
    let line_y = y0 + (32.0 * u).round();
    draw_sprite(
        dl,
        tex_id,
        atlas,
        HudSprite::WindowHeaderLine,
        [x0 + 12.0 * u, line_y],
        [x3 - 12.0 * u, line_y + (4.0 * u).max(2.0)],
        [1.0, 1.0, 1.0, 0.92],
    );

    // Top-right `WindowCloseBtn` (`windowa_close_hr1.tex`)
    let csz = (20.0 * u).round().clamp(14.0, 24.0);
    let cp0 = [x3 - csz - (11.0 * u).round(), y0 + (9.0 * u).round()];
    let cp1 = [cp0[0] + csz, cp0[1] + csz];
    let [mx, my] = ui.io().mouse_pos;
    let c_hov = mx >= cp0[0] && mx <= cp1[0] && my >= cp0[1] && my <= cp1[1];
    draw_sprite(
        dl,
        tex_id,
        atlas,
        HudSprite::WindowCloseBtn,
        cp0,
        cp1,
        if c_hov {
            [1.0, 0.96, 0.80, 1.0]
        } else {
            [0.86, 0.84, 0.80, 0.92]
        },
    );
    c_hov && ui.is_mouse_clicked(MouseButton::Left)
}

/// Draw a `WindowA` gold horizontal separator line (`windowa_line_hr1.tex`).
fn draw_gold_divider(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    x0: f32,
    x1: f32,
    y: f32,
    u: f32,
) {
    if atlas.sprite_uv(HudSprite::WindowHeaderLine).is_some() {
        draw_sprite(
            dl,
            tex_id,
            atlas,
            HudSprite::WindowHeaderLine,
            [x0, y],
            [x1, y + (4.0 * u).max(2.0)],
            [1.0, 1.0, 1.0, 0.86],
        );
    } else {
        dl.add_line([x0, y], [x1, y], [0.58, 0.48, 0.30, 0.65])
            .thickness(1.0)
            .build();
    }
}

/// Extract up to 2 crisp CJK/ASCII characters as a clean visual monogram inside read-only item/gear cells.
fn compact_item_glyph(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "未装备" || trimmed == "-" {
        return String::new();
    }
    trimmed.chars().take(2).collect()
}

/// Render the bottom-right `MainCommand.uld` micro-menu (Character, Inventory, System/F10),
/// optional 1:1 `WindowA` read-only Character & Inventory floating windows, active drag preview,
/// and FFXIV toast.
#[allow(clippy::too_many_arguments)]
pub fn render_desktop_panels(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_hd_font: Option<FontId>,
    active_job: JobId,
    desktop: &PlayerDesktopSnapshot,
    state: &mut DesktopPanelsState,
    quick_ref_slots: [u32; QUICK_BAR_REF_SLOT_COUNT],
    micro_menu_enabled: bool,
    keybinds_open: bool,
    layout: &HudLayout,
    mode: ControlMode,
) -> DesktopPanelsOutput {
    let mut out = DesktopPanelsOutput::default();
    let interactive = mode == ControlMode::Mmo;

    if !interactive && state.dragging.is_some() {
        state.dragging = None;
    }

    if micro_menu_enabled {
        render_micro_menu(
            ui,
            tex_id,
            atlas,
            cjk_hd_font,
            state,
            keybinds_open,
            layout,
            interactive,
            &mut out,
        );
    }

    if state.character_open && desktop.valid {
        render_character_window(
            ui,
            tex_id,
            atlas,
            cjk_hd_font,
            active_job,
            desktop,
            state,
            layout,
            &mut out,
        );
    }

    if state.inventory_open && desktop.valid {
        render_inventory_window(
            ui,
            tex_id,
            atlas,
            cjk_hd_font,
            desktop,
            state,
            quick_ref_slots,
            layout,
            interactive,
            &mut out,
        );
    }

    // Handle active drag ghost & drop release over the right-side quick-item bar's top 3 slots.
    if let Some(drag_item) = state.dragging.clone() {
        let [mx, my] = ui.io().mouse_pos;
        let top_rects = quick_item_top_slot_rects(layout);
        let hovered_drop = top_rects
            .iter()
            .position(|rect| rect.contains_point(mx, my));

        let fg = ui.get_foreground_draw_list();
        let pill_w = 192.0;
        let pill_h = 26.0;
        let p0 = [mx + 14.0, my - 12.0];
        let p1 = [p0[0] + pill_w, p0[1] + pill_h];
        let border_col = if hovered_drop.is_some() {
            [1.0, 0.88, 0.34, 0.96]
        } else {
            [0.72, 0.64, 0.44, 0.85]
        };
        fg.add_rect(p0, p1, [0.06, 0.07, 0.10, 0.92])
            .filled(true)
            .rounding(5.0)
            .build();
        fg.add_rect(p0, p1, border_col)
            .rounding(5.0)
            .thickness(1.5)
            .build();
        let drag_lbl = match hovered_drop {
            Some(idx) => format!("放置至快捷槽 #{} · {}", idx + 1, drag_item.name_cn),
            None => format!("拖拽: {}", drag_item.name_cn),
        };
        draw_shadowed_text(&fg, [p0[0] + 8.0, p0[1] + 5.0], [1.0, 0.94, 0.72, 1.0], &drag_lbl);

        if !ui.is_mouse_down(MouseButton::Left) {
            if let Some(slot_idx) = hovered_drop {
                match state.validate_quick_ref_bind(
                    slot_idx,
                    drag_item.param_id,
                    &drag_item.name_cn,
                    drag_item.equipped_quick_slot,
                ) {
                    Ok(pid) => {
                        out.bind_quick_ref = Some((slot_idx, pid));
                        out.system_log_notices.push(format!(
                            "快捷栏上排 #{} 已绑定安全引用：「{}」。",
                            slot_idx + 1,
                            drag_item.name_cn
                        ));
                    }
                    Err(notice) => {
                        out.system_log_notices.push(notice);
                    }
                }
            }
            state.dragging = None;
        }
    }

    if let Some((toast, rem)) = state.active_toast() {
        render_desktop_toast(ui, layout, toast, rem);
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn render_micro_menu(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_hd_font: Option<FontId>,
    state: &mut DesktopPanelsState,
    keybinds_open: bool,
    layout: &HudLayout,
    interactive: bool,
    out: &mut DesktopPanelsOutput,
) {
    let r = layout.micro_menu_rect;
    let s = layout.scale;

    let _pad = ui.push_style_var(StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_main_command_menu")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(menu_window_flags(interactive))
        .build(|| {
            let _hd_font = cjk_hd_font.map(|f| ui.push_font(f));
            if interactive && ui.is_window_hovered() {
                out.any_hud_hovered = true;
            }
            let dl = ui.get_window_draw_list();

            let buttons = [
                (HudSprite::MainCmdCharacter, "角色与装备（只读）", state.character_open, 0usize),
                (HudSprite::MainCmdInventory, "背包 / 消耗品（只读）", state.inventory_open, 1usize),
                (HudSprite::MainCmdSystem, "系统 / 键位设置 [F10]", keybinds_open, 2usize),
            ];
            let btn_sz = (r.h - 6.0 * s).clamp(24.0, (r.w - 12.0) / 3.0 - 4.0);
            let gap = (8.0 * s).round().max(4.0);
            let total_btn_w = btn_sz * 3.0 + gap * 2.0;
            let start_x = (r.x + (r.w - total_btn_w) * 0.5).round();
            let btn_y = (r.y + (r.h - btn_sz) * 0.5).round();
            let [mx, my] = ui.io().mouse_pos;

            let mut hovered_tip: Option<&str> = None;

            for (idx, (sprite, tip, active, kind)) in buttons.into_iter().enumerate() {
                let bx = start_x + (idx as f32) * (btn_sz + gap);
                let p0 = [bx, btn_y];
                let p1 = [bx + btn_sz, btn_y + btn_sz];
                let hov = interactive && mx >= p0[0] && mx <= p1[0] && my >= p0[1] && my <= p1[1];
                if hov {
                    out.any_hud_hovered = true;
                    hovered_tip = Some(tip);
                }

                // Authentic `MainCommand_Icon_hr1.tex` circular soft shadow (`part[0]`) — borderless FFXIV cluster
                let sh_pad = (btn_sz * 0.10).round();
                draw_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    HudSprite::MainCmdShadow,
                    [p0[0] - sh_pad, p0[1] - sh_pad],
                    [p1[0] + sh_pad, p1[1] + sh_pad],
                    [1.0, 1.0, 1.0, 0.90],
                );

                let tint = if active {
                    [1.0, 0.95, 0.72, 1.0]
                } else if hov {
                    [1.0, 1.0, 1.0, 1.0]
                } else {
                    [0.90, 0.88, 0.84, 0.92]
                };
                draw_sprite(&dl, tex_id, atlas, sprite, p0, p1, tint);

                if active || hov {
                    let ring_col = if active {
                        [1.0, 0.86, 0.36, 0.94]
                    } else {
                        [0.95, 0.92, 0.78, 0.72]
                    };
                    dl.add_circle(
                        [bx + btn_sz * 0.5, btn_y + btn_sz * 0.5],
                        btn_sz * 0.48,
                        ring_col,
                    )
                    .num_segments(28)
                    .thickness(1.5)
                    .build();
                }

                if hov && ui.is_mouse_clicked(MouseButton::Left) {
                    match kind {
                        0 => state.character_open = !state.character_open,
                        1 => state.inventory_open = !state.inventory_open,
                        _ => out.toggle_keybinds_clicked = true,
                    }
                }
            }

            if let Some(tip) = hovered_tip {
                let fg = ui.get_foreground_draw_list();
                let font_scale = if cjk_hd_font.is_some() {
                    (0.54 * s).clamp(0.42, 0.70)
                } else {
                    (0.92 * s).clamp(0.78, 1.12)
                };
                ui.set_window_font_scale(font_scale);
                let [tw, th] = ui.calc_text_size(tip);
                let tx = (r.right() - tw - 14.0).clamp(8.0, (layout.viewport_w - tw - 16.0).max(8.0));
                let ty = (r.y - th - 12.0).max(8.0);
                fg.add_rect([tx - 6.0, ty - 4.0], [tx + tw + 6.0, ty + th + 4.0], [0.05, 0.06, 0.09, 0.92])
                    .filled(true)
                    .rounding(4.0)
                    .build();
                fg.add_rect([tx - 6.0, ty - 4.0], [tx + tw + 6.0, ty + th + 4.0], [0.68, 0.56, 0.34, 0.85])
                    .rounding(4.0)
                    .build();
                draw_glow_text(&fg, [tx, ty], UICOLOR_GOLD_NAME, [0.0, 0.0, 0.0, 0.90], 1.1, tip);
                ui.set_window_font_scale(1.0);
            }
        });
}

/// Render 1:1 authentic CN FFXIV `WindowA` + `character.uld` + `characterstatus.uld` window
/// (Left pane: HP/MP mini-bars + 2-column attributes; Right pane: paper-doll 6+6 `44x44` gear
/// columns around `WindowPreviewFrame`, strictly read-only!).
#[allow(clippy::too_many_arguments)]
fn render_character_window(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_hd_font: Option<FontId>,
    active_job: JobId,
    desktop: &PlayerDesktopSnapshot,
    state: &mut DesktopPanelsState,
    layout: &HudLayout,
    out: &mut DesktopPanelsOutput,
) {
    let base_u = (layout.scale * 1.32).clamp(0.84, 1.50);
    let max_u_w = (layout.viewport_w - 32.0) / 684.0;
    let max_u_h = (layout.viewport_h - 48.0) / 518.0;
    let u = base_u.min(max_u_w).min(max_u_h).max(0.68);
    let win_w = (684.0 * u).round();
    let win_h = (518.0 * u).round();
    let init_x = ((layout.viewport_w - win_w) * 0.22).clamp(16.0, (layout.viewport_w - win_w - 16.0).max(16.0));
    let init_y = ((layout.viewport_h - win_h) * 0.28).clamp(24.0, (layout.viewport_h - win_h - 24.0).max(24.0));

    let _pad = ui.push_style_var(StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(StyleVar::WindowBorderSize(0.0));

    let mut close_clicked = false;
    ui.window("##ffxiv_windowa_character")
        .position([init_x, init_y], Condition::FirstUseEver)
        .size([win_w, win_h], Condition::Always)
        .flags(window_a_flags())
        .build(|| {
            let _hd_font = cjk_hd_font.map(|f| ui.push_font(f));
            let font_scale = if cjk_hd_font.is_some() {
                (0.58 * u).clamp(0.46, 0.88)
            } else {
                (0.96 * u).clamp(0.78, 1.38)
            };
            ui.set_window_font_scale(font_scale);
            if ui.is_window_hovered() {
                out.any_hud_hovered = true;
            }
            let wpos = ui.window_pos();
            let wsize = ui.window_size();
            let dl = ui.get_window_draw_list();
            let [mx, my] = ui.io().mouse_pos;

            close_clicked = draw_window_a_chrome(ui, &dl, tex_id, atlas, wpos, wsize, u, "角色");

            // Inner content area below `WindowHeaderLine`
            let inner_x = wpos[0] + (16.0 * u).round();
            let inner_y = wpos[1] + (44.0 * u).round();
            let inner_w = wsize[0] - (32.0 * u).round();
            let inner_h = wsize[1] - (58.0 * u).round();

            let left_w = (inner_w * 0.47).round();
            let gap_mid = (14.0 * u).round();
            let right_x = inner_x + left_w + gap_mid;
            let right_w = (inner_w - left_w - gap_mid).max(160.0);

            // ===================================================================
            // LEFT PANE: `characterstatus.uld` (HP/MP mini-bars + 2-column stats)
            // ===================================================================
            let mut ly = inner_y;

            // Top HP & MP mini-bars (`characterstatus.uld`: `CharStatBarFrame` + `Hp` / `Mp`)
            let bar_w = ((left_w - 10.0 * u) * 0.5).floor();
            let bar_h = (12.0 * u).round().clamp(9.0, 15.0);
            let draw_char_mini_bar = |bx: f32, by: f32, lbl: &str, cur: u32, max: u32, fill_sp: HudSprite, fallback_col: [f32; 4]| {
                draw_shadowed_text(&dl, [bx, by], UICOLOR_LABEL_MUTED, lbl);
                let val_txt = format!("{cur} / {max}");
                let [vw, _] = ui.calc_text_size(&val_txt);
                draw_shadowed_text(&dl, [bx + bar_w - vw, by], UICOLOR_IVORY_VAL, &val_txt);

                let gy = by + (17.0 * u).round();
                let frac = if max > 0 { (cur as f32 / max as f32).clamp(0.0, 1.0) } else { 0.0 };
                let cap = (bar_h * 0.45).clamp(3.0, 6.0);
                if let Some(fuv) = atlas.sprite_uv(HudSprite::CharStatBarFrame) {
                    draw_three_slice_h(&dl, tex_id, fuv, [bx, gy], [bx + bar_w, gy + bar_h], cap, cap, [1.0, 1.0, 1.0, 0.95]);
                } else {
                    dl.add_rect([bx, gy], [bx + bar_w, gy + bar_h], [0.10, 0.09, 0.08, 0.92])
                        .filled(true)
                        .rounding(2.0)
                        .build();
                }
                if frac > 0.002 {
                    let px = (bar_h * 0.18).max(1.5);
                    let py = (bar_h * 0.22).max(1.5);
                    let fx1 = bx + px + (bar_w - px * 2.0) * frac;
                    if let Some(uv) = atlas.sprite_uv(fill_sp) {
                        dl.add_image(tex_id, [bx + px, gy + py], [fx1, gy + bar_h - py])
                            .uv_min(uv.uv0)
                            .uv_max(uv.uv1)
                            .col([1.0, 1.0, 1.0, 0.98])
                            .build();
                    } else {
                        dl.add_rect([bx + px, gy + py], [fx1, gy + bar_h - py], fallback_col)
                            .filled(true)
                            .build();
                    }
                }
            };

            draw_char_mini_bar(
                inner_x,
                ly,
                "HP",
                desktop.hp,
                desktop.max_hp,
                HudSprite::CharStatBarHp,
                [0.42, 0.88, 0.36, 1.0],
            );
            draw_char_mini_bar(
                inner_x + bar_w + 10.0 * u,
                ly,
                "MP",
                desktop.fp,
                desktop.max_fp,
                HudSprite::CharStatBarMp,
                [0.95, 0.42, 0.62, 1.0],
            );
            ly += (38.0 * u).round();
            draw_gold_divider(&dl, tex_id, atlas, inner_x, inner_x + left_w, ly, u);
            ly += (10.0 * u).round();

            // Section 1: 基本属性 (2-column authentic FFXIV layout: label left, value right)
            draw_shadowed_text(&dl, [inner_x, ly], UICOLOR_GOLD_NAME, "基本属性");
            ly += (20.0 * u).round();

            let col_w = ((left_w - 16.0 * u) * 0.5).floor();
            let col2_x = inner_x + col_w + 16.0 * u;
            let row_step = (23.0 * u).round();
            let a = &desktop.attributes;
            let attr_rows = [
                ("生命力", a.vigor, a.eff_vigor, "集中力", a.mind, a.eff_mind),
                ("耐力", a.endurance, a.eff_endurance, "力气", a.strength, a.eff_strength),
                ("灵巧", a.dexterity, a.eff_dexterity, "智力", a.intelligence, a.eff_intelligence),
                ("信仰", a.faith, a.eff_faith, "感应", a.arcane, a.eff_arcane),
            ];
            for (l1, b1, e1, l2, b2, e2) in attr_rows {
                // Subtle alternating dark band
                dl.add_rect([inner_x, ly - 2.0], [inner_x + left_w, ly + row_step - 5.0], [0.0, 0.0, 0.0, 0.16])
                    .filled(true)
                    .rounding(2.0)
                    .build();
                let v1 = if e1 != b1 { format!("{e1} (+{})", e1 - b1) } else { format!("{b1}") };
                let c1 = if e1 > b1 { UICOLOR_BONUS_GREEN } else { UICOLOR_IVORY_VAL };
                draw_shadowed_text(&dl, [inner_x + 4.0 * u, ly], UICOLOR_LABEL_MUTED, l1);
                let [w1, _] = ui.calc_text_size(&v1);
                draw_shadowed_text(&dl, [inner_x + col_w - w1 - 2.0 * u, ly], c1, &v1);

                let v2 = if e2 != b2 { format!("{e2} (+{})", e2 - b2) } else { format!("{b2}") };
                let c2 = if e2 > b2 { UICOLOR_BONUS_GREEN } else { UICOLOR_IVORY_VAL };
                draw_shadowed_text(&dl, [col2_x + 2.0 * u, ly], UICOLOR_LABEL_MUTED, l2);
                let [w2, _] = ui.calc_text_size(&v2);
                draw_shadowed_text(&dl, [col2_x + col_w - w2 - 2.0 * u, ly], c2, &v2);
                ly += row_step;
            }

            ly += (6.0 * u).round();
            draw_gold_divider(&dl, tex_id, atlas, inner_x, inner_x + left_w, ly, u);
            ly += (10.0 * u).round();

            // Section 2: 战斗与庇佑参数
            draw_shadowed_text(&dl, [inner_x, ly], UICOLOR_GOLD_NAME, "战斗参数与庇佑");
            ly += (20.0 * u).round();

            let spec_rows: [(&str, String, &str, String); 4] = [
                ("精力上限", format!("{}", desktop.max_stamina), "强韧度", format!("{:.1}", desktop.poise)),
                ("最大负重", format!("{:.1}", desktop.max_equip_load), "物理减伤", format!("{}", desktop.damage_negation_physical)),
                ("幽影树庇佑", format!("+{}", desktop.scadutree_blessing), "灵灰庇佑", format!("+{}", desktop.revered_spirit_ash)),
                (
                    "大卢恩",
                    if desktop.rune_arc_active { "激活".to_string() } else { "未激活".to_string() },
                    "持有卢恩",
                    format!("{}", desktop.rune_count),
                ),
            ];
            for (l1, v1, l2, v2) in spec_rows {
                dl.add_rect([inner_x, ly - 2.0], [inner_x + left_w, ly + row_step - 5.0], [0.0, 0.0, 0.0, 0.16])
                    .filled(true)
                    .rounding(2.0)
                    .build();
                draw_shadowed_text(&dl, [inner_x + 4.0 * u, ly], UICOLOR_LABEL_MUTED, l1);
                let [w1, _] = ui.calc_text_size(&v1);
                draw_shadowed_text(&dl, [inner_x + col_w - w1 - 2.0 * u, ly], UICOLOR_IVORY_VAL, &v1);

                draw_shadowed_text(&dl, [col2_x + 2.0 * u, ly], UICOLOR_LABEL_MUTED, l2);
                let [w2, _] = ui.calc_text_size(&v2);
                draw_shadowed_text(&dl, [col2_x + col_w - w2 - 2.0 * u, ly], UICOLOR_IVORY_VAL, &v2);
                ly += row_step;
            }

            // Bottom subtle read-only safety footer on left pane
            let ro_y = inner_y + inner_h - (22.0 * u).round();
            draw_shadowed_text(
                &dl,
                [inner_x + 2.0 * u, ro_y],
                [0.72, 0.68, 0.56, 0.88],
                "只读视图 · 换装请按 Esc 打开法环装备栏",
            );

            // ===================================================================
            // RIGHT PANE: `character.uld` Paper-Doll (Header + Left 6 | Preview | Right 6)
            // ===================================================================
            let hdr_h = (52.0 * u).round();
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                HudSprite::WindowSubPanelBg,
                [right_x, inner_y],
                [right_x + right_w, inner_y + hdr_h],
                [1.0, 1.0, 1.0, 0.90],
            );
            let j_sz = (36.0 * u).round();
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                job_icon_sprite(active_job),
                [right_x + 10.0 * u, inner_y + (hdr_h - j_sz) * 0.5],
                [right_x + 10.0 * u + j_sz, inner_y + (hdr_h + j_sz) * 0.5],
                [1.0, 1.0, 1.0, 1.0],
            );
            let name_x = right_x + 10.0 * u + j_sz + 10.0 * u;
            draw_glow_text(
                &dl,
                [name_x, inner_y + 7.0 * u],
                UICOLOR_GOLD_NAME,
                [0.18, 0.09, 0.03, 0.92],
                1.1,
                &desktop.character_name,
            );
            let sub_line = format!("{}  Lv.{}", active_job.label(), desktop.rune_level);
            draw_shadowed_text(&dl, [name_x, inner_y + 27.0 * u], UICOLOR_IVORY_VAL, &sub_line);

            // Paper-doll 6+6 equipment columns + center `WindowPreviewFrame`
            let doll_y = inner_y + hdr_h + (12.0 * u).round();
            let slot_sz = (44.0 * u).round().clamp(34.0, 68.0);
            let slot_gap = (6.0 * u).round().max(4.0);
            let left_col_x = right_x + (4.0 * u).round();
            let right_col_x = right_x + right_w - slot_sz - (4.0 * u).round();
            let preview_x0 = left_col_x + slot_sz + (10.0 * u).round();
            let preview_x1 = (right_col_x - (10.0 * u).round()).max(preview_x0 + 40.0);
            let doll_h = slot_sz * 6.0 + slot_gap * 5.0;

            // Center `WindowPreviewFrame` (`character.uld`)
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                HudSprite::WindowPreviewFrame,
                [preview_x0, doll_y],
                [preview_x1, doll_y + doll_h],
                [1.0, 1.0, 1.0, 0.94],
            );

            let empty_fallback = EquippedGearSlot {
                slot_label_cn: "空槽",
                param_id: 0,
                name_cn: "未装备".to_string(),
                upgrade_level: 0,
                attack_rating: 0,
                is_equipped: false,
                is_active: false,
            };
            let g_rw = |i: usize| desktop.gear.right_weapons.get(i).unwrap_or(&empty_fallback);
            let g_lw = |i: usize| desktop.gear.left_weapons.get(i).unwrap_or(&empty_fallback);
            let g_ar = |i: usize| desktop.gear.armor.get(i).unwrap_or(&empty_fallback);
            let g_tl = |i: usize| desktop.gear.talismans.get(i).unwrap_or(&empty_fallback);

            let left_slots: [(&EquippedGearSlot, HudSprite); 6] = [
                (g_rw(0), HudSprite::CharSlotSilWeapon),
                (g_ar(0), HudSprite::CharSlotSilHead),
                (g_ar(1), HudSprite::CharSlotSilBody),
                (g_ar(2), HudSprite::CharSlotSilHands),
                (g_ar(3), HudSprite::CharSlotSilLegs),
                (g_rw(1), HudSprite::CharSlotSilWeapon),
            ];
            let right_slots: [(&EquippedGearSlot, HudSprite); 6] = [
                (g_lw(0), HudSprite::CharSlotSilOffhand),
                (g_tl(0), HudSprite::CharSlotSilRing),
                (g_tl(1), HudSprite::CharSlotSilRing),
                (g_tl(2), HudSprite::CharSlotSilRing),
                (g_tl(3), HudSprite::CharSlotSilRing),
                (g_lw(1), HudSprite::CharSlotSilSoul),
            ];

            let mut hovered_slot: Option<EquippedGearSlot> = None;
            let mut clicked_guard: Option<(&'static str, String)> = None;

            let mut draw_gear_cell = |sx: f32, sy: f32, slot: &EquippedGearSlot, sil: HudSprite| {
                let p0 = [sx, sy];
                let p1 = [sx + slot_sz, sy + slot_sz];
                let hov = mx >= p0[0] && mx <= p1[0] && my >= p0[1] && my <= p1[1];
                if hov {
                    hovered_slot = Some(slot.clone());
                }

                // 1. Recessed `WindowDragSlot` dark backdrop
                draw_sprite(&dl, tex_id, atlas, HudSprite::WindowDragSlot, p0, p1, [1.0, 1.0, 1.0, 0.94]);

                // 2. Empty silhouette OR equipped item tint + monogram + `+N` badge
                let pad = (4.0 * u).round();
                if slot.is_equipped {
                    let fill_col = if slot.is_active {
                        [0.34, 0.27, 0.14, 0.78]
                    } else {
                        [0.18, 0.21, 0.27, 0.74]
                    };
                    dl.add_rect([p0[0] + pad, p0[1] + pad], [p1[0] - pad, p1[1] - pad], fill_col)
                        .filled(true)
                        .rounding(3.0)
                        .build();
                    // Subtle silhouette watermark behind monogram
                    draw_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sil,
                        [p0[0] + pad, p0[1] + pad],
                        [p1[0] - pad, p1[1] - pad],
                        [0.85, 0.80, 0.68, 0.26],
                    );
                    let glyph = compact_item_glyph(&slot.name_cn);
                    if !glyph.is_empty() {
                        let [gw, gh] = ui.calc_text_size(&glyph);
                        draw_glow_text(
                            &dl,
                            [(sx + (slot_sz - gw) * 0.5).round(), (sy + (slot_sz - gh) * 0.44).round()],
                            if slot.is_active { [1.0, 0.94, 0.68, 1.0] } else { UICOLOR_IVORY_VAL },
                            UICOLOR_STACK_EDGE,
                            1.0,
                            &glyph,
                        );
                    }
                    if slot.upgrade_level > 0 {
                        let upg = format!("+{}", slot.upgrade_level);
                        let [uw, uh] = ui.calc_text_size(&upg);
                        draw_glow_text(
                            &dl,
                            [(p1[0] - uw - 3.0 * u).round(), (p1[1] - uh - 1.0 * u).round()],
                            [0.98, 0.88, 0.46, 1.0],
                            UICOLOR_STACK_EDGE,
                            1.0,
                            &upg,
                        );
                    }
                } else {
                    draw_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sil,
                        [p0[0] + pad, p0[1] + pad],
                        [p1[0] - pad, p1[1] - pad],
                        [0.72, 0.72, 0.76, 0.52],
                    );
                }

                // 3. Authentic `SlotFrame` bronze-gold rim (plus gold glow when active or hovered)
                draw_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    HudSprite::SlotFrame,
                    p0,
                    p1,
                    if hov { [1.0, 0.96, 0.76, 1.0] } else { [1.0, 1.0, 1.0, 0.96] },
                );
                if slot.is_active || hov {
                    let gpad = (2.0 * u).round();
                    draw_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        HudSprite::ProcGlow,
                        [p0[0] - gpad, p0[1] - gpad],
                        [p1[0] + gpad, p1[1] + gpad],
                        if slot.is_active {
                            [1.0, 0.88, 0.44, 0.80]
                        } else {
                            [0.94, 0.90, 0.76, 0.55]
                        },
                    );
                }

                if hov && ui.is_mouse_clicked(MouseButton::Left) {
                    clicked_guard = Some((slot.slot_label_cn, slot.name_cn.clone()));
                }
            };

            for (i, (slot, sil)) in left_slots.into_iter().enumerate() {
                let sy = doll_y + (i as f32) * (slot_sz + slot_gap);
                draw_gear_cell(left_col_x, sy, slot, sil);
            }
            for (i, (slot, sil)) in right_slots.into_iter().enumerate() {
                let sy = doll_y + (i as f32) * (slot_sz + slot_gap);
                draw_gear_cell(right_col_x, sy, slot, sil);
            }

            // Center `WindowPreviewFrame` showcase contents (Job Emblem + Active Main-Hand / Hovered Gear)
            let pcx = (preview_x0 + preview_x1) * 0.5;
            let emblem_sz = (64.0 * u).round().min((preview_x1 - preview_x0) * 0.60);
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                job_icon_sprite(active_job),
                [pcx - emblem_sz * 0.5, doll_y + 26.0 * u],
                [pcx + emblem_sz * 0.5, doll_y + 26.0 * u + emblem_sz],
                [1.0, 1.0, 1.0, 0.92],
            );

            let inspect_slot = hovered_slot.as_ref().or_else(|| {
                desktop
                    .gear
                    .right_weapons
                    .iter()
                    .find(|w| w.is_active)
                    .or_else(|| desktop.gear.right_weapons.first())
            });
            if let Some(sp) = inspect_slot {
                let mut iy = doll_y + 38.0 * u + emblem_sz;
                let [sw, _] = ui.calc_text_size(sp.slot_label_cn);
                draw_shadowed_text(&dl, [(pcx - sw * 0.5).round(), iy], UICOLOR_LABEL_MUTED, sp.slot_label_cn);
                iy += (20.0 * u).round();

                let upg = if sp.upgrade_level > 0 {
                    format!(" +{}", sp.upgrade_level)
                } else {
                    String::new()
                };
                let full_name = format!("{}{upg}", sp.name_cn);
                let [nw, _] = ui.calc_text_size(&full_name);
                draw_glow_text(
                    &dl,
                    [(pcx - nw * 0.5).max(preview_x0 + 6.0 * u).round(), iy],
                    if sp.is_equipped { UICOLOR_GOLD_NAME } else { UICOLOR_LABEL_MUTED },
                    UICOLOR_STACK_EDGE,
                    1.0,
                    &full_name,
                );
                iy += (22.0 * u).round();

                if sp.attack_rating > 0 {
                    let ar_txt = format!("攻击力 AR {}", sp.attack_rating);
                    let [aw, _] = ui.calc_text_size(&ar_txt);
                    draw_shadowed_text(&dl, [(pcx - aw * 0.5).round(), iy], UICOLOR_IVORY_VAL, &ar_txt);
                }
            }

            let hint_txt = "点击装备槽可查看保护提示";
            let [hw, _] = ui.calc_text_size(hint_txt);
            draw_shadowed_text(
                &dl,
                [(pcx - hw * 0.5).max(preview_x0 + 4.0 * u).round(), doll_y + doll_h - 24.0 * u],
                [0.62, 0.60, 0.56, 0.85],
                hint_txt,
            );

            if let Some((slot_lbl, item_name)) = clicked_guard {
                let notice = state.trigger_gear_readonly_guard(slot_lbl, &item_name);
                out.system_log_notices.push(notice);
            }

            ui.set_window_font_scale(1.0);
        });

    if close_clicked {
        state.character_open = false;
    }
}

/// Render 1:1 authentic CN FFXIV `WindowA` + `inventory.uld` + `inventorygrid.uld` (`5x7` = 35 square
/// `SlotFrame` + `WindowDragSlot` cells, `TabButtonA` tabs, white/black-edge stack count, read-only!).
#[allow(clippy::too_many_arguments)]
fn render_inventory_window(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_hd_font: Option<FontId>,
    desktop: &PlayerDesktopSnapshot,
    state: &mut DesktopPanelsState,
    quick_ref_slots: [u32; QUICK_BAR_REF_SLOT_COUNT],
    layout: &HudLayout,
    interactive: bool,
    out: &mut DesktopPanelsOutput,
) {
    const GRID_COLS: usize = 5;
    const GRID_ROWS: usize = 7;
    const GRID_SLOTS: usize = GRID_COLS * GRID_ROWS; // Authentic 35-slot `inventorygrid.uld`

    let base_u = (layout.scale * 1.32).clamp(0.84, 1.50);
    let max_u_w = (layout.viewport_w - 32.0) / 280.0;
    let max_u_h = (layout.viewport_h - 48.0) / 486.0;
    let u = base_u.min(max_u_w).min(max_u_h).max(0.68);
    let cell_sz = (44.0 * u).round().clamp(34.0, 68.0);
    let cell_gap = (4.0 * u).round().max(3.0);
    let grid_w = cell_sz * (GRID_COLS as f32) + cell_gap * ((GRID_COLS - 1) as f32);
    let grid_h = cell_sz * (GRID_ROWS as f32) + cell_gap * ((GRID_ROWS - 1) as f32);
    let win_w = (grid_w + 36.0 * u).round().min(layout.viewport_w - 24.0);
    let win_h = (grid_h + 152.0 * u).round().min(layout.viewport_h - 40.0);

    let init_x = (layout.micro_menu_rect.right() - win_w)
        .clamp(12.0, (layout.viewport_w - win_w - 12.0).max(12.0));
    let init_y = (layout.micro_menu_rect.y - win_h - 14.0)
        .clamp(24.0, (layout.viewport_h - win_h - 24.0).max(24.0));

    let _pad = ui.push_style_var(StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(StyleVar::WindowBorderSize(0.0));

    let mut close_clicked = false;
    ui.window("##ffxiv_windowa_inventory")
        .position([init_x, init_y], Condition::FirstUseEver)
        .size([win_w, win_h], Condition::Always)
        .flags(window_a_flags())
        .build(|| {
            let _hd_font = cjk_hd_font.map(|f| ui.push_font(f));
            let font_scale = if cjk_hd_font.is_some() {
                (0.56 * u).clamp(0.44, 0.84)
            } else {
                (0.94 * u).clamp(0.76, 1.32)
            };
            ui.set_window_font_scale(font_scale);
            if ui.is_window_hovered() {
                out.any_hud_hovered = true;
            }
            let wpos = ui.window_pos();
            let wsize = ui.window_size();
            let dl = ui.get_window_draw_list();
            let [mx, my] = ui.io().mouse_pos;

            close_clicked = draw_window_a_chrome(ui, &dl, tex_id, atlas, wpos, wsize, u, "背包");

            let ix = wpos[0] + (18.0 * u).round();
            let mut cy = wpos[1] + (42.0 * u).round();

            // 1. Authentic `TabButtonA` tabs (`WindowTabActive` / `WindowTabInactive`)
            let tab_w = ((grid_w - 6.0 * u) * 0.5).floor();
            let tab_h = (26.0 * u).round().clamp(20.0, 30.0);
            for (ti, tab) in [
                InventoryFilterTab::EquippedQuickBar,
                InventoryFilterTab::AllConsumables,
            ]
            .into_iter()
            .enumerate()
            {
                let tx = ix + (ti as f32) * (tab_w + 6.0 * u);
                let p0 = [tx, cy];
                let p1 = [tx + tab_w, cy + tab_h];
                let active = state.inventory_tab == tab;
                let hov = mx >= p0[0] && mx <= p1[0] && my >= p0[1] && my <= p1[1];
                let sp = if active {
                    HudSprite::WindowTabActive
                } else {
                    HudSprite::WindowTabInactive
                };
                if let Some(tuv) = atlas.sprite_uv(sp) {
                    draw_three_slice_h(
                        &dl,
                        tex_id,
                        tuv,
                        p0,
                        p1,
                        (10.0 * u).round(),
                        (10.0 * u).round(),
                        if active || hov { [1.0, 1.0, 1.0, 0.98] } else { [0.85, 0.84, 0.82, 0.88] },
                    );
                } else {
                    dl.add_rect(p0, p1, if active { [0.28, 0.24, 0.14, 0.92] } else { [0.14, 0.14, 0.16, 0.85] })
                        .filled(true)
                        .rounding(4.0)
                        .build();
                }
                let lbl = tab.label_cn();
                let [lw, lh] = ui.calc_text_size(lbl);
                draw_shadowed_text(
                    &dl,
                    [(tx + (tab_w - lw) * 0.5).round(), (cy + (tab_h - lh) * 0.5).round()],
                    if active { UICOLOR_IVORY_VAL } else { UICOLOR_LABEL_MUTED },
                    lbl,
                );
                if hov && ui.is_mouse_clicked(MouseButton::Left) {
                    state.inventory_tab = tab;
                }
            }
            cy += tab_h + (8.0 * u).round();

            // 2. Authentic `5x7` (35 slots) `inventorygrid.uld` Square Icon Grid
            let items: Vec<&InventoryConsumableItem> = desktop
                .consumables
                .iter()
                .filter(|it| match state.inventory_tab {
                    InventoryFilterTab::EquippedQuickBar => it.equipped_quick_slot.is_some(),
                    InventoryFilterTab::AllConsumables => true,
                })
                .take(GRID_SLOTS)
                .collect();

            let mut hovered_item: Option<&InventoryConsumableItem> = None;

            for slot_idx in 0..GRID_SLOTS {
                let col = slot_idx % GRID_COLS;
                let row = slot_idx / GRID_COLS;
                let sx = ix + (col as f32) * (cell_sz + cell_gap);
                let sy = cy + (row as f32) * (cell_sz + cell_gap);
                let p0 = [sx, sy];
                let p1 = [sx + cell_sz, sy + cell_sz];
                let hov = mx >= p0[0] && mx <= p1[0] && my >= p0[1] && my <= p1[1];

                // Recessed dark square socket (`WindowDragSlot`)
                draw_sprite(&dl, tex_id, atlas, HudSprite::WindowDragSlot, p0, p1, [1.0, 1.0, 1.0, 0.94]);

                if let Some(it) = items.get(slot_idx).copied() {
                    if hov {
                        hovered_item = Some(it);
                    }
                    let is_bound = quick_ref_slots.contains(&it.param_id);
                    let is_selected = state.selected_inventory_param_id == it.param_id;
                    let pad = (4.0 * u).round();

                    // Item backing tone (emerald-teal for equipped quickbar items, cool charcoal for bag-only)
                    let bg_col = if it.equipped_quick_slot.is_some() {
                        [0.14, 0.25, 0.22, 0.86]
                    } else {
                        [0.17, 0.17, 0.21, 0.78]
                    };
                    dl.add_rect([p0[0] + pad, p0[1] + pad], [p1[0] - pad, p1[1] - pad], bg_col)
                        .filled(true)
                        .rounding(3.0)
                        .build();

                    // Crisp 2-char item monogram centered inside slot
                    let glyph = compact_item_glyph(&it.name_cn);
                    if !glyph.is_empty() {
                        let [gw, gh] = ui.calc_text_size(&glyph);
                        draw_glow_text(
                            &dl,
                            [(sx + (cell_sz - gw) * 0.5).round(), (sy + (cell_sz - gh) * 0.42).round()],
                            if it.equipped_quick_slot.is_some() {
                                [0.96, 0.95, 0.86, 1.0]
                            } else {
                                [0.78, 0.80, 0.84, 0.92]
                            },
                            UICOLOR_STACK_EDGE,
                            1.0,
                            &glyph,
                        );
                    }

                    // Top-left small quick-slot tag (`1..10`) when equipped in native ER quick bar
                    if let Some(er_slot) = it.equipped_quick_slot {
                        let qtag = format!("{}", er_slot + 1);
                        draw_glow_text(
                            &dl,
                            [p0[0] + 4.0 * u, p0[1] + 2.0 * u],
                            [0.64, 0.94, 0.68, 0.96],
                            UICOLOR_STACK_EDGE,
                            1.0,
                            &qtag,
                        );
                    }

                    // Bottom-right stack count (`UIColor[50]` white + `UIColor[51]` black edge)
                    if it.quantity > 0 {
                        let qty = format!("{}", it.quantity);
                        let [qw, qh] = ui.calc_text_size(&qty);
                        draw_glow_text(
                            &dl,
                            [(p1[0] - qw - 3.0 * u).round(), (p1[1] - qh - 1.0 * u).round()],
                            UICOLOR_STACK_FG,
                            UICOLOR_STACK_EDGE,
                            1.0,
                            &qty,
                        );
                    }

                    // Authentic `SlotFrame` bronze rim + gold glow when bound/selected/hovered
                    draw_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        HudSprite::SlotFrame,
                        p0,
                        p1,
                        if hov || is_selected { [1.0, 0.96, 0.76, 1.0] } else { [1.0, 1.0, 1.0, 0.96] },
                    );
                    if is_bound || is_selected || hov {
                        let gpad = (2.0 * u).round();
                        draw_sprite(
                            &dl,
                            tex_id,
                            atlas,
                            HudSprite::ProcGlow,
                            [p0[0] - gpad, p0[1] - gpad],
                            [p1[0] + gpad, p1[1] + gpad],
                            if is_bound {
                                [1.0, 0.86, 0.36, 0.82]
                            } else {
                                [0.92, 0.90, 0.78, 0.56]
                            },
                        );
                    }

                    // Interactions: Drag to right quickbar, Left-click select/use, Right-click select for quick-bind
                    if hov && ui.is_mouse_clicked(MouseButton::Left) {
                        state.selected_inventory_param_id = it.param_id;
                        if let Some(er_slot) = it.equipped_quick_slot {
                            out.trigger_quick_slot = Some(er_slot);
                        } else {
                            let notice = format!(
                                "只读安全保护：「{}」未放入法环原生快捷栏，请按 Esc 在原版装备菜单装入。",
                                it.name_cn
                            );
                            state.show_toast(notice.clone(), 4.0);
                            out.system_log_notices.push(notice);
                        }
                    }
                    if hov && ui.is_mouse_clicked(MouseButton::Right) {
                        state.selected_inventory_param_id = it.param_id;
                    }
                    if interactive
                        && hov
                        && ui.is_mouse_down(MouseButton::Left)
                        && ui.is_mouse_dragging(MouseButton::Left)
                        && state.dragging.is_none()
                    {
                        state.dragging = Some(DraggingConsumable {
                            param_id: it.param_id,
                            name_cn: it.name_cn.clone(),
                            equipped_quick_slot: it.equipped_quick_slot,
                        });
                    }
                } else {
                    draw_sprite(&dl, tex_id, atlas, HudSprite::SlotFrame, p0, p1, [0.76, 0.74, 0.72, 0.78]);
                }
            }

            cy += grid_h + (8.0 * u).round();
            draw_gold_divider(&dl, tex_id, atlas, ix, ix + grid_w, cy, u);
            cy += (7.0 * u).round();

            // 3. Compact safe quick-ref bind / clear strip for top-3 quick-bar slots
            let selected_item = items
                .iter()
                .copied()
                .find(|it| it.param_id == state.selected_inventory_param_id)
                .or_else(|| items.first().copied());

            let btn_h = (20.0 * u).round().clamp(16.0, 24.0);
            let slot_btn_w = ((grid_w - 8.0 * u) / 3.0).floor();
            for ref_idx in 0..QUICK_BAR_REF_SLOT_COUNT {
                let bx = ix + (ref_idx as f32) * (slot_btn_w + 4.0 * u);
                let p0 = [bx, cy];
                let p1 = [bx + slot_btn_w, cy + btn_h];
                let hov = mx >= p0[0] && mx <= p1[0] && my >= p0[1] && my <= p1[1];
                let bound_pid = quick_ref_slots[ref_idx];
                let bg = if bound_pid != 0 {
                    if hov { [0.42, 0.34, 0.16, 0.96] } else { [0.30, 0.24, 0.12, 0.92] }
                } else if hov {
                    [0.24, 0.24, 0.28, 0.92]
                } else {
                    [0.14, 0.14, 0.17, 0.86]
                };
                dl.add_rect(p0, p1, bg).filled(true).rounding(3.0).build();
                dl.add_rect(p0, p1, [0.58, 0.48, 0.30, 0.72]).rounding(3.0).build();
                let lbl = if bound_pid != 0 {
                    format!("槽#{} 已绑", ref_idx + 1)
                } else {
                    format!("绑至 #{}", ref_idx + 1)
                };
                let [lw, lh] = ui.calc_text_size(&lbl);
                draw_shadowed_text(
                    &dl,
                    [(bx + (slot_btn_w - lw) * 0.5).round(), (cy + (btn_h - lh) * 0.5).round()],
                    UICOLOR_IVORY_VAL,
                    &lbl,
                );
                if hov && ui.is_mouse_clicked(MouseButton::Left) {
                    if let Some(it) = selected_item {
                        match state.validate_quick_ref_bind(
                            ref_idx,
                            it.param_id,
                            &it.name_cn,
                            it.equipped_quick_slot,
                        ) {
                            Ok(pid) => {
                                out.bind_quick_ref = Some((ref_idx, pid));
                                out.system_log_notices.push(format!(
                                    "快捷栏上排 #{} 已绑定安全引用：「{}」。",
                                    ref_idx + 1,
                                    it.name_cn
                                ));
                            }
                            Err(notice) => {
                                out.system_log_notices.push(notice);
                            }
                        }
                    }
                } else if hov && ui.is_mouse_clicked(MouseButton::Right) && bound_pid != 0 {
                    out.clear_quick_ref = Some(ref_idx);
                    out.system_log_notices.push(format!(
                        "已清除右侧快捷栏上排 #{} 自定义引用（恢复自动显示）。",
                        ref_idx + 1
                    ));
                }
            }
            cy += btn_h + (7.0 * u).round();

            // 4. Bottom FFXIV Inventory Footer (Runes / Gil counter left, Occupancy `N/35` right)
            let rune_txt = format!("卢恩  {}", desktop.rune_count);
            draw_shadowed_text(&dl, [ix + 2.0 * u, cy], UICOLOR_GOLD_NAME, &rune_txt);
            let occ_txt = format!("{}/{}", items.len(), GRID_SLOTS);
            let [ow, _] = ui.calc_text_size(&occ_txt);
            draw_shadowed_text(&dl, [ix + grid_w - ow - 2.0 * u, cy], UICOLOR_LABEL_MUTED, &occ_txt);

            // Hover FFXIV dark tooltip for hovered grid cell
            if let Some(it) = hovered_item {
                let fg = ui.get_foreground_draw_list();
                let l1 = format!("{}  x{}", it.name_cn, it.quantity);
                let l2 = match it.equipped_quick_slot {
                    Some(s) => format!("原生快捷栏 #{} · 左键使用 / 拖至快捷栏上排", s + 1),
                    None => "背包只读 · 按 Esc 在原版装备栏装入快捷栏".to_string(),
                };
                let [w1, h1] = ui.calc_text_size(&l1);
                let [w2, h2] = ui.calc_text_size(&l2);
                let tw = w1.max(w2) + 16.0;
                let th = h1 + h2 + 14.0;
                let tx = (mx - tw - 12.0).max(8.0);
                let ty = (my - th * 0.5).clamp(8.0, (layout.viewport_h - th - 8.0).max(8.0));
                fg.add_rect([tx, ty], [tx + tw, ty + th], [0.06, 0.06, 0.08, 0.94])
                    .filled(true)
                    .rounding(4.0)
                    .build();
                fg.add_rect([tx, ty], [tx + tw, ty + th], [0.64, 0.54, 0.34, 0.88])
                    .rounding(4.0)
                    .build();
                draw_glow_text(&fg, [tx + 8.0, ty + 5.0], UICOLOR_GOLD_NAME, UICOLOR_STACK_EDGE, 1.0, &l1);
                draw_shadowed_text(&fg, [tx + 8.0, ty + 8.0 + h1], UICOLOR_IVORY_VAL, &l2);
            }

            ui.set_window_font_scale(1.0);
        });

    if close_clicked {
        state.inventory_open = false;
    }
}

fn render_desktop_toast(ui: &Ui, layout: &HudLayout, message: &str, remaining_secs: f32) {
    let alpha = (remaining_secs / 0.5).clamp(0.0, 1.0);
    let fg = ui.get_foreground_draw_list();
    let [tw, th] = ui.calc_text_size(message);
    let pad_x = 16.0;
    let pad_y = 8.0;
    let bw = (tw + pad_x * 2.0).min(layout.viewport_w - 32.0);
    let bh = th + pad_y * 2.0;
    let bx0 = ((layout.viewport_w - bw) * 0.5).round();
    let by0 = (layout.target_cast_bar_rect.bottom() + 18.0).clamp(96.0, layout.viewport_h * 0.35);

    fg.add_rect([bx0, by0], [bx0 + bw, by0 + bh], [0.07, 0.06, 0.09, 0.88 * alpha])
        .filled(true)
        .rounding(6.0)
        .build();
    fg.add_rect([bx0, by0], [bx0 + bw, by0 + bh], [0.88, 0.72, 0.36, 0.90 * alpha])
        .rounding(6.0)
        .thickness(1.3)
        .build();
    draw_shadowed_text(
        &fg,
        [bx0 + pad_x, by0 + pad_y],
        [1.0, 0.94, 0.74, alpha],
        message,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_panels_readonly_guard_and_quick_ref_validation_never_mutate_unequipped() {
        let mut st = DesktopPanelsState::new();
        assert!(st.active_toast().is_none());

        // Unequipped item -> rejected with friendly Esc guide & toast
        let err = st
            .validate_quick_ref_bind(0, 2000, "沸煮螃蟹", None)
            .expect_err("unequipped item must be blocked by read-only guard");
        assert!(err.contains("Esc") && err.contains("沸煮螃蟹"));
        assert!(st.active_toast().is_some());

        // Equipped item -> safe reference param_id accepted
        let ok = st
            .validate_quick_ref_bind(1, 2000, "沸煮螃蟹", Some(4))
            .expect("equipped item should bind safely");
        assert_eq!(ok, 2000);

        // Gear click -> friendly read-only guard toast
        let g = st.trigger_gear_readonly_guard("右手 1", "打刀");
        assert!(g.contains("只读") && g.contains("Esc") && g.contains("打刀"));

        // Toast decays cleanly to None
        for _ in 0..40 {
            st.tick(0.2);
        }
        assert!(st.active_toast().is_none());
    }
}
