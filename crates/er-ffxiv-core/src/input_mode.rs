//! Gate d: Dual-mode control state machine (Souls cursorless <-> MMO free cursor)
//! and zero-hook Souls-mode katana light-attack animation trigger detector.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};

use hudhook::MessageFilter;
use imgui::{Io, MouseButton};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, WM_INPUT, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_RBUTTONDOWN,
};

use crate::input_hooks::{self, InputInterceptMode};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlMode {
    /// Native Elden Ring camera & controls; zero-hook animation polling triggers probe flash.
    Souls = 0,
    /// Free software cursor; hover/click hotbar blocks LMB from ER; hold RMB drags camera;
    /// auto-yields when ER native menu/loading/cutscene is open.
    Mmo = 1,
}

impl ControlMode {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Mmo,
            _ => Self::Souls,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Souls => "SOULS (魂系无指针)",
            Self::Mmo => "MMO (自由指针)",
        }
    }
}

/// Pure function deciding which Windows messages `hudhook` should block from propagating
/// to Elden Ring's `WndProc`.
pub fn compute_message_filter(
    mode: ControlMode,
    menu_yielded: bool,
    rmb_dragging: bool,
    overlay_visible: bool,
) -> MessageFilter {
    if !overlay_visible || menu_yielded || mode == ControlMode::Souls {
        return MessageFilter::empty();
    }
    if rmb_dragging {
        // Let raw mouse deltas through so holding RMB smoothly rotates Elden Ring's camera.
        // Note: initial WM_RBUTTONDOWN was already blocked on the press frame, preventing accidental guard.
        MessageFilter::empty()
    } else {
        // Free-cursor MMO mode: ImGui still receives all events first via hudhook's channel,
        // while Elden Ring's WndProc does not receive mouse clicks or raw mouse movement.
        MessageFilter::InputMouse | MessageFilter::InputRaw
    }
}

