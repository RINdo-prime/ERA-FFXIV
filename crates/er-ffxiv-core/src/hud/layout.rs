//! Multi-resolution adaptive layout geometry for the authentic FFXIV Samurai HUD.
//!
//! Pure math (no ImGui/D3D12 deps) so all viewport breakpoints (`2560x1440`, `2048x1152`,
//! `1920x1080`, `1280x720`) are verified by unit tests for non-overlap and screen containment.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    #[inline]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub fn right(self) -> f32 {
        self.x + self.w
    }

    #[inline]
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    #[inline]
    pub fn center_x(self) -> f32 {
        self.x + self.w * 0.5
    }

    #[inline]
    pub fn pos(self) -> [f32; 2] {
        [self.x, self.y]
    }

    #[inline]
    pub fn size(self) -> [f32; 2] {
        [self.w, self.h]
    }

    #[inline]
    pub fn contains_point(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    #[inline]
    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    #[inline]
    pub fn inside_viewport(self, vw: f32, vh: f32) -> bool {
        self.x >= 0.0 && self.y >= 0.0 && self.right() <= vw + 0.5 && self.bottom() <= vh + 0.5
    }
}

/// All anchored screen rectangles for one frame at `(viewport_w, viewport_h)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudLayout {
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub scale: f32,
    /// User-configurable HUD zoom multiplier (`[F8]` desktop scale, clamped `0.80..=1.25`).
    pub desktop_scale: f32,
    pub slot_size: f32,
    pub slot_gap: f32,
    pub bar_pad: f32,
    pub skill_hotbar: Rect,
    pub quick_item_bar: Rect,
    pub cast_bar: Rect,
    pub job_gauge: Rect,
    pub buff_strip: Rect,
    pub target_bar: Rect,
    /// Reserved anchor rectangle directly below `target_bar` for `W06b` enemy cast bar
    /// (verified non-overlapping across all target resolutions).
    pub target_cast_bar_rect: Rect,
    /// Bottom-left FFXIV combat chat log anchor (`W06c`, verified non-overlapping with `skill_hotbar`,
    /// `job_gauge`, `cast_bar`, `limit_break_bar`, and `target_cast_bar_rect` across 720p..1440p).
    pub chat_log_rect: Rect,
    /// Top-left authentic 3-segment FFXIV Limit Break gauge (`LimitBreak.uld`, `W07b`).
    pub limit_break_bar: Rect,
    /// Bottom-center authentic FFXIV player HP/MP/SP parameter bar (`Parameter.uld`, `W08a`).
    pub player_param_bar: Rect,
    /// Top-left FFXIV Party List grouped cleanly beneath `limit_break_bar` (`PartyList.uld`, `W08a`).
    pub party_list_rect: Rect,
    /// Top-right lightweight FFXIV NaviMap compass (`NaviMap.uld`, `W08a`).
    pub compass_rect: Rect,
    /// Bottom-right compact FFXIV MainCommand micro-menu (`MainCommand.uld`, `W08a`).
    pub micro_menu_rect: Rect,
    pub status_pill: Rect,
}

impl HudLayout {
    pub const SKILL_COLS: usize = 12;
    pub const SKILL_ROWS: usize = 3;
    pub const ITEM_COLS: usize = 3;
    pub const ITEM_ROWS: usize = 2;

    /// Compute proportional, non-overlapping, viewport-clamped HUD layout for any resolution
    /// (default `chat_height_scale = 1.0`, `desktop_scale = 1.0`).
    pub fn compute(viewport_w: f32, viewport_h: f32) -> Self {
        Self::compute_with_options(viewport_w, viewport_h, 1.0, 1.0)
    }

    /// Compute proportional, non-overlapping HUD layout with configurable bottom-left chat height scale.
    pub fn compute_with_chat_height(
        viewport_w: f32,
        viewport_h: f32,
        chat_height_scale: f32,
    ) -> Self {
        Self::compute_with_options(viewport_w, viewport_h, chat_height_scale, 1.0)
    }

