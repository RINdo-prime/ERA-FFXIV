//! Gate b: Zero-MinHook Elden Ring 1.16 native damage dispatch bridge (`CSTaskImp` safe barrier).
//!
//! Verified via read-only PE/disassembly forensics on `eldenring.exe` (SHA-256 `f9118fea...`):
//! - `0x5294b0` (`ChrAttackData::ctor`): initializes `0x270`-byte `ChrAttackData` (all multipliers `1.0`,
//!   param IDs `-1`, pointers NULL).
//! - `0x529660` (`ChrAttackData::dtor`): cleanly tears down `ChrAttackData`.
//! - `0x444bd0` (`CSChrDamageModule::ApplyAttack`): executes Elden Ring's authentic damage calculation
//!   (`0x4478f0`), HP deduction (`0x4489f0 -> 0x436b70`), stagger/poise (`0x44a151/0x4471f0`),
//!   AI aggro (`0x4488b9 -> 0x43f860`), FE HUD floating damage numbers (`0x448809`), and
//!   normal death + rune drop settlement (`0x444d97 -> 0xe41310`).
//!
//! All calls execute strictly on the simulation thread inside `CSTaskGroupIndex::ChrIns_PreBehaviorSafe`
//! (single-threaded safe barrier, 0 new MinHooks, 0 new D3D12 hooks, full `catch_unwind`,
//! SHA-256 + 8-byte prologue double verification).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::{self, offset_of};
use std::panic;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::Instant;

use eldenring::cs::{CSTaskGroupIndex, CSTaskImp, ChrIns, ChrInsModuleContainer, WorldChrMan};
use eldenring::fd4::FD4TaskData;
use fromsoftware_shared::{FromStatic, SharedTaskImpExt};
use glam::Vec3;
use parking_lot::Mutex;
use windows::core::PCSTR;
use windows::Win32::System::LibraryLoader::GetModuleHandleA;

use super::{combat_pacing, party, test_spirit};
use crate::combat::events::{
    push_bridge_damage_dealt, push_bridge_heal, HitEmphasis, PendingBridgeDamage,
    PendingBridgeHeal,
};
use crate::combat::target::{
    is_valid_user_ptr, resolve_chr_display_name, safe_opt_owned_mut, safe_owned_mut,
    safe_owned_ref, safe_resolve_chr_ins_mut, TargetHandleKey,
};
use crate::ffxiv_assets::DamageType;
use crate::logging;
use crate::overlay;

/// Verified Elden Ring 1.16 (`eldenring.exe` SHA-256 `f9118fea...`) RVAs & 8-byte prologues.
const RVA_CHR_ATTACK_DATA_CTOR: usize = 0x5294b0;
const PROLOGUE_CHR_ATTACK_DATA_CTOR: [u8; 8] = [0x48, 0x89, 0x4c, 0x24, 0x08, 0x53, 0x48, 0x83];

const RVA_CHR_ATTACK_DATA_DTOR: usize = 0x529660;
const PROLOGUE_CHR_ATTACK_DATA_DTOR: [u8; 8] = [0x48, 0x89, 0x4c, 0x24, 0x08, 0x48, 0x83, 0xec];

const RVA_CS_CHR_DAMAGE_MODULE_APPLY_ATTACK: usize = 0x444bd0;
const PROLOGUE_CS_CHR_DAMAGE_MODULE_APPLY_ATTACK: [u8; 8] =
    [0x48, 0x89, 0x5c, 0x24, 0x18, 0x55, 0x56, 0x57];

/// Verified offset of `CSChrDamageModule*` inside `ChrInsModuleContainer` (`0x98`, right before `material` at `0xA0`).
const CHR_MODULES_DAMAGE_OFFSET: usize = 0x98;

/// Verified size and field offsets of Elden Ring 1.16 `ChrAttackData` (16-byte aligned).
pub const CHR_ATTACK_DATA_SIZE: usize = 0x270;
const OFF_PHYS_DAMAGE: usize = 0x000;
const OFF_ATK_PHYS_TYPE: usize = 0x01e;
const OFF_DAMAGE_LEVEL: usize = 0x024;
/// Verified ER 1.16 guard/stamina attack power (`ChrAttackData + 0x028`).
const OFF_STAMINA_DAMAGE: usize = 0x028;
/// Verified ER 1.16 real poise / stance damage (`sa_damage` @ `ChrAttackData + 0x100`),
/// read by BOTH `CSChrSuperArmorModule::ApplyPoiseDamage (0x47E4E0)` and
/// `CSChrToughnessModule::ApplyToughness (0x487230)` (`W06e` disassembly audit).
const OFF_POISE_DAMAGE: usize = 0x100;
/// ER 1.16 reads the source position from the attack packet at `0x4496d7`.
const OFF_ATTACKER_POS: usize = 0x190;
/// ER 1.16 copies this impact position into the hit record at `0x448572` and
/// passes it to the hit-material effect at `0x44a581`.
const OFF_HIT_POS: usize = 0x1a0;
/// Verified via ER 1.16 disassembly (`0x446b87` dot-product with world vector): unit attack direction!
const OFF_HIT_DIR: usize = 0x1b0;
/// Verified via ER 1.16 disassembly (`0x44ad4f` writes computed knockback vector here): unit knockback direction!
const OFF_KNOCKBACK_DIR: usize = 0x1c0;
/// Verified ER 1.16 linear post-defense 5-element damage multipliers (`[phys, mag, fire, light, dark]`,
/// initialized to `1.0` in `ChrAttackData::ctor` @ `0x5294b0` and multiplied after defense in `0x685cd0`).
const OFF_POST_DEFENSE_DMG_MULT: usize = 0x1e8;
/// Verified ER 1.16 linear knockback distance multiplier (`ChrAttackData + 0x200`, initialized to `1.0`
/// in `ChrAttackData::ctor` @ `0x5295B6`, `W06e` disassembly audit).
const OFF_KNOCKBACK_MULT: usize = 0x200;
const OFF_FINAL_DAMAGE: usize = 0x228;

