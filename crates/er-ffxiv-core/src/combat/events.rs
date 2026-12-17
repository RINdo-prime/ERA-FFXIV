//! Unified job-agnostic combat event stream (`CombatEventFeed`) shared by `FlyingText`
//! and bottom-left FFXIV `ChatLog` (`W06c` Gate a).
//!
//! - Zero MinHooks, zero hardcoded job skill IDs, strictly bounded ring buffers (zero memory leak).
//! - Outgoing damage (`DamageDealt`) is pushed from `damage_bridge.rs` on `ChrIns_PreBehaviorSafe`
//!   immediately after Elden Ring's authentic `CSChrDamageModule::ApplyAttack` computes `final_damage()`.
//! - Incoming damage (`DamageTaken`) and HP recovery (`Healing`) are sampled read-only from
//!   `WorldChrMan::main_player` with strict loading/grace/max-HP-change guards so scene transitions
//!   never emit spurious numbers.
//! - Multi-consumer monotonic sequence cursors allow `FlyingText` and `ChatLog` to consume the exact
//!   same event stream independently on the same frame.

use std::collections::VecDeque;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use eldenring::cs::{GameDataMan, WorldChrMan};
use fromsoftware_shared::FromStatic;
use glam::Vec3;
use parking_lot::Mutex;

use crate::combat::combat_pacing::{self, IncomingHitCategory};
use crate::combat::target::{
    resolve_chr_display_name, safe_opt_owned_ref, safe_owned_ref, safe_resolve_chr_ins,
    TargetHandleKey,
};
use crate::combat::telegraph_probe::ActiveEnemyTelegraph;
use crate::combat::world_scan;
use crate::ffxiv_assets::DamageType;
use crate::game_state::is_hit_stagger_anim;

/// Maximum events kept in the cross-thread simulation -> render bridge queue.
const MAX_PENDING_BRIDGE_EVENTS: usize = 128;
/// Maximum retained events inside `CombatEventFeed`'s bounded history ring.
pub const MAX_FEED_HISTORY: usize = 256;

/// Visual & semantic emphasis tier for outgoing damage (100% data-driven, zero skill IDs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HitEmphasis {
    #[default]
    Normal,
    DirectHit,
    Critical,
    CriticalDirectHit,
}

impl HitEmphasis {
    /// Derive authentic FFXIV hit emphasis cleanly from job-agnostic potency & Elden Ring stagger tier.
    #[inline]
    pub const fn from_combat_params(potency: u32, damage_level: u8, is_dot: bool) -> Self {
        if is_dot {
            return Self::Normal;
        }
        if damage_level >= 3 && potency >= 600 {
            Self::CriticalDirectHit
        } else if damage_level >= 3 || potency >= 480 {
            Self::Critical
        } else if damage_level >= 2 && potency >= 280 {
            Self::DirectHit
        } else {
            Self::Normal
        }
    }

    #[inline]
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Normal => "",
            Self::DirectHit => "!",
            Self::Critical => "!",
            Self::CriticalDirectHit => "!!",
        }
    }

    #[inline]
    pub const fn is_critical(self) -> bool {
        matches!(self, Self::Critical | Self::CriticalDirectHit)
    }

    #[inline]
    pub const fn is_direct_hit(self) -> bool {
        matches!(self, Self::DirectHit | Self::CriticalDirectHit)
    }
}

/// Classification of incoming player damage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageTakenKind {
    HostileAttack,
    Environmental,
}

/// Payload of a single combat event consumed identically by `FlyingText` and `ChatLog`.
#[derive(Debug, Clone, PartialEq)]
pub enum CombatEventKind {
    DamageDealt {
        target_handle: TargetHandleKey,
        target_name: String,
        world_pos: Vec3,
        action_name: String,
        amount: i32,
        is_dot: bool,
        damage_type: DamageType,
        emphasis: HitEmphasis,
        killed: bool,
    },
    DamageTaken {
        world_pos: Vec3,
        attacker_name: String,
        action_name: Option<String>,
        amount: i32,
        kind: DamageTakenKind,
        mitigated_label: Option<String>,
        mitigated_hp: i32,
        /// Optional concise `W06e` pacing annotation rendered only in `ChatLog`
        /// (e.g. `"平A减伤 -50%"` or `"橙圈重罚 +15%"`), never spawning FlyText spam.
        pacing_note: Option<String>,
    },
    Healing {
        party_ally: Option<TargetHandleKey>,
        world_pos: Vec3,
        source_name: String,
        amount: i32,
    },
    Mitigation {
        target_handle: TargetHandleKey,
        world_pos: Vec3,
        source_name: String,
        amount: i32,
    },
}

