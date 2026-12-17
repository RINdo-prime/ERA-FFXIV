//! Approved independent input-layer hooks for Gate d (MMO free cursor & LMB suppression).
//!
//! Separate from the D3D12 hook budget (D3D12 remains strictly 3 hooks <= 4).
//! Hooks installed:
//! 1. `USER32::SetCursorPos` — prevents Elden Ring from warping cursor to screen center in MMO mode.
//! 2. `IDirectInputDevice8W::GetDeviceState` — suppresses mouse movement/buttons in MMO free-cursor
//!    mode while preserving native camera rotation on RMB drag. W08d also filters occupied
//!    keyboard single keys and mouse side buttons on the same entry points. Gamepads always pass through.
//! 3. `IDirectInputDevice8W::GetDeviceData` — buffered-input counterpart.

use std::ffi::c_void;
use std::mem;
use std::panic;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::OnceLock;

use hudhook::mh::{MH_ApplyQueued, MH_Initialize, MhHook, MH_STATUS};
use windows::core::{s, w, Interface, BOOL, HRESULT};
use windows::Win32::Devices::HumanInterfaceDevice::{
    DirectInput8Create, IDirectInput8W, IDirectInputDevice8W, DIDEVICEINSTANCEW, DIDEVICEOBJECTDATA,
    DIDEVICEOBJECTDATA_DX3, DIMOUSESTATE, DIMOUSESTATE2, DI8DEVTYPE_KEYBOARD, DIK_A, DIK_D,
    DIK_ESCAPE, DIK_F7, DIK_F8, DIK_F9, DIK_F10, DIK_F11, DIK_G, DIK_S, DIK_SPACE, DIK_TAB,
    DIK_W, GUID_SysKeyboard, GUID_SysMouse,
};
use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VK_TO_VSC_EX};

use crate::keybinds::{KeybindProfile, MOUSE_X1, MOUSE_X2};
use crate::{logging, overlay};

const DIRECTINPUT_VERSION: u32 = 0x0800;
const DI8DEVTYPE_MOUSE: u32 = 0x12;
const DIMOFS_BUTTON0: u32 = 12;
const DIMOFS_BUTTON1: u32 = 13;
const DIMOFS_BUTTON2: u32 = 14;
const DIMOFS_BUTTON3: u32 = 15;
const DIMOFS_BUTTON4: u32 = 16;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputInterceptMode {
    /// Souls mode, overlay hidden, or Elden Ring native menu open: 100% passthrough.
    PassThrough = 0,
    /// MMO free-cursor mode (not dragging RMB): block SetCursorPos + suppress DI8 mouse deltas & buttons.
    MmoFreeCursor = 1,
    /// MMO RMB camera drag: allow SetCursorPos & DI8 X/Y movement, suppress LMB/RMB button clicks.
    MmoRmbDrag = 2,
}

impl InputInterceptMode {
    #[inline]
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::MmoFreeCursor,
            2 => Self::MmoRmbDrag,
            _ => Self::PassThrough,
        }
    }
}

type SetCursorPosFn = unsafe extern "system" fn(x: i32, y: i32) -> BOOL;

type GetDeviceStateFn =
    unsafe extern "system" fn(this: *mut c_void, cb_data: u32, lpv_data: *mut c_void) -> HRESULT;

type GetDeviceDataFn = unsafe extern "system" fn(
    this: *mut c_void,
    cb_object_data: u32,
    rgdod: *mut DIDEVICEOBJECTDATA,
    pdw_in_out: *mut u32,
    dw_flags: u32,
) -> HRESULT;

struct InputTrampolines {
    set_cursor_pos: SetCursorPosFn,
    get_device_state: Option<GetDeviceStateFn>,
    get_device_data: Option<GetDeviceDataFn>,
}

static TRAMPOLINES: OnceLock<InputTrampolines> = OnceLock::new();
static HOOKS_INSTALLED: AtomicBool = AtomicBool::new(false);
static INTERCEPT_MODE: AtomicU8 = AtomicU8::new(InputInterceptMode::PassThrough as u8);
static MOUSE_DEV_PTR: AtomicUsize = AtomicUsize::new(0);
static KEYBOARD_DEV_PTR: AtomicUsize = AtomicUsize::new(0);
static HOTBAR_INPUT_MASK: AtomicHotbarInputMask = AtomicHotbarInputMask::new();

