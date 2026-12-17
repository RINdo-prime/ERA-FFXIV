//! Authentic 1:1 `.uld` Top-Left FFXIV Party List (`partylist.uld`, `W08a` Round 2).
//!
//! Strictly 100% reverse-engineered from local CN FFXIV `ui/uld/partylist.uld` (`WDHD` + `COHD Comp[1006]`)
//! and `UIColor.exd`, powered exclusively by sprites in the SINGLE static `PackedHudAtlas` (`hud_uploads == 1`):
//! - Borderless translucent `PartyRowBg` soft fade (NO box border, NO artificial `"小队 · 单人"` banner)
//! - `Comp[1006]` compact `40px` SD row pitch:
//!   - Left: member index (`1`, `2`...) in `UIColor[1]` + `UIColor[36]` icy-blue outline, `32x32` HD Job Icon,
//!     and miniature aggro gauge (`PartyAggroTrack` + `PartyGaugeFill`) tucked beneath the icon
//!   - Right top: `Lv` (`UIColor[23]` gold edge) + Character Name (`UIColor[1]` `#ffffff` with signature FFXIV
//!     icy-blue `UIColor[36]` `#316186` outline!)
//!   - Right bottom: **side-by-side** slim luminous icy-blue HP (`Comp[1004]`) & MP (`Comp[1005]`) gauges
//!     layered `PartyGaugeFrame` (`#165a86`) -> `PartyGaugeGlow` (`#c7eafc`) -> `PartyGaugeFill` (`#ffffff` core)
//!     with right-aligned current values overlapping the lower edge in `UIColor[1]` + `UIColor[36]` edge!
//!   - Hover/self emphasis: `PartyTargetSide` + subtle `PartyTargetGlow`.

use imgui::{Condition, DrawListMut, FontId, TextureId, Ui, WindowFlags};
use parking_lot::Mutex;

use crate::combat::party::{
    field_snapshot, in_field, party_snapshot, shield_snapshot, PartyMemberSnapshot, PartyTarget,
    PARTY_SIZE,
};
use crate::combat::shield_pool::ShieldSnapshot;
use crate::combat::target::TargetHandleKey;
use crate::desktop_data::{PartyAllySnapshot, PlayerDesktopSnapshot};
use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::layout::HudLayout;
use crate::hud::player_param_bar::compute_shield_bar_fractions;
use crate::hud::{draw_glow_text, draw_three_slice_h};
use crate::input_mode::ControlMode;
use crate::plugin::JobId;

/// Maximum ally rows rendered below the player row in the Party List.
pub const MAX_VISIBLE_PARTY_ALLIES: usize = 4;

/// Active explicit friendly selection (player self or a living party ally).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectedPartyMember {
    PlayerSelf,
    Ally(TargetHandleKey),
}

#[derive(Default)]
struct PartySelection(Option<SelectedPartyMember>);

impl PartySelection {
    #[cfg(test)]
    fn select(&mut self, member: Option<PartyMemberSnapshot>) {
        if let Some(member) = member.filter(|m| m.is_alive()) {
            self.0 = Some(if member.is_player {
                SelectedPartyMember::PlayerSelf
            } else {
                SelectedPartyMember::Ally(member.target.handle)
            });
        }
    }

    fn set_target(&mut self, target: PartyTarget, roster: &[Option<PartyMemberSnapshot>; PARTY_SIZE]) {
        if roster[0].is_some_and(|p| p.target == target && p.is_alive()) {
            self.0 = Some(SelectedPartyMember::PlayerSelf);
        } else if target.handle.is_valid() {
            self.0 = Some(SelectedPartyMember::Ally(target.handle));
        }
    }

    fn current(
        &mut self,
        roster: &[Option<PartyMemberSnapshot>; PARTY_SIZE],
    ) -> Option<PartyTarget> {
        let sel = self.0?;
        if roster.iter().all(|m| m.is_none()) {
            return None;
        }
        let found = match sel {
            SelectedPartyMember::PlayerSelf => {
                roster[0].filter(|m| m.is_alive()).map(|m| m.target)
            }
            SelectedPartyMember::Ally(handle) => roster
                .iter()
                .flatten()
                .find(|m| !m.is_player && m.target.handle == handle && m.is_alive())
                .map(|m| m.target),
        };
        if found.is_none() {
            self.0 = None;
        }
        found
    }

    fn current_member(&mut self, allies: &[PartyAllySnapshot]) -> Option<SelectedPartyMember> {
        let sel = self.0?;
        match sel {
            SelectedPartyMember::PlayerSelf => Some(SelectedPartyMember::PlayerSelf),
            SelectedPartyMember::Ally(handle) => {
                if allies.iter().any(|a| a.handle == handle && a.is_alive) {
                    Some(SelectedPartyMember::Ally(handle))
                } else {
                    self.0 = None;
                    None
                }
            }
        }
    }