/// Returns true if `anim_id` corresponds to an Elden Ring `c0000` light attack (1H/2H R1,
/// running/rolling/crouch R1, or powerstance L1) including weapon-category prefixed IDs.
pub fn is_light_attack_anim(anim_id: i32) -> bool {
    if anim_id <= 0 {
        return false;
    }
    let local = anim_id % 100_000;
    (30_000..=30_059).contains(&local)
        || (40_000..=40_059).contains(&local)
        || (30_300..=30_359).contains(&local)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct InputDiagnostics {
    pub wm_lbutton_count: u64,
    pub wm_rbutton_count: u64,
    pub wm_input_count: u64,
    pub wm_mousemove_count: u64,
    pub filter_bits: u32,
}

pub struct DualModeController {
    mode: AtomicU8,
    editor_cursor: AtomicBool,
    menu_yielded: AtomicBool,
    dormant_yielded: AtomicBool,
    rmb_dragging: AtomicBool,
    game_hwnd: AtomicUsize,
    saved_cursor_pos: Option<[f32; 2]>,
    saved_screen_pos: Option<(i32, i32)>,
    wm_lbutton_count: AtomicU64,
    wm_rbutton_count: AtomicU64,
    wm_input_count: AtomicU64,
    wm_mousemove_count: AtomicU64,
    last_filter_bits: AtomicU64,
}

impl DualModeController {
    pub fn new() -> Self {
        Self {
            mode: AtomicU8::new(ControlMode::Souls as u8),
            editor_cursor: AtomicBool::new(false),
            menu_yielded: AtomicBool::new(true),
            dormant_yielded: AtomicBool::new(false),
            rmb_dragging: AtomicBool::new(false),
            game_hwnd: AtomicUsize::new(0),
            saved_cursor_pos: None,
            saved_screen_pos: None,
            wm_lbutton_count: AtomicU64::new(0),
            wm_rbutton_count: AtomicU64::new(0),
            wm_input_count: AtomicU64::new(0),
            wm_mousemove_count: AtomicU64::new(0),
            last_filter_bits: AtomicU64::new(0),
        }
    }

    pub fn mode(&self) -> ControlMode {
        ControlMode::from_u8(self.mode.load(Ordering::Acquire))
    }

    fn cursor_mode(&self) -> ControlMode {
        if self.editor_cursor.load(Ordering::Acquire) {
            ControlMode::Mmo
        } else {
            self.mode()
        }
    }

    pub fn toggle_mode(&self) -> ControlMode {
        let prev = self.mode();
        let next = match prev {
            ControlMode::Souls => ControlMode::Mmo,
            ControlMode::Mmo => ControlMode::Souls,
        };
        self.mode.store(next as u8, Ordering::Release);
        if next == ControlMode::Souls {
            self.rmb_dragging.store(false, Ordering::Release);
        }
        next
    }

    pub fn is_menu_yielded(&self) -> bool {
        self.menu_yielded.load(Ordering::Acquire)
    }

    pub fn is_dormant_yielded(&self) -> bool {
        self.dormant_yielded.load(Ordering::Acquire)
    }

    /// Immediately yield MMO free cursor back to native Elden Ring controls when entering
    /// `VanillaFallback` dormancy (and allow resuming safely when a job reactivates).
    pub fn set_dormant_yielded(&mut self, dormant: bool) {
        self.dormant_yielded.store(dormant, Ordering::Release);
        if dormant {
            self.rmb_dragging.store(false, Ordering::Release);
            self.saved_cursor_pos = None;
            self.saved_screen_pos = None;
            input_hooks::set_intercept_mode(InputInterceptMode::PassThrough);
        }
    }

    pub fn is_rmb_dragging(&self) -> bool {
        self.rmb_dragging.load(Ordering::Acquire)
    }

    /// Observe raw WndProc traffic (called from `before_wnd_proc`, lock-free).
    pub fn observe_wnd_msg(&self, hwnd: HWND, umsg: u32) {
        if !hwnd.0.is_null() {
            self.game_hwnd.store(hwnd.0 as usize, Ordering::Relaxed);
        }
        match umsg {
            WM_LBUTTONDOWN => {
                self.wm_lbutton_count.fetch_add(1, Ordering::Relaxed);
            }
            WM_RBUTTONDOWN => {
                self.wm_rbutton_count.fetch_add(1, Ordering::Relaxed);
            }
            WM_INPUT => {
                self.wm_input_count.fetch_add(1, Ordering::Relaxed);
            }
            WM_MOUSEMOVE => {
                self.wm_mousemove_count.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    /// Update per-frame menu yield, RMB camera drag state, software cursor visibility,
    /// OS cursor sync, and input-layer hook mode.
    pub fn update_frame(&mut self, io: &mut Io, overlay_visible: bool, menu_or_loading: bool, editor_cursor: bool) {
        self.menu_yielded.store(menu_or_loading, Ordering::Release);
        self.editor_cursor.store(editor_cursor, Ordering::Release);
        let mode = self.cursor_mode();

        let dormant = self.dormant_yielded.load(Ordering::Acquire);
        if !overlay_visible || menu_or_loading || dormant || mode == ControlMode::Souls {
            self.rmb_dragging.store(false, Ordering::Release);
            self.saved_cursor_pos = None;
            self.saved_screen_pos = None;
            io.mouse_draw_cursor = false;
            input_hooks::set_intercept_mode(InputInterceptMode::PassThrough);
            return;
        }

        // MMO free-cursor mode in live gameplay:
        let [w, h] = io.display_size;
        let rmb_down = !editor_cursor && io.mouse_down[MouseButton::Right as usize];
        let was_dragging = self.rmb_dragging.load(Ordering::Acquire);

        if rmb_down && !was_dragging {
            // Save both ImGui client pos and OS screen pos on RMB press (FFXIV-style camera drag).
            self.saved_cursor_pos = Some(io.mouse_pos);
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                self.saved_screen_pos = Some((pt.x, pt.y));
            }
            self.rmb_dragging.store(true, Ordering::Release);
        } else if !rmb_down && was_dragging {
            // Restore saved OS & ImGui cursor position on RMB release.
            if let Some((sx, sy)) = self.saved_screen_pos.take() {
                input_hooks::call_orig_set_cursor_pos(sx, sy);
            }
            if let Some(pos) = self.saved_cursor_pos.take() {
                io.mouse_pos = pos;
            }
            self.rmb_dragging.store(false, Ordering::Release);
        }

        let dragging_now = self.rmb_dragging.load(Ordering::Acquire);
        io.mouse_draw_cursor = !dragging_now;
        input_hooks::set_intercept_mode(if dragging_now {
            InputInterceptMode::MmoRmbDrag
        } else {
            InputInterceptMode::MmoFreeCursor
        });

        if !dragging_now && w > 1.0 && h > 1.0 {
            // Authoritatively sync software cursor from real OS cursor position in client space.
            let hwnd_raw = self.game_hwnd.load(Ordering::Relaxed);
            if hwnd_raw != 0 {
                let mut pt = POINT::default();
                let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
                if unsafe { GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() } {
                    io.mouse_pos = [
                        (pt.x as f32).clamp(0.0, w - 1.0),
                        (pt.y as f32).clamp(0.0, h - 1.0),
                    ];
                    return;
                }
            }
            let [mx, my] = io.mouse_pos;
            if !mx.is_finite() || !my.is_finite() || mx < -1000.0 || my < -1000.0 {
                io.mouse_pos = [w * 0.5, h * 0.5];
            } else {
                io.mouse_pos = [mx.clamp(0.0, w - 1.0), my.clamp(0.0, h - 1.0)];
            }
        }
    }

    pub fn current_message_filter(&self, overlay_visible: bool) -> MessageFilter {
        let f = compute_message_filter(
            self.cursor_mode(),
            self.is_menu_yielded() || self.is_dormant_yielded(),
            self.is_rmb_dragging(),
            overlay_visible,
        );
        self.last_filter_bits.store(f.bits() as u64, Ordering::Relaxed);
        f
    }

    pub fn diagnostics(&self) -> InputDiagnostics {
        InputDiagnostics {
            wm_lbutton_count: self.wm_lbutton_count.load(Ordering::Relaxed),
            wm_rbutton_count: self.wm_rbutton_count.load(Ordering::Relaxed),
            wm_input_count: self.wm_input_count.load(Ordering::Relaxed),
            wm_mousemove_count: self.wm_mousemove_count.load(Ordering::Relaxed),
            filter_bits: self.last_filter_bits.load(Ordering::Relaxed) as u32,
        }
    }
}

/// Zero-hook rising-edge detector for Souls-mode light-attack animations.
pub struct LightAttackAnimDetector {
    prev_anim_id: i32,
    prev_anim_time: f32,
    recent_anims: VecDeque<i32>,
}

impl LightAttackAnimDetector {
    pub fn new() -> Self {
        Self {
            prev_anim_id: -1,
            prev_anim_time: 0.0,
            recent_anims: VecDeque::with_capacity(8),
        }
    }

    /// Returns `Some(anim_id)` on the rising edge of a light attack animation.
    pub fn update(&mut self, anim_id: i32, anim_time: f32) -> Option<i32> {
        if anim_id != self.prev_anim_id && anim_id > 0 {
            if self.recent_anims.front().copied() != Some(anim_id) {
                if self.recent_anims.len() >= 6 {
                    self.recent_anims.pop_back();
                }
                self.recent_anims.push_front(anim_id);
            }
        }

        let triggered = if is_light_attack_anim(anim_id) {
            let entered_new = anim_id != self.prev_anim_id;
            let restarted_same = anim_id == self.prev_anim_id && anim_time + 0.05 < self.prev_anim_time;
            if entered_new || restarted_same {
                Some(anim_id)
            } else {
                None
            }
        } else {
            None
        };

        self.prev_anim_id = anim_id;
        self.prev_anim_time = anim_time;
        triggered
    }

    pub fn recent_anims_summary(&self) -> String {
        if self.recent_anims.is_empty() {
            return "none".to_string();
        }
        self.recent_anims
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_filter_yields_in_souls_menu_and_rmb_drag() {
        assert_eq!(
            compute_message_filter(ControlMode::Souls, false, false, true).bits(),
            MessageFilter::empty().bits()
        );
        assert_eq!(
            compute_message_filter(ControlMode::Mmo, true, false, true).bits(),
            MessageFilter::empty().bits()
        );
        assert_eq!(
            compute_message_filter(ControlMode::Mmo, false, true, true).bits(),
            MessageFilter::empty().bits()
        );
        assert_eq!(
            compute_message_filter(ControlMode::Mmo, false, false, false).bits(),
            MessageFilter::empty().bits()
        );
        assert_eq!(
            compute_message_filter(ControlMode::Mmo, false, false, true).bits(),
            (MessageFilter::InputMouse | MessageFilter::InputRaw).bits()
        );
    }

    #[test]
    fn light_attack_anim_detector_fires_on_rising_edge_and_restart() {
        let mut det = LightAttackAnimDetector::new();
        assert_eq!(det.update(0, 0.0), None);
        // Idle
        assert_eq!(det.update(10000, 0.1), None);
        // Katana 1H R1 #1 (category prefix a034 -> 34030000)
        assert_eq!(det.update(34030000, 0.02), Some(34030000));
        // Still playing same R1
        assert_eq!(det.update(34030000, 0.25), None);
        // Combo into R1 #2
        assert_eq!(det.update(34030001, 0.01), Some(34030001));
        // Restart same anim (time wrapped back)
        assert_eq!(det.update(34030001, 0.40), None);
        assert_eq!(det.update(34030001, 0.02), Some(34030001));
        // 2H R1
        assert_eq!(det.update(34040000, 0.01), Some(34040000));
    }
}