/// Timestamped, monotonically sequenced combat event.
#[derive(Debug, Clone, PartialEq)]
pub struct CombatEvent {
    pub seq: u64,
    pub wall_hour: u8,
    pub wall_min: u8,
    pub time_secs: f32,
    pub kind: CombatEventKind,
}

/// Pending outgoing hit reported from the simulation thread (`damage_bridge.rs`).
#[derive(Debug, Clone)]
pub(crate) struct PendingBridgeDamage {
    pub target_handle: TargetHandleKey,
    pub target_name: String,
    pub world_pos: Vec3,
    pub action_name: String,
    pub amount: i32,
    pub is_dot: bool,
    pub damage_type: DamageType,
    pub emphasis: HitEmphasis,
    pub killed: bool,
}

/// Pending verified player heal applied on the simulation thread (`damage_bridge.rs`).
#[derive(Debug, Clone)]
pub(crate) struct PendingBridgeHeal {
    pub world_pos: Vec3,
    pub source_name: String,
    pub amount: i32,
    pub party_ally: Option<TargetHandleKey>,
}

static BRIDGE_EVENT_QUEUE: Mutex<VecDeque<PendingBridgeDamage>> = Mutex::new(VecDeque::new());
static BRIDGE_HEAL_QUEUE: Mutex<VecDeque<PendingBridgeHeal>> = Mutex::new(VecDeque::new());
static SHIELD_ABSORPTIONS: Mutex<VecDeque<CombatEventKind>> = Mutex::new(VecDeque::new());
static PENDING_JOB_MITIGATION: Mutex<Option<(String, i32)>> = Mutex::new(None);
static TOTAL_BRIDGE_PUSHED: AtomicU64 = AtomicU64::new(0);

/// Note a job-agnostic mitigation proc (e.g. Samurai Third Eye) from a `JobPlugin` so the
/// unified `CombatEventFeed` attaches the mitigation badge to the incoming hit without
/// emitting a spurious standalone heal.
pub fn note_job_mitigation(label: impl Into<String>, mitigated_hp: i32) {
    if mitigated_hp > 0 {
        *PENDING_JOB_MITIGATION.lock() = Some((label.into(), mitigated_hp));
    }
}

/// Push a verified native Elden Ring damage settlement event from `damage_bridge.rs`
/// (simulation thread -> render thread bounded FIFO).
pub(crate) fn push_bridge_damage_dealt(ev: PendingBridgeDamage) {
    if ev.amount <= 0 {
        return;
    }
    let mut q = BRIDGE_EVENT_QUEUE.lock();
    if q.len() >= MAX_PENDING_BRIDGE_EVENTS {
        q.pop_front();
    }
    q.push_back(ev);
    TOTAL_BRIDGE_PUSHED.fetch_add(1, Ordering::Relaxed);
}

/// Push a verified native player HP recovery applied on `ChrIns_PreBehaviorSafe`.
pub(crate) fn push_bridge_heal(ev: PendingBridgeHeal) {
    if ev.amount <= 0 {
        return;
    }
    let mut q = BRIDGE_HEAL_QUEUE.lock();
    if q.len() >= MAX_PENDING_BRIDGE_EVENTS {
        q.pop_front();
    }
    q.push_back(ev);
}

pub(crate) fn push_shield_absorption(target_handle: TargetHandleKey, world_pos: Vec3, amount: i32) {
    if amount > 0 {
        let mut queue = SHIELD_ABSORPTIONS.lock();
        if queue.len() >= MAX_PENDING_BRIDGE_EVENTS {
            queue.pop_front();
        }
        queue.push_back(CombatEventKind::Mitigation {
            target_handle, world_pos, source_name: "护盾吸收".into(), amount,
        });
    }
}

/// Clear any unconsumed simulation-thread events (used on dormancy / world exit).
pub fn clear_bridge_events() {
    BRIDGE_EVENT_QUEUE.lock().clear();
    BRIDGE_HEAL_QUEUE.lock().clear();
    SHIELD_ABSORPTIONS.lock().clear();
    *PENDING_JOB_MITIGATION.lock() = None;
    combat_pacing::clear_pending_taken_events();
}