const MAX_QUEUED_DAMAGE: usize = 64;

/// 16-byte aligned `ChrAttackData` buffer matching Elden Ring 1.16's stack frame layout (`0x270` bytes).
#[repr(C, align(16))]
pub struct ChrAttackData {
    pub raw: [u8; CHR_ATTACK_DATA_SIZE],
}

impl Default for ChrAttackData {
    fn default() -> Self {
        Self {
            raw: [0u8; CHR_ATTACK_DATA_SIZE],
        }
    }
}

impl ChrAttackData {
    #[inline]
    pub fn write_f32(&mut self, offset: usize, val: f32) {
        debug_assert!(offset + 4 <= CHR_ATTACK_DATA_SIZE);
        self.raw[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
    }

    #[inline]
    pub fn write_u8(&mut self, offset: usize, val: u8) {
        debug_assert!(offset < CHR_ATTACK_DATA_SIZE);
        self.raw[offset] = val;
    }

    #[inline]
    pub fn write_vec4(&mut self, offset: usize, v: [f32; 4]) {
        debug_assert!(offset + 16 <= CHR_ATTACK_DATA_SIZE);
        for (i, f) in v.iter().enumerate() {
            self.write_f32(offset + i * 4, *f);
        }
    }

    #[inline]
    pub fn read_i32(&self, offset: usize) -> i32 {
        debug_assert!(offset + 4 <= CHR_ATTACK_DATA_SIZE);
        i32::from_le_bytes(self.raw[offset..offset + 4].try_into().unwrap())
    }

    /// Populate verified input fields onto an already-constructed `ChrAttackData`.
    pub fn configure_physical_hit(
        &mut self,
        phys_damage: f32,
        poise_damage: f32,
        damage_level: u8,
        hit_pos: Vec3,
        hit_dir: Vec3,
        attacker_pos: Vec3,
    ) {
        let dmg = if phys_damage.is_finite() {
            phys_damage.clamp(1.0, 50_000.0)
        } else {
            1.0
        };
        let poise = if poise_damage.is_finite() {
            poise_damage.clamp(0.0, 200.0)
        } else {
            0.0
        };
        let dir = Vec3::new(hit_dir.x, 0.0, hit_dir.z).normalize_or_zero();
        let dir = if dir.length_squared() < 1e-4 {
            Vec3::Z
        } else {
            dir
        };

        // `dmgLevel == 5` (e.g. Leg Sweep knockdown/trip) uses Strike (1) impact; katana slashes use Slash (2).
        let phys_type = if damage_level == 5 { 1 } else { 2 };
        let stamina_dmg = (poise * 1.4).clamp(0.0, 200.0);
        self.write_f32(OFF_PHYS_DAMAGE, dmg);
        self.write_u8(OFF_ATK_PHYS_TYPE, phys_type);
        self.write_u8(OFF_DAMAGE_LEVEL, damage_level);
        self.write_f32(OFF_STAMINA_DAMAGE, stamina_dmg);
        self.write_f32(OFF_POISE_DAMAGE, poise);
        self.write_vec4(OFF_HIT_POS, [hit_pos.x, hit_pos.y, hit_pos.z, 1.0]);
        self.write_vec4(
            OFF_ATTACKER_POS,
            [attacker_pos.x, attacker_pos.y, attacker_pos.z, 1.0],
        );
        self.write_vec4(OFF_HIT_DIR, [dir.x, 0.0, dir.z, 0.0]);
        self.write_vec4(OFF_KNOCKBACK_DIR, [dir.x, 0.0, dir.z, 0.0]);
    }

    /// Scale all 5 linear post-defense damage multipliers (`+0x1E8..+0x1FC`) uniformly without
    /// distorting Elden Ring's non-linear flat defense curve (`W06e` bidirectional TTK pacing and
    /// `W07c` multi-hit / DoT post-defense weight partitioning).
    pub fn set_post_defense_damage_mult(&mut self, mult: f32) {
        let clamped = if mult.is_finite() {
            mult.clamp(0.05, 12.00)
        } else {
            1.0
        };
        for i in 0..5 {
            self.write_f32(OFF_POST_DEFENSE_DMG_MULT + i * 4, clamped);
        }
    }

    /// Scale linear knockback distance (`+0x200`; `0.0` suppresses knockback displacement on the
    /// stationary `[F7]` training dummy while preserving hit flinch & real stance breaks).
    pub fn set_knockback_mult(&mut self, mult: f32) {
        let clamped = if mult.is_finite() {
            mult.clamp(0.0, 2.0)
        } else {
            1.0
        };
        self.write_f32(OFF_KNOCKBACK_MULT, clamped);
    }

    #[inline]
    pub fn final_damage(&self) -> i32 {
        self.read_i32(OFF_FINAL_DAMAGE)
    }
}

type ChrAttackDataCtorFn = unsafe extern "C" fn(out: *mut ChrAttackData) -> *mut ChrAttackData;
type ChrAttackDataDtorFn = unsafe extern "C" fn(data: *mut ChrAttackData);
type ApplyAttackFn = unsafe extern "C" fn(
    damage_module: *mut c_void,
    attacker: *mut ChrIns,
    attack_data: *mut ChrAttackData,
    is_net_sync: bool,
);

#[derive(Debug, Clone, Copy)]
struct NativeDamageFns {
    ctor: ChrAttackDataCtorFn,
    dtor: ChrAttackDataDtorFn,
    apply_attack: ApplyAttackFn,
}

unsafe fn resolve_damage_fns() -> Option<NativeDamageFns> {
    // Compile-time / runtime sanity check that `ChrInsModuleContainer::damage` is at `0x98`
    // (immediately preceding `pub material` at `0xA0`).
    if offset_of!(ChrInsModuleContainer, material) != CHR_MODULES_DAMAGE_OFFSET + 8 {
        logging::log_error("DamageBridge layout assertion failed: ChrInsModuleContainer::material offset mismatch");
        return None;
    }

    let base = GetModuleHandleA(PCSTR(ptr::null())).ok()?.0 as usize;
    if base < 0x10000 {
        return None;
    }

    let check = |rva: usize, expected: [u8; 8], name: &str| -> Option<usize> {
        let va = base.checked_add(rva)?;
        let actual = ptr::read_unaligned(va as *const [u8; 8]);
        if actual != expected {
            logging::log_error(&format!(
                "DamageBridge RVA prologue mismatch for {name} (rva={rva:#x}): expected={expected:02x?} actual={actual:02x?}"
            ));
            return None;
        }
        Some(va)
    };

    let va_ctor = check(
        RVA_CHR_ATTACK_DATA_CTOR,
        PROLOGUE_CHR_ATTACK_DATA_CTOR,
        "ChrAttackData::ctor",
    )?;
    let va_dtor = check(
        RVA_CHR_ATTACK_DATA_DTOR,
        PROLOGUE_CHR_ATTACK_DATA_DTOR,
        "ChrAttackData::dtor",
    )?;
    let va_apply = check(
        RVA_CS_CHR_DAMAGE_MODULE_APPLY_ATTACK,
        PROLOGUE_CS_CHR_DAMAGE_MODULE_APPLY_ATTACK,
        "CSChrDamageModule::ApplyAttack",
    )?;

    Some(NativeDamageFns {
        ctor: mem::transmute::<usize, ChrAttackDataCtorFn>(va_ctor),
        dtor: mem::transmute::<usize, ChrAttackDataDtorFn>(va_dtor),
        apply_attack: mem::transmute::<usize, ApplyAttackFn>(va_apply),
    })
}

/// Safe queued damage event resolved by `TargetHandleKey` on the simulation thread.
#[derive(Debug, Clone, Copy)]
pub struct DamageRequest {
    pub target_handle: TargetHandleKey,
    pub phys_damage: f32,
    /// Linear post-defense weight applied at `ChrAttackData + 0x1E8..+0x1FC` (`1.0` for single-hit
    /// actions; `seg.weight` for multi-hit segments; `tick_pot / ref_pot` for DoT ticks) so
    /// multi-hit slashes and DoTs evaluate Elden Ring's flat `ATK/DEF` curve ONCE at full attack
    /// power instead of being double-penalized per sub-hit (`W07c` Gate c calibration).
    pub post_defense_weight: f32,
    pub poise_damage: f32,
    /// `0` = no flinch (DoT ticks), `1` = light flinch, `2` = medium stagger, `3` = heavy stagger.
    pub damage_level: u8,
    pub hit_pos: Vec3,
    pub hit_dir: Vec3,
    pub is_dot: bool,
    /// Native FFXIV `Action.exd` ID for data-driven Patch 6.3+ `DamageType` resolution (`0` if none).
    pub action_id: u32,
    /// Patch 6.3+ damage type (`Physical`/`Magic`/`Unique`/`None`), resolved from `Action.exd`.
    pub damage_type: DamageType,
    pub hit_emphasis: HitEmphasis,
    pub source_label: &'static str,
}

#[derive(Debug, Clone)]
pub struct DamageBridgeDiagnostics {
    pub task_registered: bool,
    pub fns_ready: bool,
    pub enabled: bool,
    pub queued_count: usize,
    pub total_queued: u64,
    pub total_applied: u64,
    pub total_skipped: u64,
    pub total_kills: u64,
    pub last_final_damage: i32,
    pub last_message: String,
}

static TASK_REGISTERED: AtomicBool = AtomicBool::new(false);
static BRIDGE_ENABLED: AtomicBool = AtomicBool::new(true);
static TOTAL_QUEUED: AtomicU64 = AtomicU64::new(0);
static TOTAL_APPLIED: AtomicU64 = AtomicU64::new(0);
static TOTAL_SKIPPED: AtomicU64 = AtomicU64::new(0);
static TOTAL_KILLS: AtomicU64 = AtomicU64::new(0);
static LAST_FINAL_DAMAGE: AtomicI32 = AtomicI32::new(0);

static DAMAGE_FNS: Mutex<Option<NativeDamageFns>> = Mutex::new(None);
static DAMAGE_QUEUE: Mutex<VecDeque<(DamageRequest, Option<u64>)>> = Mutex::new(VecDeque::new());
static HEAL_QUEUE: Mutex<VecDeque<PlayerHealRequest>> = Mutex::new(VecDeque::new());
static PARTY_QUEUE: Mutex<VecDeque<PartyHealRequest>> = Mutex::new(VecDeque::new());
static PARTY_PROBES: Mutex<VecDeque<(party::PartyTarget, PartyHitProbe)>> =
    Mutex::new(VecDeque::new());
static LAST_MSG: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, Clone, Copy)]
pub enum PartyEffect {
    Heal { flat_hp: i32, pct_of_max_hp: f32 },
    Shield { base_hp: i32, catalyze_hp: i32, expires: std::time::Instant },
    ShieldedHeal { flat_hp: i32, base_hp: i32, catalyze_hp: i32, expires: std::time::Instant },
    BarrierHeal { flat_hp: i32, kind: super::shield_pool::ShieldKind, expires: std::time::Instant },
    HealingWard(super::party::HealingWard),
    Protraction { expires: std::time::Instant },
    Excogitation { hp: i32, expires: std::time::Instant },
    Cleanse,
}

