//! Slot layout and input chords are independent, including on disk.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub const SLOT_COUNT: usize = 36;
pub const SHIFT: u8 = 1;
pub const CTRL: u8 = 2;
pub const ALT: u8 = 4;
// Win32 VK_XBUTTON1 / VK_XBUTTON2. They share the existing on-disk VK encoding.
pub(crate) const MOUSE_X1: u16 = 0x05;
pub(crate) const MOUSE_X2: u16 = 0x06;
pub const CONFIG_FILENAME: &str = "er_ffxiv_keybinds.toml";
const MAX_CONFIG_BYTES: u64 = 64 * 1024;
const CURRENT_LAYOUT_MARKER: &str = "current catalog layout";

pub type ActionId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotbarAction {
    pub id: ActionId,
    pub name: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    vk: u16,
    modifiers: u8,
}

pub fn is_modifier(vk: u16) -> bool {
    matches!(vk, 0x10..=0x12 | 0xa0..=0xa5)
}

pub fn is_menu_key(vk: u16) -> bool {
    matches!(vk, 0x1b | 0x47) // Esc and the stock map key
}

impl KeyChord {
    pub fn new(vk: u16, modifiers: u8) -> Option<Self> {
        // Keyboard and X1/X2 only. Reserve movement, menus, and the three primary mouse buttons.
        let supported = matches!(vk, MOUSE_X1 | MOUSE_X2 | 0x08 | 0x0d | 0x21..=0x28 | 0x2d..=0x2e
            | 0x30..=0x39 | 0x41..=0x5a | 0x60..=0x6f | 0x70..=0x87
            | 0xba..=0xc0 | 0xdb..=0xde | 0xe2);
        let reserved = matches!(vk, 0x41 | 0x44 | 0x53 | 0x57 | 0x76..=0x7a) || is_menu_key(vk);
        (supported && !reserved && modifiers <= (SHIFT | CTRL | ALT))
            .then_some(Self { vk, modifiers })
    }

    pub fn vk(self) -> u16 {
        self.vk
    }

    pub fn is_single(self) -> bool {
        self.modifiers == 0
    }

    fn encode(self) -> u32 {
        u32::from(self.vk) | (u32::from(self.modifiers) << 8)
    }

    fn decode(value: u32) -> Option<Self> {
        if value > 0x7ff {
            return None;
        }
        Self::new((value & 0xff) as u16, (value >> 8) as u8)
    }