pub fn total_bridge_pushed() -> u64 {
    TOTAL_BRIDGE_PUSHED.load(Ordering::Relaxed)
}

/// Pure input sample for deterministic offline testing of `PlayerHpDeltaTracker`.
#[derive(Debug, Clone)]
pub struct PlayerHpSample {
    pub in_world: bool,
    pub loading_or_cutscene: bool,
    pub sitting_at_grace: bool,
    pub hp: i32,
    pub max_hp: i32,
    pub player_pos: Vec3,
    pub is_falling: bool,
    pub poison_or_rot_active: bool,
    pub has_hit_reaction: bool,
    pub is_drinking_flask: bool,
    pub attacker_name: Option<String>,
    pub attacker_action: Option<String>,
    pub mitigation_override: Option<(String, i32)>,
}

/// Pure zero-MinHook frame-to-frame player HP delta detector emitting `DamageTaken` & `Healing`.
#[derive(Debug, Default)]
pub struct PlayerHpDeltaTracker {
    prev_hp: Option<i32>,
    prev_max_hp: Option<i32>,
    /// Tracks recent mitigation (e.g. Third Eye +18 HP restored on the same simulation tick)
    /// so we attach the mitigation tag to the damage event instead of emitting a bogus heal!
    pending_mitigation: Option<(String, i32)>,
}

impl PlayerHpDeltaTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.prev_hp = None;
        self.prev_max_hp = None;
        self.pending_mitigation = None;
    }

    /// Register a job-agnostic mitigation proc (e.g. `("心眼", 18)`) that occurred on this frame.
    pub fn note_mitigation(&mut self, label: impl Into<String>, mitigated_hp: i32) {
        if mitigated_hp > 0 {
            self.pending_mitigation = Some((label.into(), mitigated_hp));
        }
    }

    /// Evaluate 1 frame sample and emit `Some(CombatEventKind)` on a genuine HP drop or recovery.
    pub fn step(&mut self, sample: &PlayerHpSample) -> Option<CombatEventKind> {
        self.step_with_hook_accounted(sample, 0)
    }

    /// Evaluate 1 frame sample while subtracting `hook_damage_accounted` (exact pre-settled
    /// incoming hits already emitted by `combat_pacing`'s `ApplyAttackImpl` hook on this frame)
    /// so HP bar, FlyingText, ChatLog, and job mitigations stay 100% single-source without
    /// double-counting hostile hits or losing non-`ApplyAttack` environmental damage (fall/poison/rot).
    pub fn step_with_hook_accounted(
        &mut self,
        sample: &PlayerHpSample,
        hook_damage_accounted: i32,
    ) -> Option<CombatEventKind> {
        self.step_with_bridge_accounted(sample, hook_damage_accounted, 0)
    }

    /// Evaluate 1 frame sample while subtracting both `hook_damage_accounted` (from `ApplyAttackImpl`)
    /// and `hook_heal_accounted` (from safe `damage_bridge::enqueue_player_heal` skills) so HP bar,
    /// `FlyingText`, and `ChatLog` stay 100% single-source without duplicate entries.
    pub fn step_with_bridge_accounted(
        &mut self,
        sample: &PlayerHpSample,
        hook_damage_accounted: i32,
        hook_heal_accounted: i32,
    ) -> Option<CombatEventKind> {
        if !sample.in_world || sample.loading_or_cutscene || sample.max_hp <= 0 {
            self.reset();
            return None;
        }
        // Suppress spurious full-heal or resync jumps while resting at a Site of Grace
        if sample.sitting_at_grace {
            self.prev_hp = Some(sample.hp);
            self.prev_max_hp = Some(sample.max_hp);
            self.pending_mitigation = None;
            return None;
        }

        let Some(prev_hp) = self.prev_hp else {
            self.prev_hp = Some(sample.hp);
            self.prev_max_hp = Some(sample.max_hp);
            return None;
        };

        // Ignore max-HP equipment/Great Rune changes (e.g. equipping Crimson Amber Medallion)
        if self.prev_max_hp != Some(sample.max_hp) {
            self.prev_hp = Some(sample.hp);
            self.prev_max_hp = Some(sample.max_hp);
            return None;
        }

        self.prev_hp = Some(sample.hp);
        let delta = sample.hp - prev_hp;
        if delta == 0 {
            return None;
        }

        let anchor_pos = sample.player_pos + Vec3::Y * 1.55;

        if delta < 0 {
            let residual_drop = (-delta) - hook_damage_accounted.max(0);
            if residual_drop <= 0 {
                // Entire HP drop on this frame was already settled & emitted by `combat_pacing`.
                self.pending_mitigation = None;
                return None;
            }
            let mut amount = residual_drop;
            let mit = sample
                .mitigation_override
                .clone()
                .or_else(|| self.pending_mitigation.take());
            let (mitigated_label, mitigated_hp) = match mit {
                Some((lbl, mhp)) if mhp > 0 => {
                    // `amount` observed on render thread is net HP drop after in-place mitigation;
                    // show net HP taken cleanly alongside mitigation badge.
                    amount = amount.max(1);
                    (Some(lbl), mhp)
                }
                _ => (None, 0),
            };

            let is_env = sample.is_falling
                || (hook_damage_accounted > 0 && !sample.has_hit_reaction)
                || (sample.poison_or_rot_active
                    && !sample.has_hit_reaction
                    && sample.attacker_name.is_none()
                    && amount <= 40);

            let (kind, attacker_name, action_name) = if is_env {
                let env_name = if sample.is_falling {
                    "坠落".to_string()
                } else {
                    "异常状态".to_string()
                };
                (DamageTakenKind::Environmental, env_name, None)
            } else {
                let atk_name = sample
                    .attacker_name
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "敌方攻击".to_string());
                (
                    DamageTakenKind::HostileAttack,
                    atk_name,
                    sample.attacker_action.clone(),
                )
            };

            return Some(CombatEventKind::DamageTaken {
                world_pos: anchor_pos,
                attacker_name,
                action_name,
                amount,
                kind,
                mitigated_label,
                mitigated_hp,
                pacing_note: None,
            });
        }

        // delta > 0: Genuine HP recovery!
        // Guard against respawn from 0 HP -> full HP (not a heal cast).
        if prev_hp <= 0 {
            self.pending_mitigation = None;
            return None;
        }
        let residual_heal = delta - hook_heal_accounted.max(0);
        if residual_heal <= 0 {
            self.pending_mitigation = None;
            return None;
        }

        let source_name = if let Some((lbl, mhp)) = self.pending_mitigation.take() {
            if (residual_heal - mhp).abs() <= 2 {
                format!("{lbl}减伤")
            } else if sample.is_drinking_flask {
                "圣杯瓶".to_string()
            } else {
                "体力恢复".to_string()
            }
        } else if sample.is_drinking_flask {
            "圣杯瓶".to_string()
        } else {
            "体力恢复".to_string()
        };

        Some(CombatEventKind::Healing {
            party_ally: None,
            world_pos: anchor_pos,
            source_name,
            amount: residual_heal,
        })
    }
}