#[derive(Debug, Clone, Copy)]
pub struct PartyHealRequest {
    pub target: super::party::PartyTarget,
    pub effect: PartyEffect,
    pub source_label: &'static str,
}

pub fn enqueue_party_heal(req: PartyHealRequest) -> bool {
    if !BRIDGE_ENABLED.load(Ordering::Acquire) {
        return false;
    }
    if let PartyEffect::Heal { flat_hp, pct_of_max_hp } = req.effect {
        if flat_hp < 0 || !(0.0..=1.0).contains(&pct_of_max_hp) || (flat_hp == 0 && pct_of_max_hp == 0.0) {
            return false;
        }
    }
    let mut queue = PARTY_QUEUE.lock();
    if queue.len() >= 128 {
        return false;
    }
    queue.push_back(req);
    true
}

pub fn clear_party_heals() {
    PARTY_QUEUE.lock().clear();
}

#[derive(Clone, Copy)]
pub(crate) enum PartyHitProbe {
    SpiritChip,
    SpiritHeavy,
    PlayerHeavy,
}

impl PartyHitProbe {
    fn target_name(self) -> &'static str {
        match self {
            Self::PlayerHeavy => "玩家",
            _ => test_spirit::NAME,
        }
    }

    fn damage(self) -> combat_pacing::ProbeDamage {
        match self {
            Self::SpiritChip => combat_pacing::ProbeDamage::Chip,
            _ => combat_pacing::ProbeDamage::Heavy,
        }
    }
}

