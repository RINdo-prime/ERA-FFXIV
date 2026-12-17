//! Game-state policy and the reversible lease on the native music-volume byte.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eldenring::cs::{BlockId, GameDataMan, GameMan, GameSettings};
use fromsoftware_shared::FromStatic;
use imgui::Ui;

use super::bgm_catalog::{track_by_row, Cue, Theme};
use super::bgm_chronicle::{boss_exclusive, resolve_chronicle_track, BossExclusive, Expansion};
use super::bgm_deck::{worker, BgmBridge, ConfigWrite};
use super::config::{AudioPreferences, BgmPreferences};
use crate::game_state::{BossMusicTag, MusicSnapshot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Zone {
    #[default]
    Unknown,
    Roundtable,
    Limgrave,
    Liurnia,
    Caelid,
    Altus,
    Mountaintops,
    Underground,
    Shadow,
    Cave,
}

impl Zone {
    fn name(self) -> &'static str {
        match self {
            Self::Unknown => "交界地",
            Self::Roundtable => "圆桌厅堂",
            Self::Limgrave => "宁姆格福",
            Self::Liurnia => "利耶尼亚／学院",
            Self::Caelid => "盖利德",
            Self::Altus => "亚坛高原／王城",
            Self::Mountaintops => "巨人山顶／圣树",
            Self::Underground => "地底／永恒之城",
            Self::Shadow => "幽影之地",
            Self::Cave => "洞窟／墓地",
        }
    }

    fn cue(self) -> Cue {
        match self {
            Self::Unknown | Self::Limgrave => Cue::Limgrave,
            Self::Roundtable => Cue::Roundtable,
            Self::Liurnia => Cue::Liurnia,
            Self::Caelid => Cue::Caelid,
            Self::Altus => Cue::Altus,
            Self::Mountaintops => Cue::Mountaintops,
            Self::Underground => Cue::Underground,
            Self::Shadow => Cue::Shadow,
            Self::Cave => Cue::Cave,
        }
    }

    pub(crate) const fn surface_expansion(self) -> Option<Expansion> {
        match self {
            Self::Limgrave => Some(Expansion::Arr),
            Self::Altus => Some(Expansion::Heavensward),
            Self::Caelid => Some(Expansion::Stormblood),
            Self::Liurnia => Some(Expansion::Shadowbringers),
            Self::Mountaintops => Some(Expansion::Endwalker),
            Self::Shadow => Some(Expansion::Dawntrail),
            Self::Unknown | Self::Roundtable | Self::Underground | Self::Cave => None,
        }
    }

    pub(crate) fn expansion(self, last_surface: Option<Zone>, snapshot: MusicSnapshot) -> Expansion {
        match self {
            Self::Unknown | Self::Limgrave => Expansion::Arr,
            Self::Altus => Expansion::Heavensward,
            Self::Caelid => Expansion::Stormblood,
            Self::Liurnia | Self::Roundtable | Self::Underground => Expansion::Shadowbringers,
            Self::Mountaintops => Expansion::Endwalker,
            Self::Shadow => Expansion::Dawntrail,
            Self::Cave => last_surface
                .and_then(Self::surface_expansion)
                .or_else(|| surface_zone_from_names(snapshot).and_then(Self::surface_expansion))
                .unwrap_or(Expansion::Shadowbringers),
        }
    }
}

fn surface_zone_from_names(snapshot: MusicSnapshot) -> Option<Zone> {
    named_zone(snapshot.map_place_name_id.max(0) as u32)
        .filter(|z| z.surface_expansion().is_some())
        .or_else(|| {
            named_zone(snapshot.current_play_region_id).filter(|z| z.surface_expansion().is_some())
        })
        .or_else(|| {
            named_zone(snapshot.save_map_name_id.max(0) as u32)
                .filter(|z| z.surface_expansion().is_some())
        })
}