/// Read local wall-clock `(hour, minute)` safely via Win32 `kernel32!GetLocalTime`
/// (zero extra crates or Cargo.toml feature changes).
pub fn local_wall_hm() -> (u8, u8) {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            millis: u16,
        }
        extern "system" {
            fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
        }
        let mut st = SystemTimeWin {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            millis: 0,
        };
        unsafe {
            GetLocalTime(&mut st as *mut SystemTimeWin);
        }
        ((st.hour % 24) as u8, (st.minute % 60) as u8)
    }
    #[cfg(not(windows))]
    {
        (0, 0)
    }
}

/// Returns `true` if `anim_id` corresponds to an Elden Ring flask/consumable drinking animation.
#[inline]
pub fn is_flask_drink_anim(anim_id: i32) -> bool {
    if anim_id <= 0 {
        return false;
    }
    let local = anim_id % 100_000;
    (50_100..=50_199).contains(&local)
}

/// Read live `PlayerHpSample` from `WorldChrMan::main_player` without any MinHook, correlating
/// `last_hit_by` with active enemy telegraphs to attach enemy name & move name when available.
pub fn sample_live_player_hp(
    in_world: bool,
    loading_or_cutscene: bool,
    sitting_at_grace: bool,
    player_pos: Vec3,
    anim_id: i32,
    active_telegraphs: &[ActiveEnemyTelegraph],
) -> PlayerHpSample {
    let mut sample = PlayerHpSample {
        in_world,
        loading_or_cutscene,
        sitting_at_grace,
        hp: 0,
        max_hp: 0,
        player_pos,
        is_falling: false,
        poison_or_rot_active: false,
        has_hit_reaction: is_hit_stagger_anim(anim_id),
        is_drinking_flask: is_flask_drink_anim(anim_id),
        attacker_name: None,
        attacker_action: None,
        mitigation_override: None,
    };

    if !in_world || loading_or_cutscene {
        return sample;
    }

    unsafe {
        let Ok(world) = WorldChrMan::instance() else {
            return sample;
        };
        let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) else {
            return sample;
        };
        let Some(modules) = safe_owned_ref(ptr::addr_of!(player.chr_ins.modules)) else {
            return sample;
        };
        if let Some(data) = safe_owned_ref(ptr::addr_of!(modules.data)) {
            sample.hp = data.hp;
            sample.max_hp = data.max_hp;
        }
        if let Some(phys) = safe_owned_ref(ptr::addr_of!(modules.physics)) {
            sample.is_falling = phys.is_falling;
        }
        if let Some(af) = safe_owned_ref(ptr::addr_of!(modules.action_flag)) {
            if af.damage_level > 0 {
                sample.has_hit_reaction = true;
            }
        }
        sample.poison_or_rot_active = GameDataMan::instance()
            .ok()
            .and_then(|gdm| safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data)))
            .map(|pgd| pgd.proc_status_timers[0] > 0.0 || pgd.proc_status_timers[1] > 0.0)
            .unwrap_or(false);

        let last_hit_by = player.chr_ins.last_hit_by;
        let last_hit_key = TargetHandleKey::from_handle(last_hit_by);
        if last_hit_key.is_valid() && world_scan::is_handle_hostile_enemy(last_hit_by) {
            if let Some(tele) = active_telegraphs.iter().find(|t| t.handle == last_hit_key) {
                sample.attacker_name = Some(tele.display_name.clone());
                sample.attacker_action = Some(tele.action_label.clone());
            } else if let Some(chr) = safe_resolve_chr_ins(world, last_hit_by) {
                sample.attacker_name = Some(resolve_chr_display_name(
                    last_hit_by,
                    chr.npc_id,
                    chr.npc_param_id,
                ));
            }
        } else if sample.has_hit_reaction {
            // Fallback: pick closest actively swinging enemy within 10m if `last_hit_by` lagged 1 frame
            if let Some(tele) = active_telegraphs
                .iter()
                .filter(|t| t.distance_m <= 10.0)
                .min_by(|a, b| a.distance_m.total_cmp(&b.distance_m))
            {
                sample.attacker_name = Some(tele.display_name.clone());
                sample.attacker_action = Some(tele.action_label.clone());
            }
        }
    }

    sample
}