    fn select_slot(
        &mut self,
        slot: usize,
        allies: &[PartyAllySnapshot],
        player_alive: bool,
    ) -> Option<SelectedPartyMember> {
        let next = if slot == 0 {
            player_alive.then_some(SelectedPartyMember::PlayerSelf)
        } else {
            allies
                .get(slot - 1)
                .filter(|a| a.is_alive && a.handle.is_valid())
                .map(|a| SelectedPartyMember::Ally(a.handle))
        }?;
        self.0 = Some(next);
        Some(next)
    }

    #[cfg(test)]
    fn interact(
        &mut self,
        hovered: bool,
        clicked: bool,
        member: Option<PartyMemberSnapshot>,
        roster: &[Option<PartyMemberSnapshot>; PARTY_SIZE],
    ) -> bool {
        if hovered && clicked {
            self.select(member);
        }
        let selected = self.current(roster);
        member.is_some_and(|m| selected == Some(m.target))
    }
}

static HEAL_TARGET: Mutex<PartySelection> = Mutex::new(PartySelection(None));

pub fn selected_heal_target() -> Option<PartyTarget> {
    HEAL_TARGET.lock().current(&party_snapshot())
}

pub fn set_selected_heal_target(target: PartyTarget) {
    let roster = party_snapshot();
    HEAL_TARGET.lock().set_target(target, &roster);
}

pub fn selected_party_member(allies: &[PartyAllySnapshot]) -> Option<SelectedPartyMember> {
    HEAL_TARGET.lock().current_member(allies)
}

pub fn set_selected_party_member(member: Option<SelectedPartyMember>) {
    HEAL_TARGET.lock().0 = member;
}

pub fn select_party_slot(
    slot: usize,
    allies: &[PartyAllySnapshot],
    player_alive: bool,
) -> Option<SelectedPartyMember> {
    HEAL_TARGET.lock().select_slot(slot, allies, player_alive)
}

pub fn clear_heal_target() {
    HEAL_TARGET.lock().0 = None;
}

fn handle_row_selection(
    interactive: bool,
    hovered: bool,
    clicked: bool,
    row_member: SelectedPartyMember,
    row_alive: bool,
    allies: &[PartyAllySnapshot],
) -> bool {
    let mut guard = HEAL_TARGET.lock();
    if interactive && hovered && clicked && row_alive {
        guard.0 = Some(row_member);
    }
    guard.current_member(allies) == Some(row_member)
}

#[cfg(test)]
mod targeting_tests {
    use super::*;
    use crate::combat::party::test_member;

    #[test]
    fn mmo_row_click_selects_and_switches_with_death_and_despawn_fallback() {
        let mut selection = PartySelection::default();
        let player = test_member(0, 900, 1000);
        let ally = test_member(1, 600, 1000);
        let dead = test_member(2, 0, 1000);
        let mut roster = [Some(player), Some(ally), Some(dead), None, None];
        assert!(!selection.interact(false, true, Some(ally), &roster));
        assert!(!selection.interact(true, false, Some(ally), &roster));
        assert!(selection.interact(true, true, Some(ally), &roster));
        assert!(!selection.interact(true, true, Some(dead), &roster));
        assert_eq!(selection.current(&roster), Some(ally.target));
        assert!(selection.interact(true, true, Some(player), &roster));
        assert!(selection.interact(true, true, Some(ally), &roster));
        roster[1].as_mut().unwrap().hp = 0;
        assert_eq!(selection.current(&roster), None);
        roster[1] = Some(ally);
        assert!(selection.interact(true, true, Some(ally), &roster));
        roster[1] = None;
        assert_eq!(selection.current(&roster), None);
    }

    #[test]
    fn party_status_sprites_include_scholar_shields_and_buffs() {
        let mut member = test_member(1, 800, 1000);
        member.galvanize_remaining_secs = 28.0;
        member.catalyze_remaining_secs = 28.0;
        member.excogitation_remaining_secs = 40.0;
        member.mitigation_remaining_secs = 18.0;
        let sprites = active_party_status_sprites(member);
        assert!(sprites.contains(&HudSprite::Custom(297)));
        assert!(sprites.contains(&HudSprite::Custom(1918)));
        assert!(sprites.contains(&HudSprite::Custom(1220)));
        assert!(sprites.contains(&HudSprite::Custom(2711)));
    }

    #[test]
    fn party_status_sprites_include_dark_knight_tbn_and_mitigations() {
        let mut member = test_member(1, 800, 1000);
        member.blackest_night_remaining_secs = 6.5;
        member.oblation_remaining_secs = 9.0;
        member.dark_missionary_remaining_secs = 14.0;
        let sprites = active_party_status_sprites(member);
        assert!(sprites.contains(&HudSprite::Custom(1178)));
        assert!(sprites.contains(&HudSprite::Custom(2682)));
        assert!(sprites.contains(&HudSprite::Custom(1894)));
    }