#[derive(Default, Clone, Copy)]
pub(crate) struct HotbarInputMask {
    keys: [u64; 4],
    mouse_sides: u8,
}

impl HotbarInputMask {
    pub(crate) fn for_profile(profile: &KeybindProfile) -> Self {
        let mut mask = Self::default();
        for (action, key) in profile.actions.iter().zip(profile.keys) {
            if action.is_some() {
                if let Some(key) = key.filter(|key| key.is_single()) {
                    match key.vk() {
                        MOUSE_X1 => {
                            mask.mouse_sides |= 0b01;
                            continue;
                        }
                        MOUSE_X2 => {
                            mask.mouse_sides |= 0b10;
                            continue;
                        }
                        _ => {}
                    }
                    let scan = unsafe { MapVirtualKeyW(u32::from(key.vk()), MAPVK_VK_TO_VSC_EX) };
                    let dik = match scan >> 8 {
                        0 => scan,
                        0xe0 => (scan & 0x7f) | 0x80,
                        _ => continue,
                    };
                    mask.insert(dik);
                }
            }
        }
        mask
    }

    fn insert(&mut self, offset: u32) {
        if offset != 0 && offset < 256 && !protected_scan(offset) {
            self.keys[offset as usize / 64] |= 1 << (offset % 64);
        }
    }

    fn contains(self, offset: u32) -> bool {
        offset < 256 && !protected_scan(offset)
            && self.keys[offset as usize / 64] & (1 << (offset % 64)) != 0
    }

    fn apply(self, state: &mut [u8; 256]) {
        for (word_index, mut word) in self.keys.into_iter().enumerate() {
            while word != 0 {
                let bit = word.trailing_zeros() as usize;
                let offset = word_index * 64 + bit;
                if !protected_scan(offset as u32) {
                    state[offset] = 0;
                }
                word &= word - 1;
            }
        }
    }
}

fn protected_scan(offset: u32) -> bool {
    matches!(offset, DIK_W | DIK_A | DIK_S | DIK_D | DIK_SPACE | DIK_ESCAPE | DIK_G
        | DIK_TAB | DIK_F7 | DIK_F8 | DIK_F9 | DIK_F10 | DIK_F11)
}

fn yields_keyboard(offset: u32) -> bool {
    matches!(offset, DIK_ESCAPE | DIK_G | DIK_F8 | DIK_F10)
}

/// Only Present publishes the mask, once per generation. WndProc and DI8 can invalidate
/// the generation immediately, without racing a late publish from a stale game snapshot.
struct AtomicHotbarInputMask {
    generation: AtomicU64,
    published: AtomicU64,
    words: [AtomicU64; 4],
    mouse_sides: AtomicU8,
}