pub(crate) fn request_party_hit_probe(probe: PartyHitProbe) {
    let members = party::party_snapshot();
    let target = match probe {
        PartyHitProbe::PlayerHeavy => members[0],
        _ => test_spirit::active_handle().and_then(|handle| {
            members[1..].iter().flatten().find(|m| m.target.handle == handle).copied()
        }),
    };
    let Some(member) = target.filter(|m| m.is_alive()) else {
        test_spirit::notify(format!("{}未就绪，无法执行受击测试。", probe.target_name()));
        return;
    };
    let mut queue = PARTY_PROBES.lock();
    if queue.len() < 8 {
        queue.push_back((member.target, probe));
    }
}

pub(super) fn clear_party_hit_probes() {
    PARTY_PROBES.lock().clear();
}

fn step_party_hit_probes(now: Instant, enabled: bool) {
    let pending = std::mem::take(&mut *PARTY_PROBES.lock());
    for (target, probe) in pending {
        let result = if enabled {
            unsafe { combat_pacing::apply_party_probe(target, probe.damage(), now) }
        } else {
            None
        };
        let name = probe.target_name();
        if let Some(result) = result {
            test_spirit::notify(format!(
                "{name}受击：护盾吸收 {}，扣除 {} HP，剩余 {} HP。",
                result.absorbed, result.hp_damage, result.hp
            ));
        } else {
            test_spirit::notify(format!("{name}已离开可测试的小队槽位。"));
        }
    }
}

/// Safe queued player healing request executed on `ChrIns_PreBehaviorSafe` (zero MinHooks).
#[derive(Debug, Clone, Copy)]
pub struct PlayerHealRequest {
    pub flat_hp: i32,
    pub pct_of_max_hp: f32,
    pub source_label: &'static str,
}