    #[test]
    fn party_slot_f1_to_f5_selection_clear_and_despawn_cleanup() {
        let mk_ally = |id: u32, alive: bool| PartyAllySnapshot {
            handle: TargetHandleKey {
                selector_raw: id,
                block_id_raw: 1,
            },
            npc_id: id as i32,
            display_name: format!("友灵{id}"),
            hp: if alive { 1600 } else { 0 },
            max_hp: 1600,
            is_alive: alive,
            is_spirit_ash: true,
            world_pos: glam::Vec3::new(0.0, 0.0, -3.0),
            forward: glam::Vec3::NEG_Z,
            hit_radius: 0.45,
            hit_height: 1.8,
            distance_m: 3.0,
        };
        let mut sel = PartySelection::default();
        let a1 = mk_ally(0x2001, true);
        let a2_dead = mk_ally(0x2002, false);
        let allies = vec![a1.clone(), a2_dead];

        // F1 (slot 0) selects PlayerSelf; F2 (slot 1) selects Ally 1; F3 (dead) & F4 (empty) are no-ops
        assert_eq!(sel.select_slot(0, &allies, true), Some(SelectedPartyMember::PlayerSelf));
        assert_eq!(sel.current_member(&allies), Some(SelectedPartyMember::PlayerSelf));
        assert_eq!(sel.select_slot(1, &allies, true), Some(SelectedPartyMember::Ally(a1.handle)));
        assert_eq!(sel.select_slot(2, &allies, true), None);
        assert_eq!(sel.select_slot(3, &allies, true), None);
        assert_eq!(sel.current_member(&allies), Some(SelectedPartyMember::Ally(a1.handle)));

        // Ally death or despawn automatically clears stale selection
        let mut dead_a1 = a1.clone();
        dead_a1.hp = 0;
        dead_a1.is_alive = false;
        assert_eq!(sel.current_member(&[dead_a1]), None);
        assert_eq!(sel.select_slot(1, &[a1.clone()], true), Some(SelectedPartyMember::Ally(a1.handle)));
        assert_eq!(sel.current_member(&[]), None);
    }
}

fn find_ally(
    roster: &[Option<PartyMemberSnapshot>; PARTY_SIZE],
    handle: TargetHandleKey,
) -> Option<PartyMemberSnapshot> {
    roster
        .iter()
        .skip(1)
        .flatten()
        .find(|m| m.target.handle == handle)
        .copied()
}

/// Verified `UIColor.exd` colors for `partylist.uld`.
const UICOLOR_WHITE_FG: [f32; 4] = [1.0, 1.0, 1.0, 1.0]; // UIColor[1] #ffffff
const UICOLOR_GOLD_EDGE: [f32; 4] = [0.616, 0.514, 0.357, 0.96]; // UIColor[23] #9d835b
const UICOLOR_PARTY_BLUE_EDGE: [f32; 4] = [0.192, 0.380, 0.525, 0.96]; // UIColor[36] #316186
const UICOLOR_GOLD_ACCENT: [f32; 4] = [0.847, 0.733, 0.490, 0.95]; // UIColor[22] #d8bb7d
const PARTY_HP_CRITICAL_CORE: [f32; 4] = [1.0, 0.72, 0.72, 1.0];
const PARTY_HP_CRITICAL_GLOW: [f32; 4] = [0.95, 0.24, 0.22, 0.92];