    /// Compute proportional, non-overlapping HUD layout with configurable chat height & desktop HUD scale.
    pub fn compute_with_options(
        viewport_w: f32,
        viewport_h: f32,
        chat_height_scale: f32,
        desktop_scale: f32,
    ) -> Self {
        let vw = viewport_w.max(640.0);
        let vh = viewport_h.max(360.0);
        let d_scale = if desktop_scale.is_finite() {
            desktop_scale.clamp(0.80, 1.25)
        } else {
            1.0
        };

        // Reference design height = 1440p; keep readable minimum scale at 720p.
        let mut scale = (vh / 1440.0).clamp(0.58, 1.35);

        // Base unscaled horizontal footprint of (2x12 skill bar + gap + 2x3 quick-item bar).
        let base_slot = 54.0f32;
        let base_gap = 5.0f32;
        let base_pad = 8.0f32;
        let base_skill_w =
            (Self::SKILL_COLS as f32) * base_slot + ((Self::SKILL_COLS - 1) as f32) * base_gap + base_pad * 2.0;
        let base_item_w =
            (Self::ITEM_COLS as f32) * base_slot + ((Self::ITEM_COLS - 1) as f32) * base_gap + base_pad * 2.0;
        let base_cluster_gap = 14.0f32;
        let base_total_w = base_skill_w + base_cluster_gap + base_item_w;

        // Clamp scale horizontally so both bars always fit comfortably inside 92% of viewport width.
        let max_scale_w = (vw * 0.92) / base_total_w;
        scale = scale.min(max_scale_w).max(0.45);

        let slot_size = (base_slot * scale).round();
        let slot_gap = (base_gap * scale).round().max(2.0);
        let bar_pad = (base_pad * scale).round().max(4.0);
        let cluster_gap = (base_cluster_gap * scale).round().max(6.0);

        let skill_w = (Self::SKILL_COLS as f32) * slot_size
            + ((Self::SKILL_COLS - 1) as f32) * slot_gap
            + bar_pad * 2.0;
        let skill_h = (Self::SKILL_ROWS as f32) * slot_size
            + ((Self::SKILL_ROWS - 1) as f32) * slot_gap
            + bar_pad * 2.0;

        let item_w = (Self::ITEM_COLS as f32) * slot_size
            + ((Self::ITEM_COLS - 1) as f32) * slot_gap
            + bar_pad * 2.0;
        let item_h = (Self::ITEM_ROWS as f32) * slot_size
            + ((Self::ITEM_ROWS - 1) as f32) * slot_gap
            + bar_pad * 2.0;

        let bottom_margin = (22.0 * scale).round().max(8.0);
        let bars_y = (vh - skill_h - bottom_margin).max(8.0);

        // Center the 3x12 skill bar cleanly on screen; align 2x3 quick-item bar flush to its bottom-right.
        let ideal_skill_x = ((vw - skill_w) * 0.5).round();
        let max_skill_x = (vw - skill_w - cluster_gap - item_w - 8.0).max(8.0);
        let skill_x = ideal_skill_x.min(max_skill_x).max(8.0);
        let item_x = skill_x + skill_w + cluster_gap;
        let item_y = (bars_y + skill_h - item_h).max(8.0);

        let skill_hotbar = Rect::new(skill_x, bars_y, skill_w, skill_h);
        let quick_item_bar = Rect::new(item_x, item_y, item_w, item_h);

        // Player HP/MP Parameter Bar (`Parameter.uld`, `W08a`) centered directly above skill hotbar.
        // Authentic FFXIV `Parameter.uld` has 2 bars side-by-side (`160x32` + `160x32` SD).
        let param_w = (432.0 * scale * d_scale)
            .round()
            .min(skill_w)
            .clamp(220.0_f32.min(vw - 16.0), vw - 16.0);
        let param_h = (46.0 * scale * d_scale).round().clamp(28.0, 58.0);
        let param_gap = (5.0 * scale).round().max(3.0);
        let param_x = (skill_hotbar.x + (skill_hotbar.w - param_w) * 0.5)
            .clamp(8.0, (vw - param_w - 8.0).max(8.0))
            .round();
        let param_y = (skill_hotbar.y - param_h - param_gap).max(8.0);
        let player_param_bar = Rect::new(param_x, param_y, param_w, param_h);

        // Cross-job self-buff strip anchored tightly above player HP+MP parameter bar (`6..10px * scale`),
        // enlarged ~1.50x for crisp readability and centered dynamically around `player_param_bar.center_x()`.
        let buff_w = (580.0 * scale).round().min(skill_w).min(vw - 16.0);
        let buff_h = (70.0 * scale).round().max(38.0);
        let buff_gap = (8.0 * scale).round().clamp(4.0, 10.0);
        let buff_x = (player_param_bar.center_x() - buff_w * 0.5)
            .clamp(8.0, (vw - buff_w - 8.0).max(8.0))
            .round();
        let buff_y = (player_param_bar.y - buff_h - buff_gap).max(8.0);
        let buff_strip = Rect::new(buff_x, buff_y, buff_w, buff_h);

        // Cast bar directly centered above self-buff strip (zero overlap with buffs or HP/MP bar).
        let cast_w = (348.0 * scale).round().min(vw - 16.0);
        let cast_h = (40.0 * scale).round().max(26.0);
        let cast_gap = (5.0 * scale).round().max(3.0);
        let cast_x = (skill_hotbar.x + (skill_hotbar.w - cast_w) * 0.5)
            .clamp(8.0, (vw - cast_w - 8.0).max(8.0))
            .round();
        let cast_y = (buff_strip.y - cast_h - cast_gap).max(8.0);
        let cast_bar = Rect::new(cast_x, cast_y, cast_w, cast_h);

        // Subtle top-right corner mode/debug pill.
        let pill_w = (232.0 * scale.clamp(0.75, 1.15)).round();
        let pill_h = (28.0 * scale.clamp(0.80, 1.15)).round();
        let pill_margin = (12.0 * scale).round().max(6.0);
        let status_pill = Rect::new(
            (vw - pill_w - pill_margin).max(8.0),
            pill_margin,
            pill_w,
            pill_h,
        );

        // Classic FFXIV top-center Target HP Bar scaled 2.0x (FFXIV 200% HUD Layout zoom) for
        // crisp readability while staying safely clear of top-right `status_pill` at all breakpoints.
        const TARGET_UI_ZOOM: f32 = 2.0;
        let target_w = (460.0 * scale * TARGET_UI_ZOOM)
            .round()
            .clamp(420.0, (vw * 0.62).max(420.0));
        let target_h = (128.0 * scale).round().max(90.0);
        let target_x = ((vw - target_w) * 0.5)
            .min(status_pill.x - target_w - 10.0)
            .max(8.0)
            .round();
        let target_y = (16.0 * scale).round().max(8.0);
        let target_bar = Rect::new(target_x, target_y, target_w, target_h);

        // Reserved enemy cast-bar mount anchor (`TargetInfoCastBar.uld`, 2.0x zoomed & right-aligned
        // beneath Target HP Bar with zero overlap across all resolutions, matching `W06b` contract).
        let tcast_gap = (4.0 * scale).round().max(2.0);
        let tcast_w = (target_w * 0.56).round().clamp(280.0, target_w);
        let tcast_h = (60.0 * scale).round().max(44.0);
        let tcast_x = (target_bar.right() - tcast_w).clamp(8.0, (vw - tcast_w - 8.0).max(8.0));
        let tcast_y = target_bar.bottom() + tcast_gap;
        let target_cast_bar_rect = Rect::new(tcast_x, tcast_y, tcast_w, tcast_h);

        // Top-left authentic 3-segment FFXIV Limit Break gauge (`LimitBreak.uld`), scaled up for
        // crisp readability at 1080p/1440p while staying strictly clear of `target_bar`.
        let lb_margin_x = (16.0 * scale).round().max(8.0);
        let lb_margin_y = (16.0 * scale).round().max(8.0);
        let max_lb_w = (target_bar.x - lb_margin_x - 10.0).max(160.0);
        let lb_w = (500.0 * scale * d_scale)
            .round()
            .min(max_lb_w)
            .max(160.0_f32.min(max_lb_w));
        let lb_h = (68.0 * scale * d_scale).round().clamp(36.0, 88.0);
        let limit_break_bar = Rect::new(lb_margin_x, lb_margin_y, lb_w, lb_h);

        // Top-left authentic FFXIV Party List (`PartyList.uld`, `W08a`), visually grouped right
        // beneath `limit_break_bar`, enlarged ~1.32x for clear 1080p/1440p readability.
        let left_limit_x = skill_hotbar
            .x
            .min(player_param_bar.x)
            .min(cast_bar.x)
            .min(buff_strip.x);
        let party_gap = (8.0 * scale).round().max(4.0);
        let max_party_w = (target_bar.x - lb_margin_x - 10.0)
            .min(target_cast_bar_rect.x - lb_margin_x - 10.0)
            .min(left_limit_x - lb_margin_x - 10.0)
            .max(160.0);
        let party_w = (456.0 * scale * d_scale)
            .round()
            .min(max_party_w)
            .max(160.0_f32.min(max_party_w));
        let party_h = (296.0 * scale * d_scale)
            .round()
            .clamp(124.0, (vh * 0.30).round().max(124.0));
        let party_y = limit_break_bar.bottom() + party_gap;
        let party_list_rect = Rect::new(lb_margin_x, party_y, party_w, party_h);

        // Bottom-left authentic FFXIV combat ChatLog panel (`ChatLog.uld` + `ChatLogPanel.uld`):
        // strictly fits to the left of bottom-center stack and cleanly below `party_list_rect`.
        let chat_margin_x = (16.0 * scale).round().max(8.0);
        let chat_margin_y = (16.0 * scale).round().max(10.0);
        let max_chat_w = (left_limit_x - chat_margin_x - 14.0).max(180.0);
        let chat_w = (560.0 * scale)
            .round()
            .min(max_chat_w)
            .max(180.0_f32.min(max_chat_w));
        let h_scale = if chat_height_scale.is_finite() {
            chat_height_scale.clamp(0.70, 1.50)
        } else {
            1.0
        };
        let min_top_y = target_cast_bar_rect
            .bottom()
            .max(party_list_rect.bottom())
            + 8.0;
        let max_chat_h = (vh - chat_margin_y - min_top_y).max(120.0);
        let chat_h = (348.0 * scale * h_scale)
            .round()
            .clamp(120.0_f32.min(max_chat_h), max_chat_h.min((vh * 0.48).round().max(120.0)));
        let chat_y = (vh - chat_h - chat_margin_y).max(min_top_y);
        let chat_log_rect = Rect::new(chat_margin_x, chat_y, chat_w, chat_h);

        // Top-right lightweight FFXIV NaviMap compass (`NaviMap.uld`, `W08a`) anchored directly
        // beneath `status_pill`, enlarged ~1.35x for crisp readability while strictly clear of target bar.
        let compass_margin_r = (16.0 * scale).round().max(8.0);
        let compass_gap_top = (10.0 * scale).round().max(6.0);
        let right_clear_x = target_bar
            .right()
            .max(target_cast_bar_rect.right())
            .max(buff_strip.right());
        let max_compass_w = (vw - right_clear_x - compass_margin_r - 12.0).max(128.0);
        let compass_w = (304.0 * scale * d_scale)
            .round()
            .min(max_compass_w)
            .clamp(128.0_f32.min(max_compass_w), 368.0);
        let compass_h = (compass_w * (224.0 / 218.0)).round().min((vh * 0.32).round().max(132.0));
        let compass_x = (vw - compass_w - compass_margin_r).max(right_clear_x + 10.0);
        let compass_y = status_pill.bottom() + compass_gap_top;
        let compass_rect = Rect::new(compass_x.round(), compass_y.round(), compass_w, compass_h);

        // Bottom-right FFXIV MainCommand micro-menu (`MainCommand.uld`, `W08a`), cleanly clear of
        // `quick_item_bar` and `compass_rect`.
        let menu_margin_r = (16.0 * scale).round().max(8.0);
        let max_menu_w = (vw - quick_item_bar.right() - menu_margin_r - 12.0).max(108.0);
        let menu_w = (204.0 * scale * d_scale)
            .round()
            .min(max_menu_w)
            .clamp(108.0_f32.min(max_menu_w), 252.0);
        let menu_h = (58.0 * scale * d_scale).round().clamp(34.0, 72.0);
        let menu_x = (vw - menu_w - menu_margin_r)
            .max(quick_item_bar.right() + 10.0)
            .min(vw - menu_w - 4.0)
            .round();
        let menu_y = (vh - menu_h - bottom_margin)
            .max(compass_rect.bottom() + 8.0)
            .round();
        let micro_menu_rect = Rect::new(menu_x, menu_y, menu_w, menu_h);

        // Right-side FFXIV Job Gauge cluster (e.g. Samurai `jobhudsam1.uld` 3-Sen triad +
        // `jobhudsam0.uld` Kenki Katana & Meditation): placed cleanly on the RIGHT side above
        // `quick_item_bar` & `micro_menu_rect` and below `compass_rect` so Elden Ring's native
        // bottom-center dialogue/grace/pickup banners are NEVER occluded!
        let gauge_margin_r = (18.0 * scale).round().max(8.0);
        let gauge_min_x = skill_hotbar
            .right()
            .max(player_param_bar.right())
            .max(cast_bar.right())
            .max(buff_strip.right())
            + (14.0 * scale).round().max(6.0);
        let gauge_avail_w = (vw - gauge_min_x - gauge_margin_r).max(160.0);
        let gauge_w = (540.0 * scale)
            .round()
            .min(gauge_avail_w)
            .max(160.0_f32.min(gauge_avail_w));
        let gauge_top_limit = compass_rect
            .bottom()
            .max(target_cast_bar_rect.bottom())
            + (10.0 * scale).round().max(6.0);
        let gauge_bottom_limit = quick_item_bar
            .y
            .min(micro_menu_rect.y)
            - (14.0 * scale).round().max(6.0);
        let gauge_avail_h = (gauge_bottom_limit - gauge_top_limit).max(68.0);
        let gauge_h = (176.0 * scale)
            .round()
            .min(gauge_avail_h)
            .max(68.0_f32.min(gauge_avail_h));
        let gauge_x = gauge_min_x
            .min((vw - gauge_w - gauge_margin_r).max(gauge_min_x))
            .round();
        let gauge_y = (gauge_bottom_limit - gauge_h)
            .max(gauge_top_limit)
            .round();
        let job_gauge = Rect::new(gauge_x, gauge_y, gauge_w, gauge_h);

        Self {
            viewport_w: vw,
            viewport_h: vh,
            scale,
            desktop_scale: d_scale,
            slot_size,
            slot_gap,
            bar_pad,
            skill_hotbar,
            quick_item_bar,
            cast_bar,
            job_gauge,
            buff_strip,
            target_bar,
            target_cast_bar_rect,
            chat_log_rect,
            limit_break_bar,
            player_param_bar,
            party_list_rect,
            compass_rect,
            micro_menu_rect,
            status_pill,
        }
    }

