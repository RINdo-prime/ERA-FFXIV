//! Training dummy comparison uses the actual active job, including vanilla fallback.
use super::{dummy, Condition, HostOverlay, HudLayout, Ui};

impl HostOverlay {
    pub(super) fn sync_dummy_meter(&self) {
        dummy::sync_dps_run(dummy::RunContext {
            job: self.registry.active_job(),
            target: self.registry.active_plugin().map(|job| job.dps_target()),
            weapon: self.last_weapon.raw_weapon_id,
            rl: self.last_build.rune_level,
            sim_rl: self.sim_rl_override,
            unlocked: self.unlock_all_skills,
        });
    }

    pub(super) fn render_dummy_meter(&mut self, ui: &Ui, hud_layout: &HudLayout, w: f32) -> bool {
        if !dummy::is_active() {
            return false;
        }
        let job_active = self.registry.is_active();
        let mut any_hud_hovered = false;
        let dps_snap = dummy::dps_snapshot();
        if dps_snap.active {
            let s = hud_layout.scale;
            let panel_w = (360.0 * s.clamp(0.95, 1.15)).round();
            let panel_x = (w - panel_w - (14.0 * s).round()).max(10.0);
            let top_anchor = if job_active && self.compass_enabled {
                hud_layout.compass_rect.bottom() + (8.0 * s).round()
            } else {
                hud_layout.status_pill.bottom() + (10.0 * s).round()
            };
            let panel_y = top_anchor.max(46.0);
            let _bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.05, 0.06, 0.09, 0.86]);
            let _bdr = ui.push_style_color(imgui::StyleColor::Border, [0.68, 0.56, 0.34, 0.85]);
            let _rnd = ui.push_style_var(imgui::StyleVar::WindowRounding(6.0));
            let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([10.0, 8.0]));
            ui.window("##f7_dummy_dps_meter")
                .position([panel_x, panel_y], Condition::Always)
                .size([panel_w, 0.0], Condition::Always)
                .flags(
                    imgui::WindowFlags::NO_TITLE_BAR
                        | imgui::WindowFlags::NO_RESIZE
                        | imgui::WindowFlags::NO_MOVE
                        | imgui::WindowFlags::NO_SCROLLBAR
                        | imgui::WindowFlags::NO_COLLAPSE
                        | imgui::WindowFlags::NO_SAVED_SETTINGS
                        | imgui::WindowFlags::NO_FOCUS_ON_APPEARING
                        | imgui::WindowFlags::ALWAYS_AUTO_RESIZE,
                )
                .build(|| {
                    if ui.is_window_hovered() {
                        any_hud_hovered = true;
                    }
                    let mode_tag = if !job_active {
                        ("原版对照", [0.78, 0.86, 1.0, 1.0])
                    } else {
                        (
                            dps_snap
                                .target
                                .map_or(self.registry.active_job().label(), |t| t.label),
                            [1.0, 0.88, 0.45, 1.0],
                        )
                    };
                    ui.text_colored(
                        [1.0, 0.90, 0.54, 1.0],
                        format!("[F7] 木桩 DPS 校准仪 · {}", dps_snap.display_name),
                    );
                    ui.text_colored(
                        mode_tag.1,
                        format!(
                            "模式: {} | 耗时: {:.1}s | 命中: {} (单击峰值 {})",
                            mode_tag.0,
                            dps_snap.elapsed_secs,
                            dps_snap.hit_count,
                            dps_snap.max_single_hit
                        ),
                    );
                    ui.text(format!(
                        "总伤: {} | 累计 DPS: {:.1} | 破韧: {} 次",
                        dps_snap.total_damage, dps_snap.live_dps, dps_snap.stance_break_count
                    ));
                    ui.text(format!(
                        "30s 均伤: {:.1} DPS | 60s 均伤: {:.1} DPS",
                        dps_snap.window_30s_dps, dps_snap.window_60s_dps
                    ));
                    if dps_snap.toughness_max > 0.5 {
                        let tf = (dps_snap.toughness / dps_snap.toughness_max).clamp(0.0, 1.0);
                        imgui::ProgressBar::new(tf)
                            .size([panel_w - 20.0, 14.0])
                            .overlay_text(format!(
                                "木桩韧性槽: {:.1} / {:.1} | HP {}/{}",
                                dps_snap.toughness,
                                dps_snap.toughness_max,
                                dps_snap.hp,
                                dps_snap.max_hp
                            ))
                            .build(ui);
                    } else {
                        ui.text_colored(
                            [1.0, 0.72, 0.30, 1.0],
                            format!(
                                "提示: 当前目标无韧性(HP {}/{})且抗性极低，请对士兵/大树守卫按[F7]",
                                dps_snap.hp, dps_snap.max_hp
                            ),
                        );
                    }
                    render_comparison(ui, &dps_snap);
                    ui.text_disabled("Shift+F7 对照 | Ctrl+F7 存基线 | Alt+F7 重置");

                    if ui.small_button("重置统计##dps_rst") {
                        dummy::reset_dps_meter();
                    }
                    if !job_active {
                        ui.same_line();
                        if ui.small_button("存为原版基线##dps_base") {
                            dummy::save_current_as_vanilla_baseline();
                        }
                    }
                    ui.same_line();
                    let toggle_lbl = if self.vanilla_compare_pause {
                        "切回职业##dps_job"
                    } else {
                        "原版对照##dps_van"
                    };
                    if ui.small_button(toggle_lbl) {
                        self.vanilla_compare_pause = !self.vanilla_compare_pause;
                        dummy::reset_dps_meter();
                    }
                    ui.same_line();
                    if ui.small_button("解除##dps_rel") {
                        self.vanilla_compare_pause = false;
                        dummy::request_release_dummy();
                    }
                });
        }

        any_hud_hovered
    }
}

fn render_comparison(ui: &Ui, snap: &dummy::DummyDpsSnapshot) {
    if let Some(target) = snap.target {
        ui.text(format!(
            "30 秒对照目标  {:.2}–{:.2}×",
            target.low, target.high
        ));
    }
    let Some(base) = snap.vanilla_baseline_dps else {
        ui.text_wrapped("原版模式打满 30 秒后按 Ctrl+F7 保存基线");
        return;
    };
    if snap.baseline_secs < 30.0 {
        ui.text_wrapped(format!(
            "原版样本仅 {:.1}s，满 30 秒后请重新保存",
            snap.baseline_secs
        ));
        return;
    }
    if let (Some(ok), Some(ratio)) = (snap.in_target_band(), snap.ratio_vs_vanilla) {
        let (color, label) = if ok {
            ([0.45, 1.0, 0.56, 1.0], "范围内")
        } else {
            ([1.0, 0.78, 0.36, 1.0], "范围外")
        };
        ui.text_colored(
            color,
            format!("原版 {base:.1} DPS | 30 秒 {ratio:.2}×  {label}"),
        );
    } else if snap.target.is_some() {
        ui.text_disabled(format!(
            "原版 {base:.1} DPS | 职业采样 {:.1}/30s",
            snap.elapsed_secs
        ));
    } else {
        ui.text(format!("原版基线 {base:.1} DPS | 最近 30 秒"));
    }
}