impl AtomicHotbarInputMask {
    const fn new() -> Self {
        Self {
            generation: AtomicU64::new(1),
            published: AtomicU64::new(0),
            words: [const { AtomicU64::new(0) }; 4],
            mouse_sides: AtomicU8::new(0),
        }
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn suspend(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    fn publish(&self, generation: u64, mask: HotbarInputMask) {
        if self.generation() != generation || self.published.load(Ordering::Relaxed) == generation {
            return;
        }
        for (word, value) in self.words.iter().zip(mask.keys) {
            word.store(value, Ordering::Relaxed);
        }
        self.mouse_sides.store(mask.mouse_sides, Ordering::Relaxed);
        self.published.store(generation, Ordering::Release);
    }

    fn active(&self) -> bool {
        self.published.load(Ordering::Acquire) == self.generation()
    }

    fn snapshot(&self) -> Option<(u64, HotbarInputMask)> {
        let generation = self.generation();
        if self.published.load(Ordering::Acquire) != generation {
            return None;
        }
        let mask = HotbarInputMask {
            keys: self.words.each_ref().map(|word| word.load(Ordering::Relaxed)),
            mouse_sides: self.mouse_sides.load(Ordering::Relaxed),
        };
        (self.generation() == generation).then_some((generation, mask))
    }

    fn active_mouse_sides(&self) -> u8 {
        let generation = self.generation();
        if self.published.load(Ordering::Acquire) != generation {
            return 0;
        }
        let sides = self.mouse_sides.load(Ordering::Relaxed);
        if self.generation() == generation { sides } else { 0 }
    }
}

pub(crate) fn hotbar_input_generation() -> u64 {
    HOTBAR_INPUT_MASK.generation()
}

pub(crate) fn suspend_hotbar_input() {
    HOTBAR_INPUT_MASK.suspend();
}

pub(crate) fn hotbar_input_active() -> bool {
    HOTBAR_INPUT_MASK.active()
}

pub(crate) fn publish_hotbar_input(generation: u64, mask: HotbarInputMask) {
    HOTBAR_INPUT_MASK.publish(generation, mask);
}

// Live diagnostics counters
static SET_CURSOR_POS_BLOCKED: AtomicU64 = AtomicU64::new(0);
static DI8_STATE_MOUSE_CALLS: AtomicU64 = AtomicU64::new(0);
static DI8_DATA_MOUSE_CALLS: AtomicU64 = AtomicU64::new(0);
static DI8_MOUSE_SUPPRESSED: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, Default)]
pub struct InputHookDiagnostics {
    pub hooks_installed: bool,
    pub intercept_mode: u8,
    pub set_cursor_pos_blocked: u64,
    pub di8_state_mouse_calls: u64,
    pub di8_data_mouse_calls: u64,
    pub di8_mouse_suppressed: u64,
}

pub fn set_intercept_mode(mode: InputInterceptMode) {
    INTERCEPT_MODE.store(mode as u8, Ordering::Release);
}

pub fn diagnostics() -> InputHookDiagnostics {
    InputHookDiagnostics {
        hooks_installed: HOOKS_INSTALLED.load(Ordering::Acquire),
        intercept_mode: INTERCEPT_MODE.load(Ordering::Acquire),
        set_cursor_pos_blocked: SET_CURSOR_POS_BLOCKED.load(Ordering::Relaxed),
        di8_state_mouse_calls: DI8_STATE_MOUSE_CALLS.load(Ordering::Relaxed),
        di8_data_mouse_calls: DI8_DATA_MOUSE_CALLS.load(Ordering::Relaxed),
        di8_mouse_suppressed: DI8_MOUSE_SUPPRESSED.load(Ordering::Relaxed),
    }
}

/// Invoke the unhooked original `SetCursorPos` (used when restoring cursor after RMB drag).
pub fn call_orig_set_cursor_pos(x: i32, y: i32) {
    if let Some(t) = TRAMPOLINES.get() {
        unsafe {
            let _ = (t.set_cursor_pos)(x, y);
        }
    }
}

/// Pure mouse-state filter helper (unit-testable).
pub fn apply_mouse_state_filter(state: &mut DIMOUSESTATE, mode: InputInterceptMode) -> bool {
    match mode {
        InputInterceptMode::PassThrough => false,
        InputInterceptMode::MmoFreeCursor => {
            state.lX = 0;
            state.lY = 0;
            state.lZ = 0;
            state.rgbButtons[0] = 0;
            state.rgbButtons[1] = 0;
            state.rgbButtons[2] = 0;
            true
        }
        InputInterceptMode::MmoRmbDrag => {
            // Allow lX / lY camera rotation, suppress LMB/RMB clicks so player doesn't swing or block.
            state.rgbButtons[0] = 0;
            state.rgbButtons[1] = 0;
            true
        }
    }
}

fn filter_mouse_sides(buttons: &mut [u8], sides: u8) -> bool {
    let mut suppressed = false;
    // DIMOUSESTATE reports X1; DIMOUSESTATE2 reports both X1 and X2.
    for (index, button) in buttons.iter_mut().skip(3).take(2).enumerate() {
        if sides & (1 << index) != 0 {
            suppressed |= *button != 0;
            *button = 0;
        }
    }
    suppressed
}