/// Enqueue a safe native player HP recovery (e.g. `内丹`, `浴血`, `通天眼` HoT) that executes on
/// the next `ChrIns_PreBehaviorSafe` barrier and pushes an exact green `Healing` event to `CombatEventFeed`.
pub fn enqueue_player_heal(flat_hp: i32, pct_of_max_hp: f32, source_label: &'static str) -> bool {
    if !BRIDGE_ENABLED.load(Ordering::Acquire) {
        return false;
    }
    let pct = if pct_of_max_hp.is_finite() {
        pct_of_max_hp.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if flat_hp <= 0 && pct <= 0.0 {
        return false;
    }
    let mut q = HEAL_QUEUE.lock();
    if q.len() >= 32 {
        q.pop_front();
    }
    q.push_back(PlayerHealRequest {
        flat_hp: flat_hp.max(0),
        pct_of_max_hp: pct,
        source_label,
    });
    true
}

pub fn clear_player_heals() {
    HEAL_QUEUE.lock().clear();
}

/// Optional simulation-thread safe-barrier hook called every `ChrIns_PreBehaviorSafe` tick
/// (used by Gate c world scan & Gate d Third Eye safe-frame monitor — 0 extra tasks/MinHooks).
static SAFE_TICK_HOOK: Mutex<Option<fn()>> = Mutex::new(None);

pub fn register_safe_tick_hook(hook: fn()) {
    *SAFE_TICK_HOOK.lock() = Some(hook);
}

fn set_msg(msg: String) {
    *LAST_MSG.lock() = Some(msg);
}

pub fn is_enabled() -> bool {
    BRIDGE_ENABLED.load(Ordering::Acquire)
}

pub fn set_enabled(enabled: bool) {
    BRIDGE_ENABLED.store(enabled, Ordering::Release);
}

pub fn diagnostics() -> DamageBridgeDiagnostics {
    DamageBridgeDiagnostics {
        task_registered: TASK_REGISTERED.load(Ordering::Acquire),
        fns_ready: DAMAGE_FNS.lock().is_some(),
        enabled: BRIDGE_ENABLED.load(Ordering::Acquire),
        queued_count: DAMAGE_QUEUE.lock().len(),
        total_queued: TOTAL_QUEUED.load(Ordering::Relaxed),
        total_applied: TOTAL_APPLIED.load(Ordering::Relaxed),
        total_skipped: TOTAL_SKIPPED.load(Ordering::Relaxed),
        total_kills: TOTAL_KILLS.load(Ordering::Relaxed),
        last_final_damage: LAST_FINAL_DAMAGE.load(Ordering::Relaxed),
        last_message: LAST_MSG
            .lock()
            .clone()
            .unwrap_or_else(|| "Idle".to_string()),
    }
}

/// Enqueue a native damage request to be executed on the next `ChrIns_PreBehaviorSafe` barrier.
pub fn enqueue_damage(req: DamageRequest) -> bool {
    enqueue_cast_damage(req, None)
}

pub(crate) fn enqueue_cast_damage(req: DamageRequest, cast_id: Option<u64>) -> bool {
    if !BRIDGE_ENABLED.load(Ordering::Acquire) || !req.target_handle.is_valid() {
        return false;
    }
    if !req.phys_damage.is_finite() || req.phys_damage <= 0.0 {
        return false;
    }
    let mut q = DAMAGE_QUEUE.lock();
    if q.len() >= MAX_QUEUED_DAMAGE {
        q.pop_front();
    }
    q.push_back((req, cast_id));
    TOTAL_QUEUED.fetch_add(1, Ordering::Relaxed);
    true
}

/// Gate b isolated single-shot probe: deal a controlled 120-phys-damage test strike to the
/// currently locked-on enemy so live HP drop, stagger/aggro, kill+runes, and target HUD sync
/// can be verified independently before full combat wiring.
pub fn enqueue_gate_b_probe(
    target_handle: TargetHandleKey,
    target_pos: Vec3,
    player_pos: Vec3,
) -> Result<(), &'static str> {
    if !TASK_REGISTERED.load(Ordering::Acquire) {
        ensure_task_registered();
        if !TASK_REGISTERED.load(Ordering::Acquire) {
            return Err("DamageBridge CSTask 尚未就绪");
        }
    }
    if DAMAGE_FNS.lock().is_none() {
        return Err("原生伤害函数序言校验未通过");
    }
    if !target_handle.is_valid() {
        return Err("当前未锁定有效目标");
    }
    let dir = Vec3::new(target_pos.x - player_pos.x, 0.0, target_pos.z - player_pos.z)
        .normalize_or_zero();
    let ok = enqueue_damage(DamageRequest {
        target_handle,
        phys_damage: 140.0,
        post_defense_weight: 1.0,
        poise_damage: 18.0,
        damage_level: 1,
        hit_pos: target_pos + Vec3::Y * 1.1,
        hit_dir: dir,
        is_dot: false,
        action_id: 0,
        damage_type: DamageType::Physical,
        hit_emphasis: HitEmphasis::Normal,
        source_label: "GateB-Probe",
    });
    if ok {
        Ok(())
    } else {
        Err("伤害桥接已禁用或请求无效")
    }
}

/// Lazily register our single simulation-thread task at `CSTaskGroupIndex::ChrIns_PreBehaviorSafe`
/// (single-threaded safe barrier, ZERO MinHooks, full `catch_unwind`).
pub fn ensure_task_registered() {
    if TASK_REGISTERED.load(Ordering::Acquire) {
        return;
    }
    let res = panic::catch_unwind(|| {
        if let Ok(cs_task) = unsafe { CSTaskImp::instance() } {
            if TASK_REGISTERED
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let fns = unsafe { resolve_damage_fns() };
                let fns_ok = fns.is_some();
                *DAMAGE_FNS.lock() = fns;

                let handle = cs_task.run_recurring(
                    |_task_data: &FD4TaskData| {
                        let _ = panic::catch_unwind(|| {
                            step_damage_bridge_task();
                        });
                    },
                    CSTaskGroupIndex::ChrIns_PreBehaviorSafe,
                );
                mem::forget(handle);
                logging::log_info(&format!(
                    "DamageBridge registered CSTaskImp recurring task at ChrIns_PreBehaviorSafe (0 MinHooks, fns_ready={fns_ok})"
                ));
                set_msg(format!(
                    "CSTask registered (ChrIns_PreBehaviorSafe, fns={fns_ok})"
                ));
            }
        }
    });
    if let Err(e) = res {
        overlay::trip_fault("damage_bridge::ensure_task_registered", e);
    }
}

/// Read `CSChrDamageModule*` at verified offset `+0x98` of `ChrInsModuleContainer`.
#[inline]
pub(super) unsafe fn safe_read_damage_module_ptr(modules: *const ChrInsModuleContainer) -> Option<*mut c_void> {
    let raw = ptr::read_unaligned((modules as *const u8).add(CHR_MODULES_DAMAGE_OFFSET) as *const usize);
    if !is_valid_user_ptr::<usize>(raw) {
        return None;
    }
    Some(raw as *mut c_void)
}