fn named_zone(mut id: u32) -> Option<Zone> {
    // PlaceName FMG uses five-digit area labels, six-digit Sites of Grace and seven-digit subareas.
    // Handle the independent world-map layer name rows before interpreting the prefix.
    match id {
        8_000_000..=8_000_399 => return Some(Zone::Limgrave),
        8_000_400..=8_000_799 => return Some(Zone::Liurnia),
        8_000_800..=8_000_899 => return Some(Zone::Altus),
        8_000_900..=8_001_199 => return Some(Zone::Caelid),
        8_001_200..=8_001_999 => return Some(Zone::Mountaintops),
        8_010_000..=8_010_999 => return Some(Zone::Underground),
        _ => {}
    }
    if id >= 8_000_000 {
        return None;
    }
    while id >= 100_000 {
        id /= 10;
    }
    match id / 1000 {
        61 => Some(Zone::Limgrave),
        62 => Some(Zone::Liurnia),
        63 => Some(Zone::Altus),
        64 => Some(Zone::Caelid),
        65 => Some(Zone::Mountaintops),
        66 => Some(Zone::Underground),
        68..=69 => Some(Zone::Shadow),
        _ => None,
    }
}

fn tile_zone(block: BlockId) -> Option<Zone> {
    // Fallback for reported tiles while FieldArea names are unavailable. Larger map pieces use
    // progressively coarser coordinates. Region boundary points are disambiguated by FieldArea.
    if block.index() & 0x0f > 2 {
        return None;
    }
    let shift = block.index() & 0x0f;
    let x = u16::from(block.block()) << shift;
    let y = u16::from(block.region()) << shift;
    match (x, y) {
        (46..=55, 51..=59) => Some(Zone::Mountaintops),
        (47..=55, 34..=43) => Some(Zone::Caelid),
        (37..=46, 31..=39) => Some(Zone::Limgrave),
        (31..=42, 40..=49) => Some(Zone::Liurnia),
        (34..=49, 46..=54) => Some(Zone::Altus),
        _ => None,
    }
}