fn keep_mouse_event(mode: InputInterceptMode, sides: u8, offset: u32, data: u32) -> bool {
    let side = match offset {
        DIMOFS_BUTTON3 => 0b01,
        DIMOFS_BUTTON4 => 0b10,
        _ => 0,
    };
    if side != 0 {
        // Match the state path: only occupied side buttons get filtered. Always forward releases.
        return sides & side == 0 || data & 0x80 == 0;
    }
    match mode {
        InputInterceptMode::PassThrough => true,
        InputInterceptMode::MmoFreeCursor => false,
        InputInterceptMode::MmoRmbDrag => !matches!(offset, DIMOFS_BUTTON0 | DIMOFS_BUTTON1 | DIMOFS_BUTTON2),
    }
}

unsafe fn is_dinput_device(this: *mut c_void, cache: &AtomicUsize, device_type: u32) -> bool {
    let raw = this as usize;
    if raw == 0 {
        return false;
    }
    if raw == cache.load(Ordering::Acquire) {
        return true;
    }
    if let Some(dev) = IDirectInputDevice8W::from_raw_borrowed(&this) {
        let mut info = DIDEVICEINSTANCEW::default();
        info.dwSize = mem::size_of::<DIDEVICEINSTANCEW>() as u32;
        if dev.GetDeviceInfo(&mut info).is_ok() && (info.dwDevType & 0xFF) == device_type {
            cache.store(raw, Ordering::Release);
            return true;
        }
    }
    false
}

unsafe extern "system" fn set_cursor_pos_detour(x: i32, y: i32) -> BOOL {
    let orig = TRAMPOLINES.get().unwrap().set_cursor_pos;
    if !overlay::is_faulted() {
        let mode = InputInterceptMode::from_u8(INTERCEPT_MODE.load(Ordering::Acquire));
        if mode == InputInterceptMode::MmoFreeCursor {
            SET_CURSOR_POS_BLOCKED.fetch_add(1, Ordering::Relaxed);
            return BOOL(1);
        }
    }
    orig(x, y)
}

unsafe extern "system" fn get_device_state_detour(
    this: *mut c_void,
    cb_data: u32,
    lpv_data: *mut c_void,
) -> HRESULT {
    let orig = TRAMPOLINES.get().unwrap().get_device_state.unwrap();
    let hr = orig(this, cb_data, lpv_data);
    if hr.is_err() || lpv_data.is_null() || overlay::is_faulted() {
        return hr;
    }

    let is_extended_mouse = cb_data as usize == mem::size_of::<DIMOUSESTATE2>();
    let is_mouse_struct = cb_data as usize == mem::size_of::<DIMOUSESTATE>() || is_extended_mouse;
    let result = panic::catch_unwind(|| {
        if cb_data == 256 && HOTBAR_INPUT_MASK.active()
            && is_dinput_device(this, &KEYBOARD_DEV_PTR, DI8DEVTYPE_KEYBOARD)
        {
            let state = &mut *lpv_data.cast::<[u8; 256]>();
            if [DIK_ESCAPE, DIK_G, DIK_F8, DIK_F10].into_iter().any(|offset| state[offset as usize] & 0x80 != 0) {
                suspend_hotbar_input();
            } else if let Some((generation, mask)) = HOTBAR_INPUT_MASK.snapshot() {
                if HOTBAR_INPUT_MASK.generation() == generation {
                    mask.apply(state);
                }
            }
            return;
        }
        if !is_mouse_struct || !is_dinput_device(this, &MOUSE_DEV_PTR, DI8DEVTYPE_MOUSE) {
            return;
        }
        DI8_STATE_MOUSE_CALLS.fetch_add(1, Ordering::Relaxed);

        let mode = InputInterceptMode::from_u8(INTERCEPT_MODE.load(Ordering::Acquire));
        let mouse = &mut *(lpv_data as *mut DIMOUSESTATE);
        let cursor_filtered = apply_mouse_state_filter(mouse, mode);
        let sides = HOTBAR_INPUT_MASK.active_mouse_sides();
        let sides_filtered = sides != 0 && if is_extended_mouse {
            filter_mouse_sides(&mut (*lpv_data.cast::<DIMOUSESTATE2>()).rgbButtons, sides)
        } else {
            filter_mouse_sides(&mut mouse.rgbButtons, sides)
        };
        if cursor_filtered || sides_filtered {
            DI8_MOUSE_SUPPRESSED.fetch_add(1, Ordering::Relaxed);
        }
    });
    if let Err(payload) = result {
        overlay::trip_fault("IDirectInputDevice8::GetDeviceState", payload);
    }

    hr
}