    /// Dynamic horizontal bounding rectangle for `count` active player self-buffs centered around
    /// `self.player_param_bar.center_x()` tightly above the `HP + MP` bar.
    pub fn self_buff_row_rect(&self, count: usize) -> Rect {
        crate::hud::self_buff_bar::compute_self_buff_row_layout(self, count).row_rect
    }

    /// Full unobstructed right-side region available for tall or compact job gauges
    /// (strictly below `compass_rect` / `target_cast_bar_rect`, above `quick_item_bar` /
    /// `micro_menu_rect`, and to the right of bottom-center hotbars/parameter/cast/buff panels).
    /// Keeps `self.job_gauge` untouched so existing compact job gauges retain exact geometry.
    pub fn job_gauge_safe_region(&self) -> Rect {
        let top = (self
            .compass_rect
            .bottom()
            .max(self.target_cast_bar_rect.bottom())
            + (10.0 * self.scale).round().max(6.0))
        .min(self.job_gauge.y);
        let bottom = self.job_gauge.bottom();
        let margin_r = (18.0 * self.scale).round().max(8.0);
        let right = (self.viewport_w - margin_r).max(self.job_gauge.right());
        let x = self.job_gauge.x;
        Rect::new(
            x,
            top,
            (right - x).max(self.job_gauge.w),
            (bottom - top).max(self.job_gauge.h),
        )
    }