pub fn identify_zone(snapshot: MusicSnapshot) -> Zone {
    let block = snapshot.block;
    let fixed = block.and_then(|id| match (id.area(), id.block()) {
        (11, 10) => Some(Zone::Roundtable),
        (30..=32 | 40..=43, _) => Some(Zone::Cave),
        (10, _) => Some(Zone::Limgrave),
        (11 | 16, _) => Some(Zone::Altus),
        (12 | 35, _) => Some(Zone::Underground),
        (13 | 15, _) => Some(Zone::Mountaintops),
        (14, _) => Some(Zone::Liurnia),
        (18, _) => Some(Zone::Cave),
        (20..=28 | 61, _) => Some(Zone::Shadow),
        (34, 10) => Some(Zone::Limgrave),
        (34, 11) => Some(Zone::Liurnia),
        (34, 12 | 14) => Some(Zone::Altus),
        (34, 13 | 15) => Some(Zone::Caelid),
        _ => None,
    });
    fixed
        .or_else(|| named_zone(snapshot.map_place_name_id.max(0) as u32))
        .or_else(|| named_zone(snapshot.current_play_region_id))
        .or_else(|| named_zone(snapshot.save_map_name_id.max(0) as u32))
        .or_else(|| block.filter(|id| id.area() == 60).and_then(tile_zone))
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum State {
    #[default]
    Silence,
    Explore,
    Combat,
    Boss1,
    Boss2,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Silence => "暂停替换",
            Self::Explore => "探索",
            Self::Combat => "野外战斗",
            Self::Boss1 => "BOSS 战 · 一阶段",
            Self::Boss2 => "BOSS 战 · 二阶段",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BossKind {
    Normal,
    Remembrance,
    Finale,
}

fn boss_kind(id: i32) -> BossKind {
    // NpcName and NpcName_dlc01 FMG text IDs as reported in BossHealthDisplayEntry.
    match id {
        902_190_000 | 902_200_000 | 905_220_000..=905_220_001 => BossKind::Finale,
        902_030_000..=902_030_001
        | 902_110_000..=902_110_001
        | 902_120_000..=902_120_001
        | 902_130_002..=902_130_003
        | 904_510_000
        | 904_520_000
        | 904_620_001
        | 904_670_001
        | 904_710_000..=904_710_001
        | 904_720_000..=904_720_001
        | 904_730_000
        | 904_750_000
        | 904_760_000
        | 904_800_000
        | 905_000_000
        | 905_020_000
        | 905_030_000
        | 905_051_000
        | 905_120_000
        | 905_130_000..=905_130_001
        | 905_200_000
        | 905_210_000
        | 905_230_000..=905_230_002
        | 905_300_000 => BossKind::Remembrance,
        _ => BossKind::Normal,
    }
}

fn explicit_phase_two(id: i32) -> bool {
    matches!(
        id,
        902_030_001
            | 902_110_001
            | 902_120_001
            | 902_200_000
            | 904_710_001
            | 904_720_001
            | 905_130_001
            | 905_220_001
            | 905_230_001..=905_230_002
    )
}

/// Bosses with a dedicated Phase 2 FMG ID must never transition early on `hp <= 55%` in Phase 1.
pub(crate) fn has_explicit_phase_two(id: i32) -> bool {
    matches!(
        id,
        902_030_000..=902_030_001
            | 902_110_000..=902_110_001
            | 902_120_000..=902_120_001
            | 902_190_000
            | 902_200_000
            | 904_710_000..=904_710_001
            | 904_720_000..=904_720_001
            | 905_130_000..=905_130_001
            | 905_220_000..=905_220_001
            | 905_230_000..=905_230_002
    )
}

const MENU_GRACE_SECONDS: f32 = 1.2;
const MENU_RESUME_DELAY_SECONDS: f32 = 0.8;
const BOSS_DROPOUT_GRACE_SECONDS: f32 = 1.8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Selection {
    pub state: State,
    pub cue: Option<Cue>,
    pub expansion: Expansion,
    pub track_row: u32,
    pub exclusive_boss: Option<&'static str>,
}

#[derive(Default)]
struct Scene {
    last_single_boss: Option<(i32, u64)>,
    active_exclusive: Option<&'static BossExclusive>,
    last_surface_zone: Option<Zone>,
    phase_two: bool,
    boss_output: Option<(State, Cue)>,
    boss_zone: Option<Zone>,
    boss_dropout_elapsed: f32,
    combat_entry: f32,
    combat_remaining: f32,
    defeat_remaining: f32,
    last_banner: i32,
    active_session: bool,
    menu_open_elapsed: f32,
    menu_resume_cooldown: f32,
    last_active_output: Option<(State, Cue)>,
}

#[derive(Clone, Copy, Default)]
pub struct DirectorInput {
    pub snapshot: MusicSnapshot,
    pub in_world: bool,
    pub menu_open: bool,
    pub popup_open: bool,
    pub loading_or_cutscene: bool,
    pub is_ffxiv_job: bool,
    pub hud_hidden: bool,
    pub combat_evidence: bool,
    pub dt: f32,
}

impl DirectorInput {
    fn hard_takeover_allowed(self, prefs: BgmPreferences) -> bool {
        prefs.enabled
            && self.in_world
            && !self.popup_open
            && !self.loading_or_cutscene
            && !self.snapshot.save_requested
            && !self.snapshot.player_dead
            && !self.hud_hidden
            && (self.is_ffxiv_job || prefs.keep_on_vanilla_weapon)
    }

    #[cfg(test)]
    fn can_take_over(self, prefs: BgmPreferences) -> bool {
        self.hard_takeover_allowed(prefs) && !self.menu_open
    }
}

impl Scene {
    fn clear_boss_state(&mut self) {
        self.phase_two = false;
        self.last_single_boss = None;
        self.active_exclusive = None;
        self.boss_output = None;
        self.boss_zone = None;
        self.boss_dropout_elapsed = 0.0;
    }

    fn update_boss(&mut self, bosses: [BossMusicTag; 3]) -> BossKind {
        let mut kind = BossKind::Normal;
        let mut live = bosses
            .into_iter()
            .filter(|tag| tag.hp > 0 && tag.hp_max > 0);
        let first = live.next();
        let second = live.next();
        if let Some(tag) = first.filter(|_| second.is_none()) {
            if let Some((fmg, name)) = self.last_single_boss {
                self.phase_two |= (fmg > 0 && tag.fmg_id > 0 && fmg != tag.fmg_id)
                    || (name != 0 && tag.name_key != 0 && name != tag.name_key);
            }
            self.last_single_boss = Some((tag.fmg_id, tag.name_key));
        } else if second.is_some() {
            self.last_single_boss = None;
        }
        for tag in first.into_iter().chain(second).chain(live) {
            if let Some(exclusive) = boss_exclusive(tag.fmg_id) {
                self.active_exclusive = Some(exclusive);
            }
            let boss = boss_kind(tag.fmg_id);
            kind = kind.max(boss);
            let hp_phase_two = boss != BossKind::Normal
                && !has_explicit_phase_two(tag.fmg_id)
                && u64::from(tag.hp) * 100 <= u64::from(tag.hp_max) * 55;
            self.phase_two |= explicit_phase_two(tag.fmg_id) || hp_phase_two;
        }
        kind
    }

    fn select(
        &mut self,
        input: DirectorInput,
        prefs: BgmPreferences,
        zone: Zone,
    ) -> (State, Option<Cue>) {
        let dt = if input.dt.is_finite() {
            input.dt.max(0.0)
        } else {
            0.0
        };
        if !input.in_world {
            self.last_surface_zone = None;
        } else if zone.surface_expansion().is_some() {
            self.last_surface_zone = Some(zone);
        }

        let snapshot = input.snapshot;
        let banner_changed = snapshot.banner != self.last_banner;
        self.last_banner = snapshot.banner;
        if banner_changed && matches!(snapshot.banner, 1..=4 | 22..=25) {
            self.defeat_remaining = 2.0;
        }
        self.defeat_remaining = (self.defeat_remaining - dt).max(0.0);
        let boss_hard_reset =
            self.defeat_remaining > 0.0 || !input.in_world || snapshot.player_dead;
        let boss_effective = if boss_hard_reset {
            self.clear_boss_state();
            false
        } else if snapshot.boss_active {
            self.boss_dropout_elapsed = 0.0;
            true
        } else if self.boss_output.is_some()
            && !input.loading_or_cutscene
            && snapshot.block.is_some()
            && self.boss_zone == Some(zone)
        {
            self.boss_dropout_elapsed += dt;
            if self.boss_dropout_elapsed < BOSS_DROPOUT_GRACE_SECONDS {
                true
            } else {
                self.clear_boss_state();
                false
            }
        } else {
            self.clear_boss_state();
            false
        };

        let hard_blocked = !input.hard_takeover_allowed(prefs)
            || matches!(snapshot.banner, 5 | 42)
            || self.defeat_remaining > 0.0;
        if hard_blocked {
            let suspended_by_popup = input.popup_open
                && prefs.enabled
                && input.in_world
                && !input.loading_or_cutscene
                && !snapshot.save_requested
                && !snapshot.player_dead
                && !input.hud_hidden
                && (input.is_ffxiv_job || prefs.keep_on_vanilla_weapon);
            self.active_session = false;
            self.last_active_output = None;
            self.menu_open_elapsed = 0.0;
            self.combat_entry = 0.0;
            self.combat_remaining = 0.0;
            self.menu_resume_cooldown = if suspended_by_popup {
                MENU_RESUME_DELAY_SECONDS
            } else {
                0.0
            };
            return (State::Silence, None);
        }

        if input.menu_open {
            if self.active_session {
                self.menu_open_elapsed += dt;
                if self.menu_open_elapsed < MENU_GRACE_SECONDS {
                    if let Some((state, cue)) = self.last_active_output {
                        let boss_matches =
                            boss_effective == matches!(state, State::Boss1 | State::Boss2);
                        if boss_matches {
                            return (state, Some(cue));
                        }
                    }
                }
            }
            self.active_session = false;
            self.last_active_output = None;
            self.combat_entry = 0.0;
            self.combat_remaining = 0.0;
            self.menu_resume_cooldown = MENU_RESUME_DELAY_SECONDS;
            return (State::Silence, None);
        }

        self.menu_open_elapsed = 0.0;
        if self.menu_resume_cooldown > 0.0 {
            if boss_effective {
                self.menu_resume_cooldown = 0.0;
            } else {
                self.menu_resume_cooldown = (self.menu_resume_cooldown - dt).max(0.0);
                if self.menu_resume_cooldown > 0.0 {
                    return (State::Silence, None);
                }
            }
        }

        let output = if snapshot.boss_active {
            self.combat_entry = 0.0;
            self.combat_remaining = 0.0;
            let kind = self.update_boss(snapshot.bosses);
            let boss_out = if self.phase_two {
                (State::Boss2, Cue::Climax)
            } else {
                let cue = if kind == BossKind::Normal {
                    Cue::Boss
                } else {
                    Cue::Remembrance
                };
                (State::Boss1, cue)
            };
            self.boss_output = Some(boss_out);
            self.boss_zone = Some(zone);
            boss_out
        } else if let Some(held) = self.boss_output.filter(|_| boss_effective) {
            self.combat_entry = 0.0;
            self.combat_remaining = 0.0;
            held
        } else {
            let overworld = snapshot
                .block
                .is_some_and(|id| matches!(id.area(), 60 | 61));
            if prefs.overworld_combat && overworld {
                self.combat_entry = if input.combat_evidence {
                    self.combat_entry + dt
                } else {
                    0.0
                };
                self.combat_remaining = if self.combat_entry >= 0.45 {
                    7.0
                } else {
                    (self.combat_remaining - dt).max(0.0)
                };
                if self.combat_remaining > 0.0 {
                    (State::Combat, Cue::Combat)
                } else {
                    (State::Explore, zone.cue())
                }
            } else {
                self.combat_entry = 0.0;
                self.combat_remaining = 0.0;
                (State::Explore, zone.cue())
            }
        };
        self.active_session = true;
        self.last_active_output = Some(output);
        (output.0, Some(output.1))
    }

    fn resolve(
        &mut self,
        input: DirectorInput,
        prefs: BgmPreferences,
        zone: Zone,
    ) -> Selection {
        let (state, cue) = self.select(input, prefs, zone);
        let expansion = zone.expansion(self.last_surface_zone, input.snapshot);
        let Some(cue) = cue else {
            return Selection {
                state,
                cue: None,
                expansion,
                track_row: 0,
                exclusive_boss: None,
            };
        };
        let (track, exclusive_boss) = if prefs.theme == Theme::ExpansionChronicle {
            resolve_chronicle_track(cue, expansion, self.active_exclusive, self.phase_two)
        } else {
            (prefs.theme.track(cue), None)
        };
        Selection {
            state,
            cue: Some(cue),
            expansion,
            track_row: track.row,
            exclusive_boss,
        }
    }
}

trait MusicVolume {
    fn read(&self) -> Option<u8>;
    fn replace(&self, expected: u8, value: u8) -> bool;
    fn clear_marker(&self) {}
}

const NO_LEASE: u8 = u8::MAX;
static ORIGINAL_VOLUME: AtomicU8 = AtomicU8::new(NO_LEASE);

struct NativeVolume;

fn native_music_cell() -> Option<*mut u8> {
    let data = GameDataMan::instance_ptr().ok()?;
    if data.is_null() {
        return None;
    }
    // OwnedPtr is a C++ pointer, which can be null during startup despite the Rust type.
    let settings = unsafe {
        std::ptr::addr_of!((*data).game_settings)
            .cast::<usize>()
            .read_volatile()
    };
    if !(0x10000..0x0000_7fff_ffff_0000).contains(&settings)
        || settings % std::mem::align_of::<GameSettings>() != 0
    {
        return None;
    }
    const _: () = assert!(std::mem::offset_of!(GameSettings, music_volume) == 4);
    Some(unsafe { std::ptr::addr_of_mut!((*(settings as *mut GameSettings)).music_volume) })
}

impl MusicVolume for NativeVolume {
    fn read(&self) -> Option<u8> {
        let value = unsafe { native_music_cell()?.read_volatile() };
        (value <= 10).then_some(value)
    }

    fn replace(&self, expected: u8, value: u8) -> bool {
        let Some(cell) = native_music_cell() else {
            return false;
        };
        unsafe {
            if value == 0 && GameMan::instance().map_or(true, |game| game.save_requested) {
                return false;
            }
            if cell.read_volatile() != expected {
                return false;
            }
            if value == 0 && expected > 0 {
                ORIGINAL_VOLUME.store(expected, Ordering::Release);
            }
            cell.write_volatile(value);
            if value != 0 {
                self.clear_marker();
            }
        }
        true
    }

    fn clear_marker(&self) {
        ORIGINAL_VOLUME.store(NO_LEASE, Ordering::Release);
    }
}

/// The lease is published after resolving GameDataMan, so its RVA and program base
/// are already initialized. Restoring a positive value bypasses the save-state query.
pub fn restore_native_music_on_detach() {
    let original = ORIGINAL_VOLUME.load(Ordering::Acquire);
    if (1..=10).contains(&original) {
        let _ = NativeVolume.replace(0, original);
    }
}

#[derive(Default)]
struct VolumeLease {
    original: Option<u8>,
    recover_pending: bool,
}

impl VolumeLease {
    fn recover(&mut self, volume: &impl MusicVolume, prefs: &mut BgmPreferences) -> bool {
        if !self.recover_pending {
            return true;
        }
        let Some(current) = volume.read() else {
            return false;
        };
        if let Some(backup) = prefs.vanilla_music_volume_backup.filter(|_| current == 0) {
            if !volume.replace(0, backup) {
                return false;
            }
        }
        self.recover_pending = false;
        prefs.vanilla_music_volume_claimed = false;
        false
    }

    fn release(&mut self, volume: &impl MusicVolume, prefs: &mut BgmPreferences) {
        if let Some(original) = self.original {
            match volume.read() {
                Some(0) if !volume.replace(0, original) => return,
                None => return,
                _ => {}
            }
            self.original = None;
            volume.clear_marker();
        }
        prefs.vanilla_music_volume_claimed = false;
    }

    fn update(
        &mut self,
        volume: &impl MusicVolume,
        prefs: &mut BgmPreferences,
        saved: BgmPreferences,
        ready: bool,
    ) -> bool {
        if !self.recover(volume, prefs) {
            return false;
        }
        if !ready {
            self.release(volume, prefs);
            return false;
        }
        let Some(current) = volume.read() else {
            return false;
        };
        if self.original.is_some() {
            if current == 0 {
                return true;
            }
            // A native settings change superseded the old lease.
            self.original = None;
            volume.clear_marker();
        }
        if current == 0 {
            prefs.vanilla_music_volume_claimed = false;
            return true;
        }
        prefs.vanilla_music_volume_backup = Some(current);
        prefs.vanilla_music_volume_claimed = true;
        if saved.vanilla_music_volume_claimed
            && saved.vanilla_music_volume_backup == Some(current)
            && volume.replace(current, 0)
        {
            self.original = Some(current);
            return true;
        }
        false
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct BgmStatus {
    zone: Zone,
    expansion: Expansion,
    state: State,
    row: u32,
    playing_row: u32,
    exclusive_boss: Option<&'static str>,
    original_volume: Option<u8>,
    recovering: bool,
    menu_open: bool,
    popup_open: bool,
}

pub(crate) struct BgmDirector {
    bridge: Arc<BgmBridge>,
    writer: Option<SyncSender<ConfigWrite>>,
    worker_thread: Option<JoinHandle<()>>,
    pub prefs: AudioPreferences,
    saved: AudioPreferences,
    pending: Option<ConfigWrite>,
    next_revision: u64,
    retry_at: Option<Instant>,
    lease: VolumeLease,
    scene: Scene,
    status: BgmStatus,
    last_log: Option<(Instant, BgmStatus)>,
}

impl BgmDirector {
    pub fn new(root: &Path, config: PathBuf, prefs: AudioPreferences) -> Self {
        let bridge = BgmBridge::new();
        let (writer, worker_thread) = match worker(Arc::clone(&bridge), root.to_path_buf(), config)
        {
            Some((writer, thread)) => (Some(writer), Some(thread)),
            None => (None, None),
        };
        Self {
            bridge,
            writer,
            worker_thread,
            prefs,
            saved: prefs,
            pending: None,
            next_revision: 1,
            retry_at: None,
            lease: VolumeLease {
                recover_pending: prefs.bgm.vanilla_music_volume_claimed,
                original: None,
            },
            scene: Scene::default(),
            status: BgmStatus::default(),
            last_log: None,
        }
    }

    pub fn bridge(&self) -> Arc<BgmBridge> {
        Arc::clone(&self.bridge)
    }

    pub(crate) fn telemetry(&self) -> (State, u32, bool) {
        (self.status.state, self.status.row, self.lease.original.is_some())
    }

    fn log_transition(&mut self) {
        self.status.playing_row = if self.bridge.audible_for_ui() {
            self.bridge.playing()
        } else {
            0
        };
        self.status.original_volume = self.lease.original;
        self.status.recovering = self.lease.recover_pending;
        if self.last_log.is_some_and(|(at, previous)| {
            previous == self.status || at.elapsed() < Duration::from_millis(250)
        }) {
            return;
        }

        let status = self.status;
        self.last_log = Some((Instant::now(), status));
        let message = format!(
            "[W10c BGM] state={:?} zone={:?} exp={} row={} track={:?} boss={:?} claimed={} orig_vol={:?} menu={} popup={}",
            status.state,
            status.zone,
            status.expansion.label(),
            status.row,
            track_by_row(status.playing_row).map(|track| track.title),
            status.exclusive_boss,
            status.original_volume.is_some(),
            status.original_volume,
            status.menu_open,
            status.popup_open,
        );
        crate::logging::log_info(&message);
    }

    fn poll_config(&mut self) {
        if let Some((revision, prefs)) = self.pending {
            if self.bridge.save_completed(revision) {
                self.saved = prefs;
                self.pending = None;
            } else if self.bridge.save_failed(revision) {
                self.pending = None;
                self.retry_at = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        if self.prefs != self.saved
            && self.pending.is_none()
            && self.retry_at.is_none_or(|t| Instant::now() >= t)
        {
            let packet = (self.next_revision, self.prefs);
            if self
                .writer
                .as_ref()
                .is_some_and(|tx| tx.try_send(packet).is_ok())
            {
                self.pending = Some(packet);
                self.next_revision += 1;
                self.retry_at = None;
            }
        }
    }

    pub fn step(&mut self, input: DirectorInput, backend_ok: bool) {
        let bgm = self.prefs.bgm;
        let zone = identify_zone(input.snapshot);
        let selection = self.scene.resolve(input, bgm, zone);
        let row = selection.track_row;
        self.status.zone = zone;
        self.status.expansion = selection.expansion;
        self.status.state = selection.state;
        self.status.row = row;
        self.status.exclusive_boss = selection.exclusive_boss;
        self.status.menu_open = input.menu_open;
        self.status.popup_open = input.popup_open;
        self.bridge.request(row, bgm.volume, bgm.crossfade);
        let audible = self.lease.update(
            &NativeVolume,
            &mut self.prefs.bgm,
            self.saved.bgm,
            row != 0 && backend_ok && self.bridge.ready_for(row),
        );
        self.bridge.set_audible(audible);
        self.poll_config();
        self.log_transition();
    }

    pub fn suspend(&mut self) {
        self.scene.active_session = false;
        self.scene.last_active_output = None;
        self.scene.menu_open_elapsed = 0.0;
        self.scene.boss_output = None;
        self.scene.boss_zone = None;
        self.scene.boss_dropout_elapsed = 0.0;
        self.status.state = State::Silence;
        self.status.row = 0;
        self.status.exclusive_boss = None;
        self.bridge.set_audible(false);
        self.bridge
            .request(0, self.prefs.bgm.volume, self.prefs.bgm.crossfade);
        if !self.lease.recover_pending {
            self.lease.release(&NativeVolume, &mut self.prefs.bgm);
        }
        self.poll_config();
        self.log_transition();
    }

    pub fn render_controls(&mut self, ui: &Ui, is_ffxiv_job: bool) {
        if !ui.collapsing_header("FFXIV BGM 替换", imgui::TreeNodeFlags::DEFAULT_OPEN) {
            return;
        }
        let prefs = &mut self.prefs.bgm;
        ui.checkbox("启用 FFXIV BGM 替换", &mut prefs.enabled);
        let mut percent = (prefs.volume * 100.0).round();
        if ui
            .slider_config("BGM 音量", 0.0, 100.0)
            .display_format("%.0f%%")
            .build(&mut percent)
        {
            prefs.volume = percent / 100.0;
        }
        let mut theme = prefs.theme as usize;
        if ui.combo_simple_string("主题包", &mut theme, &Theme::LABELS) {
            prefs.theme = Theme::ALL[theme];
        }
        ui.checkbox(
            "切回原版武器也保持 FFXIV BGM",
            &mut prefs.keep_on_vanilla_weapon,
        );
        ui.checkbox("野外普通遇敌切换 FFXIV 战斗曲", &mut prefs.overworld_combat);
        if ui.button("立即恢复原版音乐") {
            prefs.enabled = false;
        }
        let theme_selected = prefs.theme;
        if !prefs.enabled || (!is_ffxiv_job && !prefs.keep_on_vanilla_weapon) {
            self.suspend();
        }
        if theme_selected == Theme::ExpansionChronicle {
            ui.text(format!(
                "{} · {} · {}",
                self.status.zone.name(),
                self.status.expansion.label(),
                self.status.state.label()
            ));
        } else {
            ui.text(format!(
                "{} · {}",
                self.status.zone.name(),
                self.status.state.label()
            ));
        }
        let playing = if self.bridge.audible_for_ui() {
            track_by_row(self.bridge.playing())
        } else {
            None
        };
        match (playing, self.status.exclusive_boss) {
            (Some(track), Some(boss)) => {
                ui.text(format!("播放曲目　{}（主线专属 · {}）", track.title, boss));
            }
            (Some(track), None) => {
                ui.text(format!("播放曲目　{}", track.title));
            }
            (None, _) => {
                ui.text("播放曲目　—");
            }
        }
        ui.text(if self.lease.original.is_some() {
            "原版 BGM　静音"
        } else {
            "原版 BGM　已恢复"
        });
    }
}

impl Drop for BgmDirector {
    fn drop(&mut self) {
        self.suspend();
        drop(self.writer.take());
        if let Some(thread) = self.worker_thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
#[path = "bgm_director_tests.rs"]
mod tests;