unsafe extern "system" fn get_device_data_detour(
    this: *mut c_void,
    cb_object_data: u32,
    rgdod: *mut DIDEVICEOBJECTDATA,
    pdw_in_out: *mut u32,
    dw_flags: u32,
) -> HRESULT {
    let orig = TRAMPOLINES.get().unwrap().get_device_data.unwrap();
    let hr = orig(this, cb_object_data, rgdod, pdw_in_out, dw_flags);
    if hr.is_err() || pdw_in_out.is_null() || overlay::is_faulted() {
        return hr;
    }

    let result = panic::catch_unwind(|| {
        let mode = InputInterceptMode::from_u8(INTERCEPT_MODE.load(Ordering::Acquire));
        let count = *pdw_in_out as usize;
        let state_is_valid = !rgdod.is_null() && count > 0 && matches!(cb_object_data as usize,
            n if n == mem::size_of::<DIDEVICEOBJECTDATA>() || n == mem::size_of::<DIDEVICEOBJECTDATA_DX3>());
        if this as usize != MOUSE_DEV_PTR.load(Ordering::Relaxed) && HOTBAR_INPUT_MASK.active()
            && state_is_valid && is_dinput_device(this, &KEYBOARD_DEV_PTR, DI8DEVTYPE_KEYBOARD)
        {
            let base = rgdod.cast::<u8>();
            let stride = cb_object_data as usize;
            let has_yield = (0..count).any(|index| {
                let event = base.add(index * stride).cast::<u32>();
                yields_keyboard(event.read_unaligned()) && event.add(1).read_unaligned() & 0x80 != 0
            });
            if has_yield {
                suspend_hotbar_input();
            } else if let Some((generation, mask)) = HOTBAR_INPUT_MASK.snapshot() {
                if HOTBAR_INPUT_MASK.generation() == generation {
                    // Always forward releases. Native input may have seen the press during yield.
                    *pdw_in_out = retain_events(base, stride, count, |offset, data| {
                        data & 0x80 == 0 || !mask.contains(offset)
                    });
                }
            }
            return;
        }
        let sides = HOTBAR_INPUT_MASK.active_mouse_sides();
        if !state_is_valid || (mode == InputInterceptMode::PassThrough && sides == 0)
            || this as usize == KEYBOARD_DEV_PTR.load(Ordering::Relaxed)
            || !is_dinput_device(this, &MOUSE_DEV_PTR, DI8DEVTYPE_MOUSE)
        {
            return;
        }
        DI8_DATA_MOUSE_CALLS.fetch_add(1, Ordering::Relaxed);

        let kept = retain_events(rgdod.cast(), cb_object_data as usize, count, |offset, data| {
            keep_mouse_event(mode, sides, offset, data)
        });
        if kept as usize != count {
            *pdw_in_out = kept;
            DI8_MOUSE_SUPPRESSED.fetch_add(1, Ordering::Relaxed);
        }
    });
    if let Err(payload) = result {
        overlay::trip_fault("IDirectInputDevice8::GetDeviceData", payload);
    }

    hr
}

/// Compact full records in place; both DI8 and legacy DX3 put dwOfs in the first DWORD.
unsafe fn retain_events(base: *mut u8, stride: usize, count: usize, keep: impl Fn(u32, u32) -> bool) -> u32 {
    let mut write_index = 0;
    for read_index in 0..count {
        let record = base.add(read_index * stride);
        let event = record.cast::<u32>();
        if keep(event.read_unaligned(), event.add(1).read_unaligned()) {
            if write_index != read_index {
                ptr::copy(record, base.add(write_index * stride), stride);
            }
            write_index += 1;
        }
    }
    write_index as u32
}