    /// Returns `true` if screen point `(px, py)` lies inside any interactive bottom/corner HUD panel
    /// (belt-and-suspenders guard so MMO left-click world picking never fires through HUD padding/gaps).
    #[inline]
    pub fn is_point_over_interactive_hud(&self, px: f32, py: f32) -> bool {
        self.is_point_over_interactive_hud_with_options(px, py, true, true, true, true, true)
    }

    /// Interactive HUD hit-test with explicit toggle for bottom-left `chat_log_rect`
    /// (avoids blocking clicks in the bottom-left corner when the user hides the chat log).
    #[inline]
    pub fn is_point_over_interactive_hud_with_chat(
        &self,
        px: f32,
        py: f32,
        chat_interactive: bool,
    ) -> bool {
        self.is_point_over_interactive_hud_with_options(
            px,
            py,
            chat_interactive,
            true,
            true,
            true,
            true,
        )
    }

    /// Interactive HUD hit-test respecting per-widget visibility toggles (`W08a`).
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn is_point_over_interactive_hud_with_options(
        &self,
        px: f32,
        py: f32,
        chat_interactive: bool,
        param_bar_enabled: bool,
        party_list_enabled: bool,
        compass_enabled: bool,
        micro_menu_enabled: bool,
    ) -> bool {
        self.skill_hotbar.contains_point(px, py)
            || self.quick_item_bar.contains_point(px, py)
            || self.job_gauge.contains_point(px, py)
            || self.status_pill.contains_point(px, py)
            || (param_bar_enabled && self.player_param_bar.contains_point(px, py))
            || (party_list_enabled && self.party_list_rect.contains_point(px, py))
            || (compass_enabled && self.compass_rect.contains_point(px, py))
            || (micro_menu_enabled && self.micro_menu_rect.contains_point(px, py))
            || (chat_interactive && self.chat_log_rect.contains_point(px, py))
    }