/// Multi-consumer bounded combat event feed owned by `HostOverlay`.
#[derive(Debug)]
pub struct CombatEventFeed {
    events: VecDeque<CombatEvent>,
    next_seq: u64,
    hp_tracker: PlayerHpDeltaTracker,
    total_dealt: u64,
    total_taken: u64,
    total_heals: u64,
}

impl Default for CombatEventFeed {
    fn default() -> Self {
        Self::new()
    }
}

impl CombatEventFeed {
    pub fn new() -> Self {
        Self {
            events: VecDeque::with_capacity(MAX_FEED_HISTORY),
            next_seq: 1,
            hp_tracker: PlayerHpDeltaTracker::new(),
            total_dealt: 0,
            total_taken: 0,
            total_heals: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn latest_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    pub fn counts(&self) -> (u64, u64, u64) {
        (self.total_dealt, self.total_taken, self.total_heals)
    }

    /// Clear runtime HP tracker and pending bridge queue on dormancy or world exit.
    pub fn reset_live_tracking(&mut self) {
        self.hp_tracker.reset();
        clear_bridge_events();
    }

    /// Clear all retained events and trackers.
    pub fn clear_all(&mut self) {
        self.events.clear();
        self.reset_live_tracking();
    }

    /// Note a job-agnostic mitigation proc (e.g. Samurai Third Eye) so the incoming hit is tagged.
    pub fn note_mitigation(&mut self, label: impl Into<String>, mitigated_hp: i32) {
        self.hp_tracker.note_mitigation(label, mitigated_hp);
    }

    /// Push one event directly into the bounded ring buffer (also used by unit tests).
    pub fn push(&mut self, time_secs: f32, wall_hm: (u8, u8), kind: CombatEventKind) -> u64 {
        match &kind {
            CombatEventKind::DamageDealt { .. } => {
                self.total_dealt = self.total_dealt.saturating_add(1);
            }
            CombatEventKind::DamageTaken { .. } => {
                self.total_taken = self.total_taken.saturating_add(1);
            }
            CombatEventKind::Healing { .. } => {
                self.total_heals = self.total_heals.saturating_add(1);
            }
            CombatEventKind::Mitigation { .. } => {}
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        if self.events.len() >= MAX_FEED_HISTORY {
            self.events.pop_front();
        }
        self.events.push_back(CombatEvent {
            seq,
            wall_hour: wall_hm.0,
            wall_min: wall_hm.1,
            time_secs,
            kind,
        });
        seq
    }

    /// Drain all pending simulation-thread `DamageDealt` settlements and sample live player HP delta
    /// (`DamageTaken` / `Healing`) into the unified feed on this frame.
    pub fn poll_frame(
        &mut self,
        time_secs: f32,
        in_world: bool,
        loading_or_cutscene: bool,
        sitting_at_grace: bool,
        player_pos: Vec3,
        anim_id: i32,
        active_telegraphs: &[ActiveEnemyTelegraph],
    ) {
        let hm = local_wall_hm();

        // 1. Drain verified outgoing native hits from `damage_bridge.rs`
        let pending_dealt: Vec<PendingBridgeDamage> = {
            let mut q = BRIDGE_EVENT_QUEUE.lock();
            if q.is_empty() {
                Vec::new()
            } else {
                q.drain(..).collect()
            }
        };
        for d in pending_dealt {
            self.push(
                time_secs,
                hm,
                CombatEventKind::DamageDealt {
                    target_handle: d.target_handle,
                    target_name: d.target_name,
                    world_pos: d.world_pos,
                    action_name: d.action_name,
                    amount: d.amount,
                    is_dot: d.is_dot,
                    damage_type: d.damage_type,
                    emphasis: d.emphasis,
                    killed: d.killed,
                },
            );
        }

        // 2. Drain pre-settled incoming hits from `combat_pacing`'s `ApplyAttackImpl` hook (`W06e`)
        //    so HP bar, FlyingText, ChatLog, and job mitigations read the exact same integer damage.
        let mut hook_damage_accounted: i32 = 0;
        let anchor_pos = player_pos + Vec3::Y * 1.55;
        if in_world && !loading_or_cutscene && !sitting_at_grace {
            for hit in combat_pacing::drain_pending_taken_events() {
                if hit.amount <= 0 {
                    continue;
                }
                hook_damage_accounted = hook_damage_accounted.saturating_add(hit.amount);
                let kind = if hit.category == IncomingHitCategory::Environmental {
                    DamageTakenKind::Environmental
                } else {
                    DamageTakenKind::HostileAttack
                };
                self.push(
                    time_secs,
                    hm,
                    CombatEventKind::DamageTaken {
                        world_pos: anchor_pos,
                        attacker_name: hit.attacker_name,
                        action_name: hit.action_name,
                        amount: hit.amount,
                        kind,
                        mitigated_label: hit.mitigated_label,
                        mitigated_hp: hit.mitigated_hp,
                        pacing_note: hit.pacing_note,
                    },
                );
            }
        } else {
            combat_pacing::clear_pending_taken_events();
        }

        // 2b. Drain verified safe bridge heals (`内丹`, `浴血`, `通天眼` HoT)
        let mut hook_heal_accounted: i32 = 0;
        let pending_heals: Vec<PendingBridgeHeal> = {
            let mut hq = BRIDGE_HEAL_QUEUE.lock();
            if hq.is_empty() {
                Vec::new()
            } else {
                hq.drain(..).collect()
            }
        };
        if in_world && !loading_or_cutscene && !sitting_at_grace {
            for h in pending_heals {
                if h.amount <= 0 {
                    continue;
                }
                if h.party_ally.is_none() {
                    hook_heal_accounted = hook_heal_accounted.saturating_add(h.amount);
                }
                self.push(
                    time_secs,
                    hm,
                    CombatEventKind::Healing {
                        party_ally: h.party_ally,
                        world_pos: h.world_pos,
                        source_name: h.source_name,
                        amount: h.amount,
                    },
                );
            }
        }

        let absorptions = std::mem::take(&mut *SHIELD_ABSORPTIONS.lock());
        if in_world && !loading_or_cutscene && !sitting_at_grace {
            for absorption in absorptions {
                self.push(time_secs, hm, absorption);
            }
        }

        // 3. Drain any fallback job mitigation proc note and poll player HP delta for residual
        //    non-`ApplyAttack` environmental damage (fall/poison/rot/bleed) & genuine healing.
        if let Some((lbl, mhp)) = PENDING_JOB_MITIGATION.lock().take() {
            if hook_damage_accounted == 0 {
                self.hp_tracker.note_mitigation(lbl, mhp);
            }
        }
        let sample = sample_live_player_hp(
            in_world,
            loading_or_cutscene,
            sitting_at_grace,
            player_pos,
            anim_id,
            active_telegraphs,
        );
        if let Some(ev_kind) = self.hp_tracker.step_with_bridge_accounted(
            &sample,
            hook_damage_accounted,
            hook_heal_accounted,
        ) {
            self.push(time_secs, hm, ev_kind);
        }
    }

    /// Iterate read-only over all events strictly newer than `last_seen_seq`, advancing `last_seen_seq`.
    pub fn drain_for_consumer<'a>(
        &'a self,
        last_seen_seq: &mut u64,
    ) -> impl Iterator<Item = &'a CombatEvent> {
        let cutoff = *last_seen_seq;
        if let Some(last) = self.events.back() {
            if last.seq > *last_seen_seq {
                *last_seen_seq = last.seq;
            }
        }
        self.events.iter().filter(move |ev| ev.seq > cutoff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_sample(hp: i32, max_hp: i32) -> PlayerHpSample {
        PlayerHpSample {
            in_world: true,
            loading_or_cutscene: false,
            sitting_at_grace: false,
            hp,
            max_hp,
            player_pos: Vec3::new(1.0, 0.0, 2.0),
            is_falling: false,
            poison_or_rot_active: false,
            has_hit_reaction: false,
            is_drinking_flask: false,
            attacker_name: None,
            attacker_action: None,
            mitigation_override: None,
        }
    }

    #[test]
    fn combat_event_feed_bounded_ring_and_multi_consumer_cursors_work() {
        let mut feed = CombatEventFeed::new();
        let mut cursor_fly = 0u64;
        let mut cursor_chat = 0u64;

        // Push more than MAX_FEED_HISTORY to prove bounded memory
        for i in 0..(MAX_FEED_HISTORY + 32) {
            feed.push(
                i as f32 * 0.1,
                (14, 30),
                CombatEventKind::DamageDealt {
                    target_handle: TargetHandleKey::EMPTY,
                    target_name: "葛瑞克士兵".to_string(),
                    world_pos: Vec3::new(0.0, 1.0, 3.0),
                    action_name: "刃风".to_string(),
                    amount: 100 + i as i32,
                    is_dot: false,
                    damage_type: DamageType::Physical,
                    emphasis: HitEmphasis::Normal,
                    killed: i == MAX_FEED_HISTORY + 31,
                },
            );
        }
        assert_eq!(feed.len(), MAX_FEED_HISTORY);
        assert_eq!(feed.counts(), ((MAX_FEED_HISTORY + 32) as u64, 0, 0));

        let fly_batch: Vec<u64> = feed
            .drain_for_consumer(&mut cursor_fly)
            .map(|e| e.seq)
            .collect();
        let chat_batch: Vec<u64> = feed
            .drain_for_consumer(&mut cursor_chat)
            .map(|e| e.seq)
            .collect();
        assert_eq!(fly_batch.len(), MAX_FEED_HISTORY);
        assert_eq!(fly_batch, chat_batch);
        assert_eq!(cursor_fly, feed.latest_seq());
        // Second drain with no new events returns empty
        assert_eq!(feed.drain_for_consumer(&mut cursor_fly).count(), 0);
    }

    #[test]
    fn player_hp_delta_tracker_emits_taken_heal_mitigation_and_ignores_grace_loading() {
        let mut tr = PlayerHpDeltaTracker::new();

        // First frame seeds baseline HP without emitting an event
        assert!(tr.step(&mk_sample(1000, 1000)).is_none());

        // Hostile strike with attacker telegraph info -> DamageTaken
        let mut hit = mk_sample(780, 1000);
        hit.has_hit_reaction = true;
        hit.attacker_name = Some("大树守卫".to_string());
        hit.attacker_action = Some("黄金戟横扫".to_string());
        let ev1 = tr.step(&hit).expect("hostile hit must emit DamageTaken");
        match ev1 {
            CombatEventKind::DamageTaken {
                attacker_name,
                action_name,
                amount,
                kind,
                ..
            } => {
                assert_eq!(attacker_name, "大树守卫");
                assert_eq!(action_name.as_deref(), Some("黄金戟横扫"));
                assert_eq!(amount, 220);
                assert_eq!(kind, DamageTakenKind::HostileAttack);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Drinking Crimson Flask -> Healing ("圣杯瓶")
        let mut heal = mk_sample(1000, 1000);
        heal.is_drinking_flask = true;
        let ev2 = tr.step(&heal).expect("flask heal must emit Healing");
        assert!(matches!(
            ev2,
            CombatEventKind::Healing {
                amount: 220,
                ref source_name,
                ..
            } if source_name == "圣杯瓶"
        ));

        // Fall damage -> Environmental ("坠落")
        let mut fall = mk_sample(850, 1000);
        fall.is_falling = true;
        let ev3 = tr.step(&fall).expect("fall must emit Environmental");
        assert!(matches!(
            ev3,
            CombatEventKind::DamageTaken {
                amount: 150,
                kind: DamageTakenKind::Environmental,
                ref attacker_name,
                ..
            } if attacker_name == "坠落"
        ));

        // Grace rest full refill -> suppressed (zero fake heal spam!)
        let mut grace = mk_sample(1000, 1000);
        grace.sitting_at_grace = true;
        assert!(tr.step(&grace).is_none());

        // Max HP change (equipping talisman) -> suppressed
        assert!(tr.step(&mk_sample(1050, 1100)).is_none());

        // Third Eye mitigation note attaches cleanly to incoming hit
        tr.note_mitigation("心眼", 20);
        let mut te_hit = mk_sample(870, 1100);
        te_hit.has_hit_reaction = true;
        let ev4 = tr.step(&te_hit).expect("mitigated hit");
        assert!(matches!(
            ev4,
            CombatEventKind::DamageTaken {
                amount: 180,
                mitigated_hp: 20,
                mitigated_label: Some(ref lbl),
                ..
            } if lbl == "心眼"
        ));
    }

    #[test]
    fn hit_emphasis_maps_potency_and_stagger_cleanly() {
        assert_eq!(HitEmphasis::from_combat_params(200, 1, false), HitEmphasis::Normal);
        assert_eq!(HitEmphasis::from_combat_params(380, 2, false), HitEmphasis::DirectHit);
        assert_eq!(HitEmphasis::from_combat_params(500, 2, false), HitEmphasis::Critical);
        assert_eq!(HitEmphasis::from_combat_params(640, 3, false), HitEmphasis::CriticalDirectHit);
        assert_eq!(HitEmphasis::from_combat_params(640, 3, true), HitEmphasis::Normal);
    }

    #[test]
    fn hook_accounted_damage_eliminates_duplicate_taken_and_preserves_residual_env_and_heals() {
        let mut tr = PlayerHpDeltaTracker::new();
        assert!(tr.step(&mk_sample(1000, 1000)).is_none());

        // Exact hook-settled hostile hit (-80 HP): HP delta tracker must NOT emit a duplicate!
        assert!(tr.step_with_hook_accounted(&mk_sample(920, 1000), 80).is_none());

        // Simultaneous hostile hit (-60 HP from hook) + fall damage (-120 HP, total drop -180):
        // must emit ONLY the residual -120 Environmental fall damage!
        let mut mixed = mk_sample(740, 1000);
        mixed.is_falling = true;
        let ev = tr
            .step_with_hook_accounted(&mixed, 60)
            .expect("residual fall damage must still emit");
        assert!(matches!(
            ev,
            CombatEventKind::DamageTaken {
                amount: 120,
                kind: DamageTakenKind::Environmental,
                ref attacker_name,
                ..
            } if attacker_name == "坠落"
        ));

        // Overkill hit (-900 from hook when only 740 HP left -> 0 HP): zero duplicate!
        assert!(tr.step_with_hook_accounted(&mk_sample(0, 1000), 900).is_none());
    }
}