fn party_window_flags(interactive: bool) -> WindowFlags {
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
fn job_icon_sprite(job: JobId) -> HudSprite {
    match job {
        JobId::Samurai => HudSprite::JobIconSamurai,
        JobId::RedMage => HudSprite::JobIconRedMage,
        JobId::Scholar => HudSprite::JobIconScholar,
        JobId::DarkKnight => HudSprite::JobIconDarkKnight,
        JobId::VanillaFallback => HudSprite::JobIconAlly,
    }
}

/// Collect active party-member status icons (`Status.exd` IDs mapped to `HudSprite::Custom(id)`)
/// directly from `PartyMemberSnapshot` + active field aura, keeping `hud_uploads == 1`.
pub fn active_party_status_sprites(member: PartyMemberSnapshot) -> Vec<HudSprite> {
    let mut out = Vec::with_capacity(7);
    let in_soil = field_snapshot()
        .is_some_and(|field| in_field(member.position, field.position, field.radius));
    let flags = [
        (297u32, member.galvanize_remaining_secs > 0.0),
        (1918u32, member.catalyze_remaining_secs > 0.0),
        (1220u32, member.excogitation_remaining_secs > 0.0),
        (2710u32, member.healing_received_remaining_secs > 0.0),
        (298u32, in_soil),
        (2711u32, member.mitigation_remaining_secs > 0.0),
        (2712u32, member.movement_remaining_secs > 0.0),
        (1178u32, member.blackest_night_remaining_secs > 0.0),
        (2682u32, member.oblation_remaining_secs > 0.0),
        (1894u32, member.dark_missionary_remaining_secs > 0.0),
    ];
    for (status_id, active) in flags {
        if active {
            out.push(HudSprite::Custom(status_id));
        }
    }
    out
}

/// Draw a single authentic `partylist_gaugehp_hr1.tex` slim glowing icy-blue bar (`Comp[1004]` / `Comp[1005]`):
/// `PartyGaugeFrame` (`PL[1][0]` `#165a86` trough) -> `PartyGaugeGlow` (`PL[1][1]` `#c7eafc` luminous rim)
/// -> `PartyGaugeFill` (`PL[1][2]` pure white `#ffffff` core).
#[allow(clippy::too_many_arguments)]
fn draw_native_party_gauge(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    frac: f32,
    shield: Option<(ShieldSnapshot, u32)>,
    critical_low: bool,
    dead: bool,
) {
    let cap = (h * 0.48).round().clamp(4.0, 10.0);
    // 1. Recessed deep icy-blue frame/trough (`PL[1][0]`)
    if let Some(frame_uv) = atlas.sprite_uv(HudSprite::PartyGaugeFrame) {
        let frame_tint = if dead {
            [0.55, 0.55, 0.60, 0.65]
        } else {
            [1.0, 1.0, 1.0, 0.95]
        };
        draw_three_slice_h(
            dl,
            tex_id,
            frame_uv,
            [x, y],
            [x + w, y + h],
            cap,
            cap,
            frame_tint,
        );
    } else {
        dl.add_rect([x, y], [x + w, y + h], [0.09, 0.35, 0.53, 0.85])
            .filled(true)
            .rounding(2.0)
            .build();
    }

    let f = frac.clamp(0.0, 1.0);
    if dead || f <= 0.002 {
        return;
    }

    // Inner gauge track inside the 32px-tall native `PartyList_GaugeHP` sprite (vertical glow halo + 4px core)
    let pad_x = (h * 0.24).round().max(2.0);
    let inner_w = (w - pad_x * 2.0).max(1.0);
    let fill_w = (inner_w * f).max(2.0);
    let gx0 = x + pad_x;
    let gx1 = gx0 + fill_w;

    // 2. Signature FFXIV icy-blue outer glow (`PL[1][1]`) clipped to active fill width
    if let Some(glow_uv) = atlas.sprite_uv(HudSprite::PartyGaugeGlow) {
        let glow_tint = if critical_low {
            PARTY_HP_CRITICAL_GLOW
        } else {
            [0.82, 0.95, 1.0, 0.94]
        };
        let glow_cap = (cap * 0.65).min(fill_w * 0.45);
        draw_three_slice_h(
            dl,
            tex_id,
            glow_uv,
            [gx0 - 1.5, y],
            [gx1 + 1.5, y + h],
            glow_cap,
            glow_cap,
            glow_tint,
        );
    }

    // 3. Crisp luminous white inner fill bar (`PL[1][2]`)
    let core_h = (h * 0.30).clamp(2.5, 5.0);
    let cy0 = (y + (h - core_h) * 0.5).round();
    let cy1 = cy0 + core_h;
    let core_tint = if critical_low {
        PARTY_HP_CRITICAL_CORE
    } else {
        [1.0, 1.0, 1.0, 0.98]
    };
    if let Some(fill_uv) = atlas.sprite_uv(HudSprite::PartyGaugeFill) {
        dl.add_image(tex_id, [gx0, cy0], [gx1, cy1])
            .uv_min(fill_uv.uv0)
            .uv_max(fill_uv.uv1)
            .col(core_tint)
            .build();
    } else {
        dl.add_rect([gx0, cy0], [gx1, cy1], core_tint)
            .filled(true)
            .build();
    }

    // 4. Authentic `partylist.uld Comp[1001]` bright-yellow barrier overlay (`Galvanize` + `Catalyze`)
    if let Some((sh, max_hp)) = shield.filter(|(s, _)| !dead && s.total_shield > 0) {
        let sf = compute_shield_bar_fractions(sh, max_hp);
        let sx_total = gx0 + (inner_w * sf.total_end).max(2.5);
        if let Some(glow_uv) = atlas.sprite_uv(HudSprite::PartyGaugeGlow) {
            let glow_w = (sx_total - gx0).max(2.0);
            let glow_cap = (cap * 0.65).min(glow_w * 0.45);
            draw_three_slice_h(
                dl,
                tex_id,
                glow_uv,
                [gx0 - 1.5, y],
                [sx_total + 1.5, y + h],
                glow_cap,
                glow_cap,
                if sf.has_catalyze || sf.overflow {
                    [1.0, 0.78, 0.16, 0.96]
                } else {
                    [1.0, 0.90, 0.30, 0.92]
                },
            );
        }
        let s_cy0 = (cy0 - 0.5).max(y);
        let s_cy1 = (cy1 + 0.5).min(y + h);
        if sf.base_end > 0.002 {
            let sx_base = gx0 + (inner_w * sf.base_end).max(2.5);
            dl.add_rect([gx0, s_cy0], [sx_base, s_cy1], [1.0, 0.93, 0.36, 0.98])
                .filled(true)
                .build();
        }
        if sf.total_end > sf.base_end + 0.002 {
            let cx0 = gx0 + inner_w * sf.base_end;
            dl.add_rect([cx0, s_cy0], [sx_total, s_cy1], [1.0, 0.72, 0.14, 1.0])
                .filled(true)
                .build();
            if sf.base_end > 0.002 {
                dl.add_line([cx0, s_cy0], [cx0, s_cy1], [1.0, 1.0, 0.85, 0.95])
                    .thickness(1.4)
                    .build();
            }
        }
    }
}

/// Draw the miniature aggro bar (`N[7..9]`, `38x16` SD) tucked underneath the member's Job Icon.
#[allow(clippy::too_many_arguments)]
fn draw_aggro_mini_bar(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    aggro_frac: f32,
    is_top_enmity: bool,
) {
    if let Some(tr_uv) = atlas.sprite_uv(HudSprite::PartyAggroTrack) {
        dl.add_image(tex_id, [x, y], [x + w, y + h])
            .uv_min(tr_uv.uv0)
            .uv_max(tr_uv.uv1)
            .col([1.0, 1.0, 1.0, 0.78])
            .build();
    }
    let f = aggro_frac.clamp(0.0, 1.0);
    if f > 0.01 {
        let pad_x = (w * 0.14).max(2.0);
        let core_h = (h * 0.24).clamp(1.8, 3.0);
        let cy = y + (h - core_h) * 0.5;
        let col = if is_top_enmity {
            [1.0, 0.86, 0.42, 0.95]
        } else {
            [0.88, 0.95, 1.0, 0.88]
        };
        dl.add_rect(
            [x + pad_x, cy],
            [x + pad_x + (w - pad_x * 2.0) * f, cy + core_h],
            col,
        )
        .filled(true)
        .build();
    }
}

/// Render the top-left 1:1 authentic CN FFXIV `partylist.uld` directly beneath `LimitBreakBar`.
/// Returns `true` when hovered in MMO mode so clicks never pass through to world combat.
#[allow(clippy::too_many_arguments)]
pub fn render_party_list(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_hd_font: Option<FontId>,
    active_job: JobId,
    desktop: &PlayerDesktopSnapshot,
    layout: &HudLayout,
    mode: ControlMode,
) -> bool {
    if !desktop.valid {
        return false;
    }

    let r = layout.party_list_rect;
    let interactive = mode == ControlMode::Mmo;
    let roster = party_snapshot();
    let visible_allies = desktop.allies.len().min(MAX_VISIBLE_PARTY_ALLIES);
    let row_count = 1 + visible_allies;

    // Uniform scale anchored to native `partylist.uld` (`Comp[1006]` width ~292 SD, pitch `42px` SD).
    let u = (r.w / 292.0).clamp(0.72, 1.68);
    let header_h = if visible_allies > 0 {
        (17.0 * u).round()
    } else {
        (4.0 * u).round()
    };
    let row_h = (42.0 * u).round().clamp(30.0, 74.0);
    let row_gap = (2.0 * u).round().max(1.0);
    let needed_h = (header_h + (row_count as f32) * (row_h + row_gap) + 8.0 * u).min(r.h);
    let mut hovered = false;

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_party_list")
        .position(r.pos(), Condition::Always)
        .size([r.w, needed_h], Condition::Always)
        .flags(party_window_flags(interactive))
        .build(|| {
            let _hd_font = cjk_hd_font.map(|f| ui.push_font(f));
            let font_scale = if cjk_hd_font.is_some() {
                (0.54 * u).clamp(0.42, 0.96)
            } else {
                (0.92 * u).clamp(0.76, 1.48)
            };
            ui.set_window_font_scale(font_scale);
            if interactive && ui.is_window_hovered() {
                hovered = true;
            }
            let dl = ui.get_window_draw_list();
            let [mx, my] = ui.io().mouse_pos;
            let clicked = interactive
                && ui.is_window_hovered()
                && ui.is_mouse_clicked(imgui::MouseButton::Left);
            let glow_r = (1.15 * u).clamp(1.0, 1.65);

            // Soft borderless `PartyRowBg` backdrop spanning the entire list (exact `partylist.uld N[20]`)
            if let Some(bg_uv) = atlas.sprite_uv(HudSprite::PartyRowBg) {
                dl.add_image(tex_id, [r.x, r.y], [r.right(), r.y + needed_h])
                    .uv_min(bg_uv.uv0)
                    .uv_max(bg_uv.uv1)
                    .col([1.0, 1.0, 1.0, 0.56])
                    .build();
            }

            // Borderless `N[6]` header (`小队`) shown only when summons/allies are present
            if visible_allies > 0 {
                draw_glow_text(
                    &dl,
                    [r.x + (6.0 * u).round(), r.y],
                    UICOLOR_WHITE_FG,
                    UICOLOR_GOLD_EDGE,
                    glow_r,
                    "小队",
                );
            }

            let row_context = PartyRowDraw {
                ui,
                dl: &dl,
                tex_id,
                atlas,
                r,
                u,
                glow_r,
            };
            let y = r.y + header_h;
            let row_hovered = |row_y: f32| {
                interactive
                    && ui.is_window_hovered()
                    && mx >= r.x
                    && mx <= r.right()
                    && my >= row_y
                    && my < row_y + row_h
            };
            let player_hovered = row_hovered(y);
            let selected = handle_row_selection(
                interactive,
                player_hovered,
                clicked,
                SelectedPartyMember::PlayerSelf,
                desktop.hp > 0,
                &desktop.allies,
            );
            row_context.highlight(y, row_h, player_hovered, selected);
            draw_player_row(&row_context, y, active_job, desktop, roster[0]);

            for (index, ally) in desktop
                .allies
                .iter()
                .take(MAX_VISIBLE_PARTY_ALLIES)
                .enumerate()
            {
                let row_y = y + (index + 1) as f32 * (row_h + row_gap);
                if row_y + row_h > r.bottom() + 2.0 {
                    break;
                }
                let ally_hovered = row_hovered(row_y);
                let member = find_ally(&roster, ally.handle);
                let selected = handle_row_selection(
                    interactive,
                    ally_hovered,
                    clicked,
                    SelectedPartyMember::Ally(ally.handle),
                    ally.is_alive,
                    &desktop.allies,
                );
                row_context.highlight(row_y, row_h, ally_hovered, selected);
                draw_ally_row(&row_context, row_y, index, ally, member);
            }

            ui.set_window_font_scale(1.0);
        });

    hovered
}

struct PartyRowDraw<'a, 'ui> {
    ui: &'ui Ui,
    dl: &'a DrawListMut<'ui>,
    tex_id: TextureId,
    atlas: &'a PackedHudAtlas,
    r: crate::hud::layout::Rect,
    u: f32,
    glow_r: f32,
}

impl PartyRowDraw<'_, '_> {
    fn highlight(&self, y: f32, height: f32, hovered: bool, selected: bool) {
        if !hovered && !selected {
            return;
        }
        let Self {
            dl,
            tex_id,
            atlas,
            r,
            u,
            ..
        } = *self;
        if let Some(uv) = atlas.sprite_uv(HudSprite::PartyTargetGlow) {
            dl.add_image(tex_id, [r.x, y], [r.right(), y + height])
                .uv_min(uv.uv0)
                .uv_max(uv.uv1)
                .col([0.80, 0.92, 1.0, if selected { 0.48 } else { 0.24 }])
                .build();
        }
        if let Some(uv) = atlas.sprite_uv(HudSprite::PartyTargetSide) {
            dl.add_image(
                tex_id,
                [r.x, y + 2.0 * u],
                [r.x + 12.0 * u, y + height - 2.0 * u],
            )
            .uv_min(uv.uv0)
            .uv_max(uv.uv1)
            .col([1.0, 1.0, 1.0, 0.95])
            .build();
        }
        if selected {
            dl.add_rect([r.x + 1.0, y + 1.0], [r.right() - 1.0, y + height - 1.0], [0.95, 0.92, 0.56, 0.92])
                .thickness((1.8 * u).clamp(1.2, 2.5))
                .rounding(3.0 * u)
                .build();
        }
    }

    fn draw_member_statuses(&self, right_edge: f32, top_y: f32, member: Option<PartyMemberSnapshot>) {
        let Some(member) = member.filter(|m| m.is_alive()) else {
            return;
        };
        let sprites = active_party_status_sprites(member);
        if sprites.is_empty() {
            return;
        }
        let icon_w = (13.0 * self.u).round().clamp(10.0, 22.0);
        let icon_h = (16.0 * self.u).round().clamp(12.0, 26.0);
        let gap = (2.0 * self.u).round().max(1.0);
        let shown = sprites.len().min(6);
        let total_w = (shown as f32) * icon_w + ((shown.saturating_sub(1)) as f32) * gap;
        let start_x = (right_edge - total_w).round();
        for (i, sp) in sprites.into_iter().take(shown).enumerate() {
            let ix = start_x + (i as f32) * (icon_w + gap);
            if let Some(uv) = self.atlas.sprite_uv(sp) {
                self.dl
                    .add_image(self.tex_id, [ix, top_y], [ix + icon_w, top_y + icon_h])
                    .uv_min(uv.uv0)
                    .uv_max(uv.uv1)
                    .col([1.0, 1.0, 1.0, 1.0])
                    .build();
            }
        }
    }
}

fn draw_player_row(
    row: &PartyRowDraw<'_, '_>,
    ry0: f32,
    active_job: JobId,
    desktop: &PlayerDesktopSnapshot,
    member: Option<PartyMemberSnapshot>,
) {
    let PartyRowDraw {
        ui,
        dl,
        tex_id,
        atlas,
        r,
        u,
        glow_r,
    } = *row;
    // Member Index `1` (`N[2]`, `UIColor[1]` + `UIColor[36]` icy-blue outline)
    let idx_x = r.x + (5.0 * u).round();
    let icon_sz = (30.0 * u).round().clamp(22.0, 52.0);
    let ix = idx_x + (11.0 * u).round();
    let iy = ry0 + (2.0 * u).round();
    draw_glow_text(
        dl,
        [idx_x, iy + icon_sz * 0.42],
        UICOLOR_WHITE_FG,
        UICOLOR_PARTY_BLUE_EDGE,
        glow_r,
        "1",
    );

    // `N[11]` 32x32 Job Icon
    if let Some(j_uv) = atlas.sprite_uv(job_icon_sprite(active_job)) {
        dl.add_image(tex_id, [ix, iy], [ix + icon_sz, iy + icon_sz])
            .uv_min(j_uv.uv0)
            .uv_max(j_uv.uv1)
            .col([1.0, 1.0, 1.0, 1.0])
            .build();
    }

    // `N[7..9]` Miniature aggro gauge directly beneath Job Icon
    let aggro_w = icon_sz + 4.0 * u;
    let aggro_h = (11.0 * u).round().clamp(8.0, 14.0);
    draw_aggro_mini_bar(
        dl,
        tex_id,
        atlas,
        ix - 2.0 * u,
        iy + icon_sz - 3.0 * u,
        aggro_w,
        aggro_h,
        if desktop.hp_fraction() < 0.999 {
            1.0
        } else {
            0.35
        },
        desktop.hp_fraction() < 0.999,
    );

    // Right column: `N[14]` Nameplate (`Lv` gold edge + Name icy-blue edge)
    let content_x = ix + icon_sz + (6.0 * u).round();
    let content_w = (r.right() - content_x - 6.0 * u).max(110.0);
    let lv_str = format!("Lv{}", desktop.rune_level);
    let [lv_w, _] = ui.calc_text_size(&lv_str);
    draw_glow_text(
        dl,
        [content_x, ry0 + (1.0 * u).round()],
        UICOLOR_WHITE_FG,
        UICOLOR_GOLD_EDGE,
        glow_r,
        &lv_str,
    );
    draw_glow_text(
        dl,
        [
            content_x + lv_w + (5.0 * u).round(),
            ry0 + (1.0 * u).round(),
        ],
        UICOLOR_WHITE_FG,
        UICOLOR_PARTY_BLUE_EDGE,
        glow_r,
        &desktop.character_name,
    );

    // Optional subtle right-aligned Scadutree / Rune Arc badge
    let badge = if desktop.scadutree_blessing > 0 && desktop.rune_arc_active {
        format!("幽+{} · 弧", desktop.scadutree_blessing)
    } else if desktop.scadutree_blessing > 0 {
        format!("幽影+{}", desktop.scadutree_blessing)
    } else if desktop.rune_arc_active {
        "大卢恩".to_string()
    } else {
        String::new()
    };
    if !badge.is_empty() {
        let [bw, _] = ui.calc_text_size(&badge);
        draw_glow_text(
            dl,
            [
                (r.right() - bw - 6.0 * u).max(content_x + lv_w + 56.0 * u),
                ry0 + (1.0 * u).round(),
            ],
            UICOLOR_GOLD_ACCENT,
            [0.0, 0.0, 0.0, 0.88],
            1.0,
            &badge,
        );
    }

    // Side-by-side authentic FFXIV HP (`Comp[1004]`) & MP (`Comp[1005]`) slim icy-blue bars
    let bar_y = ry0 + (16.0 * u).round();
    let bar_h = (15.0 * u).round().clamp(11.0, 26.0);
    let bar_gap = (7.0 * u).round().max(4.0);
    let hp_bw = ((content_w - bar_gap) * 0.50).floor().max(48.0);
    let mp_bw = (content_w - bar_gap - hp_bw).max(44.0);
    let mp_x = content_x + hp_bw + bar_gap;

    let player_shield = member.and_then(|m| shield_snapshot(m.target));
    draw_native_party_gauge(
        dl,
        tex_id,
        atlas,
        content_x,
        bar_y,
        hp_bw,
        bar_h,
        desktop.hp_fraction(),
        player_shield.map(|s| (s, desktop.max_hp)),
        desktop.hp_fraction() < 0.25,
        desktop.hp == 0,
    );
    draw_native_party_gauge(
        dl,
        tex_id,
        atlas,
        mp_x,
        bar_y,
        mp_bw,
        bar_h,
        desktop.fp_fraction(),
        None,
        false,
        false,
    );
    if badge.is_empty() {
        row.draw_member_statuses(r.right() - 5.0 * u, ry0 + (1.0 * u).round(), member);
    }

    // Right-aligned HP & MP numbers overlapping the lower edge of each bar (`y = bar_y + bar_h * 0.42`)
    let num_y = (bar_y + bar_h * 0.42).round();
    let hp_t = format!("{}", desktop.hp);
    let [hw, _] = ui.calc_text_size(&hp_t);
    draw_glow_text(
        dl,
        [(content_x + hp_bw - hw - 2.0 * u).round(), num_y],
        UICOLOR_WHITE_FG,
        UICOLOR_PARTY_BLUE_EDGE,
        glow_r,
        &hp_t,
    );
    let mp_t = format!("{}", desktop.fp);
    let [mw, _] = ui.calc_text_size(&mp_t);
    draw_glow_text(
        dl,
        [(mp_x + mp_bw - mw - 2.0 * u).round(), num_y],
        UICOLOR_WHITE_FG,
        UICOLOR_PARTY_BLUE_EDGE,
        glow_r,
        &mp_t,
    );
}

fn draw_ally_row(
    row: &PartyRowDraw<'_, '_>,
    ry0: f32,
    ally_i: usize,
    ally: &crate::desktop_data::PartyAllySnapshot,
    member: Option<PartyMemberSnapshot>,
) {
    let PartyRowDraw {
        ui,
        dl,
        tex_id,
        atlas,
        r,
        u,
        glow_r,
    } = *row;
    let idx_x = r.x + (5.0 * u).round();
    let icon_sz = (30.0 * u).round().clamp(22.0, 52.0);
    let ix = idx_x + (11.0 * u).round();
    let iy = ry0 + (2.0 * u).round();
    let idx_label = format!("{}", ally_i + 2);
    draw_glow_text(
        dl,
        [idx_x, iy + icon_sz * 0.42],
        if ally.is_alive {
            UICOLOR_WHITE_FG
        } else {
            [0.62, 0.62, 0.66, 0.85]
        },
        UICOLOR_PARTY_BLUE_EDGE,
        glow_r,
        &idx_label,
    );

    let icon_tint = if ally.is_alive {
        [0.92, 0.98, 1.0, 1.0]
    } else {
        [0.45, 0.45, 0.48, 0.72]
    };
    if let Some(a_uv) = atlas.sprite_uv(HudSprite::JobIconAlly) {
        dl.add_image(tex_id, [ix, iy], [ix + icon_sz, iy + icon_sz])
            .uv_min(a_uv.uv0)
            .uv_max(a_uv.uv1)
            .col(icon_tint)
            .build();
    }

    let aggro_w = icon_sz + 4.0 * u;
    let aggro_h = (11.0 * u).round().clamp(8.0, 14.0);
    draw_aggro_mini_bar(
        dl,
        tex_id,
        atlas,
        ix - 2.0 * u,
        iy + icon_sz - 3.0 * u,
        aggro_w,
        aggro_h,
        if ally.is_alive { 0.45 } else { 0.0 },
        false,
    );

    let content_x = ix + icon_sz + (6.0 * u).round();
    let content_w = (r.right() - content_x - 6.0 * u).max(110.0);
    let name_col = if ally.is_alive {
        UICOLOR_WHITE_FG
    } else {
        [0.62, 0.62, 0.66, 0.85]
    };
    draw_glow_text(
        dl,
        [content_x, ry0 + (1.0 * u).round()],
        name_col,
        UICOLOR_PARTY_BLUE_EDGE,
        glow_r,
        &ally.display_name,
    );

    let right_tag = if ally.is_alive {
        format!("{:.0}m", ally.distance_m)
    } else {
        "无法战斗".to_string()
    };
    let [tw, _] = ui.calc_text_size(&right_tag);
    draw_glow_text(
        dl,
        [r.right() - tw - 6.0 * u, ry0 + (1.0 * u).round()],
        if ally.is_alive {
            [0.82, 0.90, 0.98, 0.88]
        } else {
            [0.95, 0.42, 0.42, 0.92]
        },
        [0.0, 0.0, 0.0, 0.85],
        1.0,
        &right_tag,
    );

    let ally_shield = member.and_then(|m| shield_snapshot(m.target));
    row.draw_member_statuses(r.right() - tw - 10.0 * u, ry0 + (1.0 * u).round(), member);
    let bar_y = ry0 + (16.0 * u).round();
    let bar_h = (15.0 * u).round().clamp(11.0, 26.0);
    draw_native_party_gauge(
        dl,
        tex_id,
        atlas,
        content_x,
        bar_y,
        content_w,
        bar_h,
        if ally.is_alive {
            ally.hp_fraction()
        } else {
            0.0
        },
        ally_shield.map(|s| (s, ally.max_hp.max(0) as u32)),
        ally.is_alive && ally.hp_fraction() < 0.25,
        !ally.is_alive,
    );

    let num_y = (bar_y + bar_h * 0.42).round();
    let hp_t = if ally.is_alive {
        format!("{}", ally.hp)
    } else {
        "0".to_string()
    };
    let [hw, _] = ui.calc_text_size(&hp_t);
    draw_glow_text(
        dl,
        [(content_x + content_w - hw - 2.0 * u).round(), num_y],
        name_col,
        UICOLOR_PARTY_BLUE_EDGE,
        glow_r,
        &hp_t,
    );
}
