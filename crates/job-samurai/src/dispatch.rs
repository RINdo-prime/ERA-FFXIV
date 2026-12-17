//! Unified `dispatch_action` request types, default skill layout (3×12),
//! and lock-guarded cross-thread action queue (`W01a`–`W07b`).

use std::collections::VecDeque;

use parking_lot::Mutex;

use crate::samurai::{QuickItemKind, SamSkill};
use er_ffxiv_core::keybinds::{HotbarAction, SLOT_COUNT};
pub use er_ffxiv_core::plugin::ActionSource;
use er_ffxiv_core::plugin::HotkeyInput;

/// Extra top row (Row 3) of 3×12 Samurai hotbar (`Ctrl+1` .. `Ctrl+0`):
/// Restored Kaiten, 6.0/7.0 Ogi/Zanshin, Single-Player Limit Break, and 6 Melee Role Actions.
pub const HOTBAR_ROW_EXTRA: [Option<SamSkill>; 12] = [
    Some(SamSkill::HissatsuKaiten),
    Some(SamSkill::OgiNamikiri),
    Some(SamSkill::Zanshin),
    Some(SamSkill::LimitBreak),
    Some(SamSkill::SecondWind),
    Some(SamSkill::Bloodbath),
    Some(SamSkill::TrueNorth),
    Some(SamSkill::ArmsLength),
    Some(SamSkill::Feint),
    Some(SamSkill::LegSweep),
    None,
    None,
];

/// Middle row (Row 2) of the default 3×12 Samurai bar (`Shift+1` .. `Shift+=`).
pub const HOTBAR_ROW_TOP: [Option<SamSkill>; 12] = [
    Some(SamSkill::Fuga),
    Some(SamSkill::Mangetsu),
    Some(SamSkill::Oka),
    Some(SamSkill::MeikyoShisui),
    Some(SamSkill::Ikishoten),
    Some(SamSkill::Shoha),
    Some(SamSkill::ThirdEye),
    Some(SamSkill::HissatsuKyuten),
    Some(SamSkill::HissatsuGyoten),
    Some(SamSkill::HissatsuYaten),
    Some(SamSkill::HissatsuGuren),
    Some(SamSkill::HissatsuSenei),
];

/// Bottom row (Row 1) of 3×12 Samurai skill hotbar (`1` .. `0` + 2 symmetric empty beveled slots).
pub const HOTBAR_ROW_BOTTOM: [Option<SamSkill>; 12] = [
    Some(SamSkill::Hakaze),
    Some(SamSkill::Jinpu),
    Some(SamSkill::Gekko),
    Some(SamSkill::Shifu),
    Some(SamSkill::Kasha),
    Some(SamSkill::Yukikaze),
    Some(SamSkill::Iaijutsu),
    Some(SamSkill::TsubameGaeshi),
    Some(SamSkill::Enpi),
    Some(SamSkill::HissatsuShinten),
    None,
    None,
];

/// Unified action request handled by `dispatch_action` for BOTH Samurai skills and Elden Ring items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionRequest {
    SamuraiSkill(SamSkill),
    NativeQuickItemSlot(usize),
    NativeQuickItemKind(QuickItemKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingAction {
    pub source: ActionSource,
    pub request: ActionRequest,
}

pub fn hotbar_catalog() -> [Option<HotbarAction>; SLOT_COUNT] {
    let rows = [HOTBAR_ROW_EXTRA, HOTBAR_ROW_TOP, HOTBAR_ROW_BOTTOM];
    std::array::from_fn(|slot| {
        rows[slot / 12][slot % 12].map(|skill| {
            let meta = skill.meta();
            HotbarAction {
                id: meta.action_id,
                name: meta.name_cn,
            }
        })
    })
}

pub fn quick_item_hotkey(key: HotkeyInput) -> Option<ActionRequest> {
    if key.shift || key.ctrl || key.alt {
        return None;
    }
    let kind = match key.vk {
        0xbd => QuickItemKind::CrimsonFlask,
        0xbb => QuickItemKind::CeruleanFlask,
        _ => return None,
    };
    Some(ActionRequest::NativeQuickItemKind(kind))
}

/// Bounded queue transferring WndProc keydown requests to the render/update tick.
pub struct ActionQueue {
    inner: Mutex<VecDeque<PendingAction>>,
}

impl Default for ActionQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl ActionQueue {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(VecDeque::with_capacity(16)),
        }
    }

    pub fn push(&self, action: PendingAction) {
        if let Some(mut guard) = self.inner.try_lock() {
            if guard.len() >= 16 {
                guard.pop_front();
            }
            guard.push_back(action);
        }
    }

    pub fn drain(&self) -> Vec<PendingAction> {
        let mut guard = self.inner.lock();
        guard.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn default_profile_routes_every_samurai_skill_through_its_stable_action_id() {
        use er_ffxiv_core::keybinds::KeybindProfile;

        let catalog = hotbar_catalog();
        let profile = KeybindProfile::defaults(&catalog);
        let mut seen = [false; SamSkill::ALL.len()];
        for (slot, action) in catalog.into_iter().enumerate() {
            if let Some(action) = action {
                let skill = SamSkill::from_action_id(action.id).expect("dispatchable base action");
                assert!(!std::mem::replace(&mut seen[skill.index()], true));
                assert_eq!(
                    profile.action_for_key(profile.keys[slot].expect("default chord")),
                    Some(action.id)
                );
            }
        }
        assert!(seen.into_iter().all(|present| present));

        for (vk, kind) in [
            (0xbd, QuickItemKind::CrimsonFlask),
            (0xbb, QuickItemKind::CeruleanFlask),
        ] {
            let key = HotkeyInput {
                vk,
                shift: false,
                ctrl: false,
                alt: false,
            };
            assert_eq!(
                quick_item_hotkey(key),
                Some(ActionRequest::NativeQuickItemKind(kind))
            );
            assert_eq!(quick_item_hotkey(HotkeyInput { alt: true, ..key }), None);
        }
    }

    #[test]
    fn action_queue_preserves_order_and_bounds_size() {
        let q = ActionQueue::new();
        for i in 0..20usize {
            q.push(PendingAction {
                source: ActionSource::Hotkey,
                request: ActionRequest::NativeQuickItemSlot(i),
            });
        }
        let drained = q.drain();
        assert_eq!(drained.len(), 16);
        assert_eq!(drained[0].request, ActionRequest::NativeQuickItemSlot(4));
        assert_eq!(drained[15].request, ActionRequest::NativeQuickItemSlot(19));
        assert!(q.drain().is_empty());
    }

    #[test]
    fn hotbar_3x12_contains_every_samurai_skill_exactly_once() {
        let mut seen = HashSet::new();
        for skill in HOTBAR_ROW_EXTRA
            .iter()
            .chain(HOTBAR_ROW_TOP.iter())
            .chain(HOTBAR_ROW_BOTTOM.iter())
            .flatten()
            .copied()
        {
            assert!(seen.insert(skill), "duplicate skill on hotbar: {skill:?}");
        }
        assert_eq!(seen.len(), SamSkill::ALL.len());
        for skill in SamSkill::ALL {
            assert!(
                seen.contains(&skill),
                "missing skill on 3x12 hotbar: {skill:?}"
            );
        }
    }
}