/// Install the approved input-layer hooks (`SetCursorPos` + DirectInput8 mouse `GetDeviceState`/`GetDeviceData`).
pub fn install_input_hooks(hmodule: HINSTANCE) -> Result<(), String> {
    if HOOKS_INSTALLED.load(Ordering::Acquire) {
        return Ok(());
    }

    unsafe {
        match MH_Initialize() {
            MH_STATUS::MH_OK | MH_STATUS::MH_ERROR_ALREADY_INITIALIZED => {}
            st => return Err(format!("MH_Initialize failed: {st:?}")),
        }

        // 1. Resolve USER32::SetCursorPos
        let user32 = GetModuleHandleW(w!("user32.dll"))
            .map_err(|e| format!("GetModuleHandleW(user32.dll) failed: {e:?}"))?;
        let set_cursor_pos_addr = GetProcAddress(user32, s!("SetCursorPos"))
            .ok_or_else(|| "GetProcAddress(SetCursorPos) returned null".to_string())?
            as *mut c_void;

        let hook_set_cursor = MhHook::new(set_cursor_pos_addr, set_cursor_pos_detour as *mut c_void)
            .map_err(|e| format!("MhHook SetCursorPos failed: {e:?}"))?;
        hook_set_cursor
            .queue_enable()
            .map_err(|e| format!("queue_enable SetCursorPos failed: {e:?}"))?;

        // 2. Resolve IDirectInputDevice8W::GetDeviceState & GetDeviceData via dummy GUID_SysMouse
        let mut di_raw: *mut c_void = ptr::null_mut();
        let mut get_state_tramp: Option<GetDeviceStateFn> = None;
        let mut get_data_tramp: Option<GetDeviceDataFn> = None;
        let mut di_hooks: Vec<MhHook> = Vec::new();

        if DirectInput8Create(hmodule, DIRECTINPUT_VERSION, &IDirectInput8W::IID, &mut di_raw, None)
            .is_ok()
            && !di_raw.is_null()
        {
            let di8 = IDirectInput8W::from_raw(di_raw);
            let mut mouse_opt: Option<IDirectInputDevice8W> = None;
            if di8.CreateDevice(&GUID_SysMouse, &mut mouse_opt, None).is_ok() {
                if let Some(mouse_dev) = mouse_opt {
                    let state_addr = mouse_dev.vtable().GetDeviceState as *mut c_void;
                    let data_addr = mouse_dev.vtable().GetDeviceData as *mut c_void;
                    logging::log_info(&format!(
                        "Resolved DirectInput8 mouse vtable: GetDeviceState={state_addr:p}, GetDeviceData={data_addr:p}"
                    ));
                    let mut keyboard_opt = None;
                    if di8.CreateDevice(&GUID_SysKeyboard, &mut keyboard_opt, None).is_ok() {
                        if let Some(keyboard) = keyboard_opt {
                            let shared = keyboard.vtable().GetDeviceState as *mut c_void == state_addr
                                && keyboard.vtable().GetDeviceData as *mut c_void == data_addr;
                            logging::log_info(&format!("W08d DI8 mouse/keyboard vtable entries shared={shared}"));
                        }
                    }
                    if let Ok(h) = MhHook::new(state_addr, get_device_state_detour as *mut c_void) {
                        if h.queue_enable().is_ok() {
                            get_state_tramp = Some(mem::transmute::<*mut c_void, GetDeviceStateFn>(
                                h.trampoline(),
                            ));
                            di_hooks.push(h);
                        }
                    }
                    if let Ok(h) = MhHook::new(data_addr, get_device_data_detour as *mut c_void) {
                        if h.queue_enable().is_ok() {
                            get_data_tramp = Some(mem::transmute::<*mut c_void, GetDeviceDataFn>(
                                h.trampoline(),
                            ));
                            di_hooks.push(h);
                        }
                    }
                }
            }
        } else {
            logging::log_warn(
                "DirectInput8Create failed during input hook setup; continuing with SetCursorPos hook only",
            );
        }

        let _ = TRAMPOLINES.set(InputTrampolines {
            set_cursor_pos: mem::transmute::<*mut c_void, SetCursorPosFn>(
                hook_set_cursor.trampoline(),
            ),
            get_device_state: get_state_tramp,
            get_device_data: get_data_tramp,
        });

        MH_ApplyQueued()
            .ok()
            .map_err(|e| format!("MH_ApplyQueued(input hooks) failed: {e:?}"))?;

        mem::forget(hook_set_cursor);
        for h in di_hooks {
            mem::forget(h);
        }

        HOOKS_INSTALLED.store(true, Ordering::Release);
    }

    logging::log_info(&format!(
        "Approved input-layer hooks installed: SetCursorPos=true, DI8_GetDeviceState={}, DI8_GetDeviceData={}",
        TRAMPOLINES.get().map(|t| t.get_device_state.is_some()).unwrap_or(false),
        TRAMPOLINES.get().map(|t| t.get_device_data.is_some()).unwrap_or(false),
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_mask_compacts_both_di_formats_and_preserves_protected_keys_and_releases() {
        use windows::Win32::Devices::HumanInterfaceDevice::{DIK_R, DIK_RIGHT};

        let mut mask = HotbarInputMask::default();
        for offset in [DIK_R, DIK_RIGHT, DIK_W, DIK_SPACE, DIK_ESCAPE, DIK_F8, DIK_G, 256] {
            mask.insert(offset);
        }
        let mut state = [0x80; 256];
        mask.apply(&mut state);
        assert_eq!(state.iter().filter(|&&key| key == 0).count(), 2);
        assert_eq!(state[DIK_R as usize], 0);
        assert_eq!(state[DIK_RIGHT as usize], 0);
        for stride in [mem::size_of::<DIDEVICEOBJECTDATA>(), mem::size_of::<DIDEVICEOBJECTDATA_DX3>()] {
            let mut bytes = vec![0u8; 3 * stride];
            for (index, (offset, data)) in [(DIK_R, 0x80u32), (DIK_R, 0), (DIK_W, 0x80)].into_iter().enumerate() {
                let base = index * stride;
                bytes[base..base + 4].copy_from_slice(&offset.to_ne_bytes());
                bytes[base + 4..base + 8].copy_from_slice(&data.to_ne_bytes());
                bytes[base + stride - 1] = index as u8;
            }
            let expected = bytes[stride..].to_vec();
            let kept = unsafe {
                retain_events(bytes.as_mut_ptr(), stride, 3, |offset, data| data & 0x80 == 0 || !mask.contains(offset))
            };
            assert_eq!(kept, 2);
            assert_eq!(&bytes[..2 * stride], expected);
        }
    }

    #[test]
    fn keyboard_mask_yields_immediately_and_rejects_stale_frame_republish() {
        let gate = AtomicHotbarInputMask::new();
        let mut mask = HotbarInputMask::default();
        let dik_q = windows::Win32::Devices::HumanInterfaceDevice::DIK_Q;
        mask.insert(dik_q);
        mask.mouse_sides = 0b11;
        let first_frame = gate.generation();
        assert!(gate.snapshot().is_none());
        gate.publish(first_frame, mask);
        assert!(gate.snapshot().unwrap().1.contains(dik_q));
        assert_eq!(gate.active_mouse_sides(), 0b11);
        for _cause in ["fallback", "native menu", "loading", "F8", "recording", "fault"] {
            let previous_frame = gate.generation();
            gate.suspend();
            assert!(!gate.active());
            assert_eq!(gate.active_mouse_sides(), 0);
            gate.publish(previous_frame, mask);
            assert!(gate.snapshot().is_none());
            gate.publish(gate.generation(), mask);
            assert!(gate.snapshot().unwrap().1.contains(dik_q));
            assert_eq!(gate.active_mouse_sides(), 0b11);
        }
    }

    #[test]
    fn profile_masks_only_occupied_single_keys() {
        use crate::keybinds::{KeyChord, SHIFT, SLOT_COUNT};
        use windows::Win32::Devices::HumanInterfaceDevice::{DIK_E, DIK_Q, DIK_R};
        let mut profile = KeybindProfile { actions: [None; SLOT_COUNT], keys: [None; SLOT_COUNT] };
        profile.actions[0] = Some(10);
        profile.actions[1] = Some(11);
        profile.keys[0] = KeyChord::new(b'R' as u16, 0);
        profile.keys[1] = KeyChord::new(b'E' as u16, SHIFT);
        profile.keys[2] = KeyChord::new(b'Q' as u16, 0);
        let mask = HotbarInputMask::for_profile(&profile);
        assert!(mask.contains(DIK_R));
        assert!(!mask.contains(DIK_E));
        assert!(!mask.contains(DIK_Q));
    }

    #[test]
    fn mouse_side_mask_has_separate_bits_for_occupied_unmodified_bindings() {
        use crate::keybinds::{KeyChord, SHIFT, SLOT_COUNT};

        let mut profile = KeybindProfile { actions: [None; SLOT_COUNT], keys: [None; SLOT_COUNT] };
        profile.keys[0] = KeyChord::new(MOUSE_X1, 0);
        profile.keys[1] = KeyChord::new(MOUSE_X2, SHIFT);
        profile.actions[1] = Some(20);
        assert_eq!(HotbarInputMask::for_profile(&profile).mouse_sides, 0);
        profile.actions[0] = Some(10);
        assert_eq!(HotbarInputMask::for_profile(&profile).mouse_sides, 0b01);
        profile.keys[1] = KeyChord::new(MOUSE_X2, 0);
        profile.actions[0] = None;
        let mask = HotbarInputMask::for_profile(&profile);
        assert_eq!(mask.mouse_sides, 0b10);
        assert_eq!(mask.keys, [0; 4]);
    }

    #[test]
    fn side_button_filters_leave_primary_buttons_and_releases_to_the_existing_routes() {
        let mut short_state = [0x80; 4];
        assert!(!filter_mouse_sides(&mut short_state, 0b10));
        assert!(filter_mouse_sides(&mut short_state, 0b01));
        assert_eq!(short_state, [0x80, 0x80, 0x80, 0]);
        let mut extended = [0x80; 8];
        assert!(filter_mouse_sides(&mut extended, 0b10));
        assert_eq!(extended, [0x80, 0x80, 0x80, 0x80, 0, 0x80, 0x80, 0x80]);

        for mode in [InputInterceptMode::PassThrough, InputInterceptMode::MmoFreeCursor, InputInterceptMode::MmoRmbDrag] {
            assert!(keep_mouse_event(mode, 0, DIMOFS_BUTTON3, 0x80));
            assert!(!keep_mouse_event(mode, 0b01, DIMOFS_BUTTON3, 0x80));
            assert!(keep_mouse_event(mode, 0b01, DIMOFS_BUTTON3, 0));
            assert!(keep_mouse_event(mode, 0b01, DIMOFS_BUTTON4, 0x80));
            assert!(!keep_mouse_event(mode, 0b10, DIMOFS_BUTTON4, 0x80));
            assert_eq!(keep_mouse_event(mode, 0b11, DIMOFS_BUTTON0, 0x80), mode == InputInterceptMode::PassThrough);
        }
    }

    #[test]
    fn mouse_state_filter_respects_all_three_modes() {
        let base = DIMOUSESTATE {
            lX: 25,
            lY: -12,
            lZ: 120,
            rgbButtons: [0x80, 0x80, 0x00, 0x00],
        };

        let mut pass = base;
        assert!(!apply_mouse_state_filter(&mut pass, InputInterceptMode::PassThrough));
        assert_eq!((pass.lX, pass.lY, pass.rgbButtons[0], pass.rgbButtons[1]), (25, -12, 0x80, 0x80));

        let mut free = base;
        assert!(apply_mouse_state_filter(&mut free, InputInterceptMode::MmoFreeCursor));
        assert_eq!((free.lX, free.lY, free.lZ, free.rgbButtons[0], free.rgbButtons[1]), (0, 0, 0, 0, 0));

        let mut drag = base;
        assert!(apply_mouse_state_filter(&mut drag, InputInterceptMode::MmoRmbDrag));
        assert_eq!((drag.lX, drag.lY, drag.rgbButtons[0], drag.rgbButtons[1]), (25, -12, 0, 0));
    }
}