    /// Compute anti-clipping screen position for a tooltip of `(tip_w, tip_h)` anchored near a
    /// hovered slot or mouse cursor so it never clips off any screen edge.
    pub fn clamp_tooltip_pos(
        &self,
        anchor_x: f32,
        anchor_y: f32,
        tip_w: f32,
        tip_h: f32,
    ) -> [f32; 2] {
        let margin = 10.0f32;
        let offset_y = 14.0f32;

        // Prefer placing above the anchor (classic FFXIV bottom-hotbar tooltip behavior).
        let mut x = anchor_x - tip_w * 0.15;
        let mut y = anchor_y - tip_h - offset_y;

        // If above would clip top edge, place below anchor instead.
        if y < margin {
            y = anchor_y + offset_y;
        }

        x = x.clamp(margin, (self.viewport_w - tip_w - margin).max(margin));
        y = y.clamp(margin, (self.viewport_h - tip_h - margin).max(margin));
        [x.round(), y.round()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_contained_and_non_overlapping_across_target_resolutions() {
        for (vw, vh) in [
            (2560.0, 1440.0),
            (2048.0, 1152.0),
            (1920.0, 1080.0),
            (1280.0, 720.0),
        ] {
            for h_scale in [0.70f32, 1.0, 1.50] {
                for d_scale in [0.80f32, 1.0, 1.25] {
                    let l = HudLayout::compute_with_options(vw, vh, h_scale, d_scale);
                    let panels = [
                        ("skill_hotbar", l.skill_hotbar),
                        ("quick_item_bar", l.quick_item_bar),
                        ("player_param_bar", l.player_param_bar),
                        ("cast_bar", l.cast_bar),
                        ("job_gauge", l.job_gauge),
                        ("buff_strip", l.buff_strip),
                        ("target_bar", l.target_bar),
                        ("target_cast_bar_rect", l.target_cast_bar_rect),
                        ("chat_log_rect", l.chat_log_rect),
                        ("limit_break_bar", l.limit_break_bar),
                        ("party_list_rect", l.party_list_rect),
                        ("compass_rect", l.compass_rect),
                        ("micro_menu_rect", l.micro_menu_rect),
                        ("status_pill", l.status_pill),
                    ];
                    for (name, r) in panels {
                        assert!(
                            r.inside_viewport(vw, vh),
                            "{name} out of viewport {vw}x{vh} (chat_h={h_scale}, d={d_scale}): {r:?}"
                        );
                        assert!(
                            r.w > 20.0 && r.h > 20.0,
                            "{name} collapsed at {vw}x{vh} (chat_h={h_scale}, d={d_scale}): {r:?}"
                        );
                    }
                    for i in 0..panels.len() {
                        for j in (i + 1)..panels.len() {
                            assert!(
                                !panels[i].1.overlaps(panels[j].1),
                                "overlap at {vw}x{vh} (chat_h={h_scale}, d={d_scale}) between {} ({:?}) and {} ({:?})",
                                panels[i].0,
                                panels[i].1,
                                panels[j].0,
                                panels[j].1
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn tooltip_position_clamps_inside_viewport_at_all_corners() {
        for (vw, vh) in [(2560.0, 1440.0), (1280.0, 720.0)] {
            let l = HudLayout::compute(vw, vh);
            let (tw, th) = (360.0, 220.0);
            for (ax, ay) in [
                (0.0, 0.0),
                (vw, 0.0),
                (0.0, vh),
                (vw, vh),
                (vw * 0.5, vh - 40.0),
            ] {
                let [tx, ty] = l.clamp_tooltip_pos(ax, ay, tw, th);
                assert!(tx >= 10.0 && tx + tw <= vw - 9.5, "x out of bounds: {tx} on {vw}");
                assert!(ty >= 10.0 && ty + th <= vh - 9.5, "y out of bounds: {ty} on {vh}");
            }
        }
    }

    #[test]
    fn job_gauge_safe_region_is_non_overlapping_and_preserves_job_gauge() {
        for (vw, vh) in [
            (2560.0, 1440.0),
            (2048.0, 1152.0),
            (1920.0, 1080.0),
            (1280.0, 720.0),
        ] {
            for h_scale in [0.70f32, 1.0, 1.50] {
                for d_scale in [0.80f32, 1.0, 1.25] {
                    let l = HudLayout::compute_with_options(vw, vh, h_scale, d_scale);
                    let safe = l.job_gauge_safe_region();
                    assert!(safe.inside_viewport(vw, vh), "safe region out of viewport {vw}x{vh}: {safe:?}");
                    assert!(safe.w >= l.job_gauge.w && safe.h >= l.job_gauge.h);
                    for (name, other) in [
                        ("skill_hotbar", l.skill_hotbar),
                        ("quick_item_bar", l.quick_item_bar),
                        ("player_param_bar", l.player_param_bar),
                        ("cast_bar", l.cast_bar),
                        ("buff_strip", l.buff_strip),
                        ("target_bar", l.target_bar),
                        ("target_cast_bar_rect", l.target_cast_bar_rect),
                        ("chat_log_rect", l.chat_log_rect),
                        ("limit_break_bar", l.limit_break_bar),
                        ("party_list_rect", l.party_list_rect),
                        ("compass_rect", l.compass_rect),
                        ("micro_menu_rect", l.micro_menu_rect),
                        ("status_pill", l.status_pill),
                    ] {
                        assert!(
                            !safe.overlaps(other),
                            "job_gauge_safe_region ({safe:?}) overlaps {name} ({other:?}) at {vw}x{vh} d={d_scale}"
                        );
                    }
                }
            }
        }
    }
}