    pub fn label(self, compact: bool) -> String {
        let mut label = String::new();
        for (modifier, full, short) in [
            (SHIFT, "Shift+", "S+"),
            (CTRL, "Ctrl+", "C+"),
            (ALT, "Alt+", "A+"),
        ] {
            if self.modifiers & modifier != 0 {
                label.push_str(if compact { short } else { full });
            }
        }
        match self.vk {
            0x30..=0x39 | 0x41..=0x5a => label.push(char::from(self.vk as u8)),
            0x70..=0x87 => label.push_str(&format!("F{}", self.vk - 0x6f)),
            0x60..=0x69 => label.push_str(&format!("Num{}", self.vk - 0x60)),
            MOUSE_X1 | MOUSE_X2 => {
                if !compact {
                    label.push_str("鼠标侧键 ");
                }
                label.push_str(if self.vk == MOUSE_X1 { "X1" } else { "X2" });
            }
            vk => label.push_str(match vk {
                0x08 => "Backspace",
                0x0d => "Enter",
                0x21 => "PgUp",
                0x22 => "PgDn",
                0x23 => "End",
                0x24 => "Home",
                0x25 => "Left",
                0x26 => "Up",
                0x27 => "Right",
                0x28 => "Down",
                0x2d => "Ins",
                0x2e => "Del",
                0x6a => "Num*",
                0x6b => "Num+",
                0x6c => "NumSep",
                0x6d => "Num-",
                0x6e => "Num.",
                0x6f => "Num/",
                0xba => ";",
                0xbb => "=",
                0xbc => ",",
                0xbd => "-",
                0xbe => ".",
                0xbf => "/",
                0xc0 => "`",
                0xdb => "[",
                0xdc => "\\",
                0xdd => "]",
                0xde => "'",
                0xe2 => "OEM102",
                _ => "?",
            }),
        }
        label
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Preset {
    EldenRing,
    Ffxiv,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindProfile {
    pub actions: [Option<ActionId>; SLOT_COUNT],
    pub keys: [Option<KeyChord>; SLOT_COUNT],
}

impl KeybindProfile {
    pub fn defaults(catalog: &[Option<HotbarAction>; SLOT_COUNT]) -> Self {
        let mut profile = Self {
            actions: [None; SLOT_COUNT],
            keys: [None; SLOT_COUNT],
        };
        profile.restore_default_actions(catalog);
        profile.apply_preset(Preset::EldenRing);
        profile
    }

    pub fn restore_default_actions(&mut self, catalog: &[Option<HotbarAction>; SLOT_COUNT]) {
        self.actions = catalog.map(|action| action.map(|action| action.id));
    }

    pub fn apply_preset(&mut self, preset: Preset) {
        let main_keys = match preset {
            Preset::EldenRing => [
                b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'8', b'9', b'0', 0xbd, 0xbb,
            ],
            Preset::Ffxiv => *b"1234QERFZXCV",
        };
        for (index, slot) in self.keys.iter_mut().enumerate() {
            let (row, col) = (index / 12, index % 12);
            // Keep the stock "-" and "=" quick-item shortcuts and the W07b default layout.
            *slot = if matches!(preset, Preset::EldenRing) && row != 1 && col >= 10 {
                None
            } else {
                KeyChord::new(u16::from(main_keys[col]), [CTRL, SHIFT, 0][row])
            };
        }
    }

    pub fn action_for_key(&self, key: KeyChord) -> Option<ActionId> {
        self.keys
            .iter()
            .zip(&self.actions)
            .find_map(|(bound, action)| (*bound == Some(key)).then_some(*action).flatten())
    }

    pub fn conflict(&self, slot: usize, key: KeyChord) -> Option<usize> {
        self.keys
            .iter()
            .enumerate()
            .position(|(index, bound)| index != slot && *bound == Some(key))
    }

    pub fn swap_actions(&mut self, from: usize, to: usize) {
        if from < SLOT_COUNT && to < SLOT_COUNT {
            self.actions.swap(from, to);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SavedProfile {
    profile: KeybindProfile,
    current_layout: bool,
}

impl SavedProfile {
    fn is_legacy_probe(&self, catalog: &[Option<HotbarAction>; SLOT_COUNT]) -> bool {
        !self.current_layout
            && self.profile.actions.iter().flatten().count() <= 4
            && catalog.iter().flatten().count() >= 12
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeybindStore(BTreeMap<u8, SavedProfile>);

impl KeybindStore {
    pub fn for_job(&self, job: u8, catalog: &[Option<HotbarAction>; SLOT_COUNT]) -> KeybindProfile {
        self.for_job_with_replacements(job, catalog, &[])
    }

    pub fn for_job_with_replacements(
        &self,
        job: u8,
        catalog: &[Option<HotbarAction>; SLOT_COUNT],
        replacements: &[(ActionId, ActionId)],
    ) -> KeybindProfile {
        let Some(saved) = self.0.get(&job) else {
            return KeybindProfile::defaults(catalog);
        };
        let mut profile = saved.profile.clone();
        if saved.is_legacy_probe(catalog) {
            profile.restore_default_actions(catalog);
            return profile;
        }
        for slot in &mut profile.actions {
            if let Some(id) = *slot {
                let id = replacements.iter()
                    .find_map(|&(old, new)| (old == id).then_some(new))
                    .unwrap_or(id);
                if !catalog.iter().flatten().any(|action| action.id == id) {
                    *slot = None;
                } else {
                    *slot = Some(id);
                }
            }
        }
        profile
    }

    pub(crate) fn persist_probe_migration(
        &mut self,
        job: u8,
        catalog: &[Option<HotbarAction>; SLOT_COUNT],
        path: &Path,
    ) -> io::Result<()> {
        if self.0.get(&job).is_some_and(|saved| saved.is_legacy_probe(catalog)) {
            let mut next = self.clone();
            next.set(job, self.for_job(job, catalog));
            next.save(path)?;
            *self = next;
        }
        Ok(())
    }

    pub fn set(&mut self, job: u8, profile: KeybindProfile) {
        self.0.insert(job, SavedProfile { profile, current_layout: true });
    }

    pub fn load(path: &Path) -> Self {
        let mut text = String::new();
        let read = File::open(path)
            .and_then(|file| file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text));
        if read.is_ok_and(|size| size as u64 <= MAX_CONFIG_BYTES) {
            Self::parse(&text).unwrap_or_default()
        } else {
            Self::default()
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        crate::config_io::write_config_atomically(path, self.serialize().as_bytes())
    }

    // Strict subset of TOML emitted by this module. Reject the whole file if its schema or any
    // chord is invalid, so partial/corrupt writes cannot arm an unintended native key.
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text
            .lines()
            .map(|line| line.split_once('#').unwrap_or((line, "")))
            .map(|(line, comment)| (line.trim(), comment.trim()))
            .filter(|(line, _)| !line.is_empty());
        if lines.next()?.0 != "version = 1" {
            return None;
        }
        let mut profiles = BTreeMap::new();
        while let Some((header, _)) = lines.next() {
            let job: u8 = header
                .strip_prefix("[job_")?
                .strip_suffix(']')?
                .parse()
                .ok()?;
            let actions = parse_slots(lines.next()?.0, "actions")?.map(|id| (id != 0).then_some(id));
            let (key_line, comment) = lines.next()?;
            let mut keys = [None; SLOT_COUNT];
            for (index, value) in parse_slots(key_line, "keys")?.into_iter().enumerate() {
                if value != 0 {
                    let key = KeyChord::decode(value)?;
                    if keys.contains(&Some(key)) {
                        return None;
                    }
                    keys[index] = Some(key);
                }
            }
            let saved = SavedProfile {
                profile: KeybindProfile { actions, keys },
                current_layout: comment == CURRENT_LAYOUT_MARKER,
            };
            if job == 0
                || profiles.insert(job, saved).is_some()
            {
                return None;
            }
        }
        Some(Self(profiles))
    }

    fn serialize(&self) -> String {
        let mut text = String::from("# Slot order: top row to bottom row. 0 = empty. Keys: VK + (modifier bits << 8).\nversion = 1\n");
        for (job, saved) in &self.0 {
            use std::fmt::Write as _;
            let actions = saved.profile.actions.map(|action| action.unwrap_or(0));
            let keys = saved.profile.keys.map(|chord| chord.map_or(0, KeyChord::encode));
            let _ = write!(text, "\n[job_{job}]\nactions = {actions:?}\nkeys = {keys:?}");
            // A comment preserves compatibility with builds that still read version 1.
            if saved.current_layout {
                let _ = write!(text, " # {CURRENT_LAYOUT_MARKER}");
            }
            text.push('\n');
        }
        text
    }
}

fn parse_slots(line: &str, name: &str) -> Option<[u32; SLOT_COUNT]> {
    let (key, array) = line.split_once('=')?;
    if key.trim() != name {
        return None;
    }
    let mut numbers = array
        .trim()
        .strip_prefix('[')?
        .strip_suffix(']')?
        .split(',');
    let mut slots = [0; SLOT_COUNT];
    for slot in &mut slots {
        *slot = numbers.next()?.trim().parse().ok()?;
    }
    numbers.next().is_none().then_some(slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_persists_once_without_overwriting_later_sparse_edits_or_other_jobs() {
        let catalog = std::array::from_fn(|index| Some(HotbarAction {
            id: index as u32 + 1,
            name: "test",
        }));
        let mut probe = KeybindProfile::defaults(&catalog);
        probe.actions[2..].fill(None);
        probe.keys[0] = KeyChord::new(MOUSE_X1, 0);
        let mut legacy = KeybindStore::default();
        legacy.set(1, probe.clone());
        legacy.0.insert(3, SavedProfile { profile: probe.clone(), current_layout: false });
        let path = std::env::temp_dir().join(format!("era-probe-migration-{}.toml", std::process::id()));
        legacy.save(&path).unwrap();
        let mut store = KeybindStore::load(&path);
        store.persist_probe_migration(3, &catalog, &path).unwrap();
        let disk = KeybindStore::load(&path);
        assert_eq!(disk.0[&3].profile.actions, KeybindProfile::defaults(&catalog).actions);
        assert_eq!(disk.0[&3].profile.keys, probe.keys);
        assert_eq!(disk.for_job(1, &catalog), probe);

        store.set(3, probe.clone());
        store.save(&path).unwrap();
        let mut disk = KeybindStore::load(&path);
        disk.persist_probe_migration(3, &catalog, &path).unwrap();
        assert_eq!(disk.for_job(3, &catalog), probe);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn preset_changes_keys_independently_of_actions() {
        let mut profile = KeybindProfile::defaults(&[None; SLOT_COUNT]);
        let roll_key = KeyChord::new(0x20, SHIFT);
        assert!(roll_key.is_none());
        profile.actions[24] = Some(7477);
        profile.apply_preset(Preset::Ffxiv);
        assert_eq!(profile.actions[24], Some(7477));
        assert_eq!(
            profile.action_for_key(KeyChord::new(b'1' as u16, 0).unwrap()),
            Some(7477)
        );
        assert_eq!(profile.keys[28], KeyChord::new(b'Q' as u16, 0));
    }

    #[test]
    fn shortcuts_reject_protected_keys_with_any_modifier() {
        for vk in [
            1,
            2,
            4,
            b'W' as u16,
            0x41,
            0x53,
            0x44,
            0x20,
            0x1b,
            0x09,
            0x47,
            0x76,
            0x77,
            0x78,
            0x79,
            0x7a,
        ] {
            for modifiers in 0..=7 {
                assert!(
                    KeyChord::new(vk, modifiers).is_none(),
                    "{vk:#x}, {modifiers}"
                );
            }
        }
        assert_eq!(
            KeyChord::new(b'Q' as u16, SHIFT | CTRL | ALT)
                .unwrap()
                .label(false),
            "Shift+Ctrl+Alt+Q"
        );
    }

    #[test]
    fn round_trip_cleared_slots_and_chords_then_fallback_on_corruption() {
        let mut catalog = [None; SLOT_COUNT];
        catalog[24] = Some(HotbarAction {
            id: 7477,
            name: "刃风",
        });
        let mut profile = KeybindProfile::defaults(&catalog);
        profile.swap_actions(24, 10);
        profile.keys[10] = KeyChord::new(b'E' as u16, CTRL | ALT);
        profile.keys[24] = None;
        let mut store = KeybindStore::default();
        store.set(1, profile.clone());
        let path = std::env::temp_dir().join(format!(
            "w08d-keybind-roundtrip-{}.toml",
            std::process::id()
        ));
        assert_eq!(
            KeybindStore::load(&path).for_job(1, &catalog),
            KeybindProfile::defaults(&catalog)
        );
        store.save(&path).unwrap();
        assert_eq!(KeybindStore::load(&path).for_job(1, &catalog), profile);
        profile.keys[24] = KeyChord::new(b'R' as u16, 0);
        profile.actions[24] = catalog[24].map(|action| action.id);
        store.set(1, profile.clone());
        store.save(&path).unwrap();
        assert_eq!(KeybindStore::load(&path).for_job(1, &catalog), profile);
        std::fs::write(&path, "[job_1]\nkeys = [32]").unwrap();
        assert_eq!(
            KeybindStore::load(&path).for_job(1, &catalog),
            KeybindProfile::defaults(&catalog)
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn mouse_side_buttons_round_trip_and_match_exact_modifiers() {
        let mut profile = KeybindProfile::defaults(&[None; SLOT_COUNT]);
        let x1 = KeyChord::new(0x05, 0).expect("mouse X1");
        let x2 = KeyChord::new(0x06, SHIFT | CTRL | ALT).expect("modified mouse X2");
        profile.actions[0] = Some(10);
        profile.actions[1] = Some(20);
        profile.keys[0] = Some(x1);
        profile.keys[1] = Some(x2);
        assert_eq!(profile.action_for_key(x1), Some(10));
        assert_eq!(profile.action_for_key(x2), Some(20));
        assert_eq!(profile.action_for_key(KeyChord::new(0x06, 0).unwrap()), None);
        assert_eq!(profile.conflict(2, x1), Some(0));
        assert_eq!(x1.label(true), "X1");
        assert_eq!(x2.label(false), "Shift+Ctrl+Alt+鼠标侧键 X2");

        let mut store = KeybindStore::default();
        store.set(1, profile);
        assert_eq!(KeybindStore::parse(&store.serialize()), Some(store));
    }

    #[test]
    fn duplicate_and_protected_chords_in_disk_config_do_not_load() {
        let mut store = KeybindStore::default();
        let mut profile = KeybindProfile::defaults(&[None; SLOT_COUNT]);
        profile.keys[0] = profile.keys[1];
        assert_eq!(profile.conflict(0, profile.keys[0].unwrap()), Some(1));
        store.set(1, profile);
        assert!(KeybindStore::parse(&store.serialize()).is_none());
        let mut profile = KeybindProfile::defaults(&[None; SLOT_COUNT]);
        profile.keys[0] = Some(KeyChord {
            vk: 0x20,
            modifiers: ALT,
        });
        store.set(1, profile);
        assert!(KeybindStore::parse(&store.serialize()).is_none());
    }
}