fn step_damage_bridge_task() {
    if overlay::is_faulted() {
        DAMAGE_QUEUE.lock().clear();
        clear_party_heals();
        super::party::set_active(false);
        test_spirit::publish_world_ready(false);
        step_party(false);
        crate::combat::combat_pacing::publish_main_player_ptrs(0, 0, 0);
        return;
    }

    let has_live_player = publish_live_player_damage_pointers();
    crate::demo_mode::step_boss_intro_replay(has_live_player, Instant::now());

    // Run simulation-thread safe-barrier hooks (Gate d Third Eye + Training Dummy — 0 extra tasks/MinHooks).
    if let Some(hook) = *SAFE_TICK_HOOK.lock() {
        hook();
    }
    crate::combat::dummy::step_dummy_safe_frame();
    step_party(BRIDGE_ENABLED.load(Ordering::Acquire) && super::combat_pacing::allows_party_effects());

    // Drain any queued safe player heals (`内丹`, `浴血`, `通天眼` HoT) on the simulation thread.
    let pending_heals: Vec<PlayerHealRequest> = {
        let mut hq = HEAL_QUEUE.lock();
        if hq.is_empty() {
            Vec::new()
        } else {
            hq.drain(..).collect()
        }
    };
    if !pending_heals.is_empty() && BRIDGE_ENABLED.load(Ordering::Acquire) {
        unsafe {
            if let Ok(world) = WorldChrMan::instance_mut() {
                if let Some(player) = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)) {
                    if let Some(modules) =
                        crate::combat::target::safe_owned_mut(ptr::addr_of_mut!(player.chr_ins.modules))
                    {
                        let player_pos = safe_owned_ref(ptr::addr_of!(modules.physics))
                            .map(|ph| Vec3::new(ph.position.0, ph.position.1, ph.position.2))
                            .unwrap_or(Vec3::ZERO);
                        if let Some(data_mod) =
                            crate::combat::target::safe_owned_mut(ptr::addr_of_mut!(modules.data))
                        {
                            for hreq in pending_heals {
                                let cur = data_mod.hp;
                                let max = data_mod.max_hp;
                                if cur <= 0 || max <= 0 {
                                    break;
                                }
                                let raw_heal = hreq
                                    .flat_hp
                                    .saturating_add(((max as f32) * hreq.pct_of_max_hp).round() as i32)
                                    .max(1);
                                let next_hp = cur.saturating_add(raw_heal).min(max);
                                let actual = (next_hp - cur).max(0);
                                data_mod.hp = next_hp;
                                if actual > 0 {
                                    push_bridge_heal(PendingBridgeHeal {
                                        world_pos: player_pos + Vec3::Y * 1.55,
                                        source_name: hreq.source_label.to_string(),
                                        amount: actual,
                                        party_ally: None,
                                    });
                                    logging::log_info(&format!(
                                        "DamageBridge HEAL [{}] +{}HP ({}->{}/{})",
                                        hreq.source_label, actual, cur, next_hp, max
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Fast path when queue is empty (~2ns lockless check avoided by cheap try_lock or len check).
    let pending: Vec<_> = {
        let mut q = DAMAGE_QUEUE.lock();
        if q.is_empty() {
            return;
        }
        q.drain(..).collect()
    };

    if !BRIDGE_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(fns) = *DAMAGE_FNS.lock() else {
        return;
    };

    unsafe {
        let Ok(world) = WorldChrMan::instance_mut() else {
            return;
        };

        // Resolve player pointer & position safely (never cast a null pointer).
        let (player_chr_ptr, player_handle, player_pos) = {
            let Some(player) = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)) else {
                return;
            };
            let pos = safe_owned_ref(ptr::addr_of!(player.chr_ins.modules))
                .and_then(|m| safe_owned_ref(ptr::addr_of!(m.physics)))
                .map(|ph| Vec3::new(ph.position.0, ph.position.1, ph.position.2))
                .unwrap_or(Vec3::ZERO);
            (
                ptr::addr_of_mut!(player.chr_ins) as *mut ChrIns,
                player.chr_ins.field_ins_handle,
                pos,
            )
        };

        for (req, cast_id) in pending {
            let handle = req.target_handle.to_handle();
            if handle == player_handle {
                TOTAL_SKIPPED.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let Some(target) = safe_resolve_chr_ins_mut(world, handle) else {
                TOTAL_SKIPPED.fetch_add(1, Ordering::Relaxed);
                logging::log_warn(&format!(
                    "DamageBridge SKIP [{}] reason=resolve_none handle=(c={}, idx={}, blk={})",
                    req.source_label,
                    handle.selector.container(),
                    handle.selector.index(),
                    handle.block_id.0
                ));
                continue;
            };

            // Final safety check on the simulation thread right before applying native attack:
            if target.chr_flags1c5.death_flag()
                || target.chr_flags1c5.is_invincible()
                || target.debug_flags.disabled_hit()
                || target.debug_flags.character_disabled()
            {
                TOTAL_SKIPPED.fetch_add(1, Ordering::Relaxed);
                logging::log_warn(&format!(
                    "DamageBridge SKIP [{}] reason=chr_flags npc={} team={} dead={} inv={} no_hit={}",
                    req.source_label,
                    target.npc_id,
                    target.team_type,
                    target.chr_flags1c5.death_flag(),
                    target.chr_flags1c5.is_invincible(),
                    target.debug_flags.disabled_hit(),
                ));
                continue;
            }

            let Some(modules) = safe_owned_ref(ptr::addr_of!(target.modules)) else {
                TOTAL_SKIPPED.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let Some(data_mod) = safe_owned_ref(ptr::addr_of!(modules.data)) else {
                TOTAL_SKIPPED.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let hp_before = data_mod.hp;
            if hp_before <= 0 {
                TOTAL_SKIPPED.fetch_add(1, Ordering::Relaxed);
                continue;
            }

            // Respect TAE / throw invincibility on the target as well.
            if let Some(af) = safe_owned_ref(ptr::addr_of!(modules.action_flag)) {
                let flags = af.action_modifiers_flags;
                if flags.perfect_invincibility()
                    || flags.invincible_during_throw_attacker()
                    || flags.invincible_excluding_throw_attacks_defender()
                {
                    TOTAL_SKIPPED.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            }

            let Some(dmg_mod_ptr) = safe_read_damage_module_ptr(modules as *const ChrInsModuleContainer)
            else {
                TOTAL_SKIPPED.fetch_add(1, Ordering::Relaxed);
                continue;
            };

            let is_dummy = crate::combat::dummy::is_active_dummy_handle(req.target_handle);
            let mut atk_data = ChrAttackData::default();
            (fns.ctor)(&mut atk_data as *mut ChrAttackData);
            atk_data.configure_physical_hit(
                req.phys_damage,
                req.poise_damage,
                if is_dummy { 0 } else { req.damage_level },
                req.hit_pos,
                req.hit_dir,
                player_pos + Vec3::Y * 1.1,
            );
            let out_mult = crate::combat::combat_pacing::effective_player_outgoing_mult();
            let weight = if req.post_defense_weight.is_finite() && req.post_defense_weight > 0.0 {
                req.post_defense_weight.clamp(0.05, 12.0)
            } else {
                1.0
            };
            let combined_post_mult = (out_mult * weight).clamp(0.05, 12.0);
            if (combined_post_mult - 1.0).abs() > 1e-4 {
                atk_data.set_post_defense_damage_mult(combined_post_mult);
            }
            if is_dummy {
                atk_data.set_knockback_mult(0.0);
            }
            (fns.apply_attack)(
                dmg_mod_ptr,
                player_chr_ptr,
                &mut atk_data as *mut ChrAttackData,
                false,
            );
            let final_dmg = atk_data.final_damage();
            (fns.dtor)(&mut atk_data as *mut ChrAttackData);

            let hp_after = safe_owned_ref(ptr::addr_of!(modules.data))
                .map(|d| d.hp)
                .unwrap_or(hp_before);

            if is_dummy {
                if let Some(mods_mut) = safe_owned_mut(ptr::addr_of_mut!(target.modules)) {
                    crate::combat::dummy::consume_post_attack_dummy_stance(
                        req.target_handle,
                        mods_mut,
                    );
                }
            }

            let killed = hp_before > 0 && hp_after <= 0;
            let settled_dmg = if final_dmg > 0 {
                final_dmg
            } else {
                (hp_before - hp_after).max(0)
            };

            TOTAL_APPLIED.fetch_add(1, Ordering::Relaxed);
            LAST_FINAL_DAMAGE.store(settled_dmg, Ordering::Relaxed);
            if killed {
                TOTAL_KILLS.fetch_add(1, Ordering::Relaxed);
            }

            if settled_dmg > 0 {
                if let Some(cast_id) = cast_id.filter(|_| !req.is_dot) {
                    party::on_confirmed_tank_hit(cast_id, req.action_id, req.target_handle, Instant::now());
                }
                let target_name =
                    resolve_chr_display_name(handle, target.npc_id, target.npc_param_id);
                push_bridge_damage_dealt(PendingBridgeDamage {
                    target_handle: req.target_handle,
                    target_name,
                    world_pos: req.hit_pos,
                    action_name: req.source_label.to_string(),
                    amount: settled_dmg,
                    is_dot: req.is_dot,
                    damage_type: if req.is_dot {
                        DamageType::None
                    } else {
                        req.damage_type
                    },
                    emphasis: req.hit_emphasis,
                    killed,
                });
            }

            let msg = format!(
                "[{}] dmg={} (in={:.0} w={:.2} dl={} dot={}) hp: {}->{} killed={}",
                req.source_label,
                settled_dmg,
                req.phys_damage,
                weight,
                req.damage_level,
                req.is_dot,
                hp_before,
                hp_after,
                killed
            );
            logging::log_info(&format!("DamageBridge APPLY -> {msg}"));
            set_msg(msg);
        }
    }
}

fn publish_live_player_damage_pointers() -> bool {
    // Use the simulation barrier so ApplyAttackImpl can classify the player by pointer identity.
    let live_player = unsafe {
        WorldChrMan::instance_mut().ok()
            .and_then(|world| safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)))
            .and_then(|player| {
                let chr = ptr::addr_of!(player.chr_ins) as usize;
                let modules = safe_owned_ref(ptr::addr_of!(player.chr_ins.modules))?;
                let damage = safe_read_damage_module_ptr(modules as *const ChrInsModuleContainer)? as usize;
                let data_addr = ptr::read_unaligned(ptr::addr_of!(modules.data).cast::<usize>());
                let data = is_valid_user_ptr::<eldenring::cs::CSChrDataModule>(data_addr)
                    .then_some(data_addr)
                    .unwrap_or(0);
                Some((damage, chr, data))
            })
    };
    let (damage, chr, data) = live_player.unwrap_or((0, 0, 0));
    combat_pacing::publish_main_player_ptrs(damage, chr, data);
    if live_player.is_none() { super::tank::clear(); }
    live_player.is_some()
}

fn step_party(enabled: bool) {
    let now = Instant::now();
    unsafe {
        let mut world = WorldChrMan::instance_mut().ok();
        let _hits = party::lock_hit();
        super::tank::step_native(world.as_deref_mut(), now);
        test_spirit::step(world.as_deref_mut(), now);
        party::step_roster(world, enabled, now);
    }
    let pending = std::mem::take(&mut *PARTY_QUEUE.lock());
    if enabled {
        for req in pending {
            party::apply_party_request(req, now);
        }
    }
    step_party_hit_probes(now, enabled);
    if enabled {
        party::step_periodic_effects(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chr_attack_data_layout_alignment_and_field_writers_match_verified_offsets() {
        assert_eq!(std::mem::size_of::<ChrAttackData>(), 0x270);
        assert_eq!(std::mem::align_of::<ChrAttackData>(), 16);
        assert_eq!(
            offset_of!(ChrInsModuleContainer, material),
            CHR_MODULES_DAMAGE_OFFSET + 8,
            "ChrInsModuleContainer::damage must sit at exact offset 0x98"
        );

        let mut atk = ChrAttackData::default();
        atk.configure_physical_hit(
            320.5,
            24.0,
            2,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(0.0, 0.0, 5.0),
            Vec3::new(-1.0, 0.5, -2.0),
        );
        let phys = f32::from_le_bytes(atk.raw[OFF_PHYS_DAMAGE..OFF_PHYS_DAMAGE + 4].try_into().unwrap());
        let stam = f32::from_le_bytes(atk.raw[OFF_STAMINA_DAMAGE..OFF_STAMINA_DAMAGE + 4].try_into().unwrap());
        let poise = f32::from_le_bytes(atk.raw[OFF_POISE_DAMAGE..OFF_POISE_DAMAGE + 4].try_into().unwrap());
        assert!((phys - 320.5).abs() < 1e-4);
        assert!((poise - 24.0).abs() < 1e-4, "real stance damage must write to +0x100");
        assert!((stam - 24.0 * 1.4).abs() < 1e-3, "guard stamina damage must write to +0x028");
        assert_eq!(OFF_POISE_DAMAGE, 0x100);
        assert_eq!(atk.raw[OFF_ATK_PHYS_TYPE], 2);
        assert_eq!(atk.raw[OFF_DAMAGE_LEVEL], 2);

        let read_position = |offset: usize| {
            std::array::from_fn::<_, 4, _>(|axis| {
                let start = offset + axis * 4;
                f32::from_le_bytes(atk.raw[start..start + 4].try_into().unwrap())
            })
        };
        assert_eq!(read_position(0x190), [-1.0, 0.5, -2.0, 1.0]);
        assert_eq!(read_position(0x1a0), [1.0, 2.0, 3.0, 1.0]);
        let dir_z = f32::from_le_bytes(atk.raw[OFF_HIT_DIR + 8..OFF_HIT_DIR + 12].try_into().unwrap());
        assert!((dir_z - 1.0).abs() < 1e-5);
        let kb_z = f32::from_le_bytes(atk.raw[OFF_KNOCKBACK_DIR + 8..OFF_KNOCKBACK_DIR + 12].try_into().unwrap());
        assert!((kb_z - 1.0).abs() < 1e-5);

        // Simulate engine writing final damage to +0x228
        atk.raw[OFF_FINAL_DAMAGE..OFF_FINAL_DAMAGE + 4].copy_from_slice(&287i32.to_le_bytes());
        assert_eq!(atk.final_damage(), 287);

        // Verify post-defense linear multipliers (+0x1E8..+0x1FC) & knockback multiplier (+0x200)
        atk.set_post_defense_damage_mult(0.85);
        for i in 0..5 {
            let off = OFF_POST_DEFENSE_DMG_MULT + i * 4;
            let v = f32::from_le_bytes(atk.raw[off..off + 4].try_into().unwrap());
            assert!((v - 0.85).abs() < 1e-5);
        }
        atk.set_knockback_mult(0.0);
        let kb = f32::from_le_bytes(
            atk.raw[OFF_KNOCKBACK_MULT..OFF_KNOCKBACK_MULT + 4]
                .try_into()
                .unwrap(),
        );
        assert_eq!(kb, 0.0);
    }

    #[test]
    fn damage_queue_rejects_invalid_handle_or_non_positive_damage() {
        assert!(!enqueue_damage(DamageRequest {
            target_handle: TargetHandleKey::EMPTY,
            phys_damage: 100.0,
            post_defense_weight: 1.0,
            poise_damage: 10.0,
            damage_level: 1,
            hit_pos: Vec3::ZERO,
            hit_dir: Vec3::Z,
            is_dot: false,
            action_id: 0,
            damage_type: DamageType::Physical,
            hit_emphasis: HitEmphasis::Normal,
            source_label: "test",
        }));
        assert!(!enqueue_damage(DamageRequest {
            target_handle: TargetHandleKey {
                selector_raw: 0x1010_0001,
                block_id_raw: 1,
            },
            phys_damage: 0.0,
            post_defense_weight: 1.0,
            poise_damage: 10.0,
            damage_level: 1,
            hit_pos: Vec3::ZERO,
            hit_dir: Vec3::Z,
            is_dot: false,
            action_id: 0,
            damage_type: DamageType::Physical,
            hit_emphasis: HitEmphasis::Normal,
            source_label: "test",
        }));
    }
}
