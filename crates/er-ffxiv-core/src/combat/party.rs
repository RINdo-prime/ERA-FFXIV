//! Runtime-only roster for the player and up to four offline allies.

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use eldenring::cs::{CSChrDataModule, CSChrPhysicsModule, ChrIns, ChrInsExt, WorldChrMan};
use glam::Vec3;
use parking_lot::{Mutex, ReentrantMutex};

use super::damage_bridge::{safe_read_damage_module_ptr, PartyEffect, PartyHealRequest};
use super::events::{push_bridge_heal, PendingBridgeHeal};
use super::shield_pool::{ShieldKind, ShieldPool, ShieldSnapshot};
use super::target::{is_valid_user_ptr, safe_opt_owned_mut, safe_owned_ref, TargetHandleKey};

pub const PARTY_SIZE: usize = 5;

#[derive(Clone, Copy, Debug)]
pub enum TankDefense {
    Oblation,
    DarkMissionary,
    ShadowWall,
    ShadowedVigil,
    DarkMind,
    Rampart,
    LimitBreak,
}

const TANK_DEFENSE_COUNT: usize = TankDefense::LimitBreak as usize + 1;

#[derive(Clone, Copy)]
struct Defense {
    until: Instant,
    multiplier: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PartyTarget {
    pub handle: TargetHandleKey,
    generation: u64,
}

impl PartyTarget {
    pub const fn new(handle: TargetHandleKey, generation: u64) -> Self {
        Self { handle, generation }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct HealingWard {
    pub status_id: u32,
    pub expires: Instant,
    pub healing_magic_multiplier: f32,
    pub magic_damage_multiplier: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct PartyMemberSnapshot {
    pub target: PartyTarget,
    pub is_player: bool,
    pub hp: i32,
    pub max_hp: i32,
    pub position: Vec3,
    pub shield: ShieldSnapshot,
    pub galvanize_remaining_secs: f32,
    pub catalyze_remaining_secs: f32,
    pub healing_received_remaining_secs: f32,
    pub excogitation_remaining_secs: f32,
    pub mitigation_remaining_secs: f32,
    pub movement_remaining_secs: f32,
    pub seraphic_remaining_secs: f32,
    pub blackest_night_remaining_secs: f32,
    pub oblation_remaining_secs: f32,
    pub dark_missionary_remaining_secs: f32,
    pub healing_ward: Option<HealingWard>,
}

impl PartyMemberSnapshot {
    pub fn is_alive(self) -> bool {
        self.hp > 0 && self.max_hp > 0
    }

    pub fn healing_magic_multiplier(self) -> f32 {
        self.healing_ward.map_or(1.0, |ward| ward.healing_magic_multiplier)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PartyFieldSnapshot {
    pub position: Vec3,
    pub radius: f32,
    pub remaining_secs: f32,
}

#[derive(Clone, Copy)]
struct Field {
    position: Vec3,
    radius: f32,
    expires: Instant,
    next_tick: Instant,
    hot_hp: [i32; 2],
}

#[derive(Clone, Copy)]
struct Member {
    target: PartyTarget,
    chr: usize,
    module: usize,
    data: usize,
    physics: usize,
    anim_id: i32,
    hp: i32,
    max_hp: i32,
    position: Vec3,
    shield: ShieldPool,
    fortify: Option<Instant>,
    native_max: Option<(i32, i32)>,
    excogitation: Option<(i32, Instant)>,
    native_motion: Option<(f32, f32)>,
    mitigation: Option<Instant>,
    movement: Option<Instant>,
    healing_ward: Option<HealingWard>,
    tank_defense: [Option<Defense>; TANK_DEFENSE_COUNT],
    vigil_heal: Option<Instant>,
}

impl Member {
    fn snapshot(self, is_player: bool, now: Instant) -> PartyMemberSnapshot {
        PartyMemberSnapshot {
            target: self.target,
            is_player,
            hp: self.hp,
            max_hp: self.max_hp,
            position: self.position,
            shield: self.shield.snapshot(self.max_hp, now),
            galvanize_remaining_secs: self.shield.remaining_secs(ShieldKind::Galvanize, now),
            catalyze_remaining_secs: self.shield.remaining_secs(ShieldKind::Catalyze, now),
            healing_received_remaining_secs: remaining(self.fortify, now),
            excogitation_remaining_secs: remaining(self.excogitation.map(|(_, end)| end), now),
            mitigation_remaining_secs: remaining(self.mitigation, now),
            movement_remaining_secs: remaining(self.movement, now),
            seraphic_remaining_secs: self.shield.remaining_secs(ShieldKind::Seraphic, now),
            blackest_night_remaining_secs: self
                .shield
                .remaining_secs(ShieldKind::BlackestNight, now),
            oblation_remaining_secs: remaining(
                self.tank_defense[TankDefense::Oblation as usize].map(|d| d.until),
                now,
            ),
            dark_missionary_remaining_secs: remaining(
                self.tank_defense[TankDefense::DarkMissionary as usize].map(|d| d.until),
                now,
            ),
            healing_ward: self.healing_ward.filter(|ward| ward.expires > now),
        }
    }
}

struct Party {
    members: [Option<Member>; PARTY_SIZE],
    generation: u64,
    field: Option<Field>,
    ally_damage: f32,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ALLY_DAMAGE_ENABLED: AtomicBool = AtomicBool::new(false);
static MODULES: [AtomicUsize; PARTY_SIZE] = [const { AtomicUsize::new(0) }; PARTY_SIZE];
static HIT_LOCK: ReentrantMutex<()> = ReentrantMutex::new(());
static PARTY: Mutex<Party> = Mutex::new(Party {
    members: [None; PARTY_SIZE],
    generation: 0,
    field: None,
    ally_damage: 1.0,
});

fn remaining(expires: Option<Instant>, now: Instant) -> f32 {
    expires.map_or(0.0, |t| t.saturating_duration_since(now).as_secs_f32())
}

pub fn set_active(active: bool) -> bool {
    if ACTIVE.load(Ordering::Acquire) == active {
        return false;
    }
    let _hit = lock_hit();
    let mut party = PARTY.lock();
    if !active {
        party.field = None;
        party.ally_damage = 1.0;
        ALLY_DAMAGE_ENABLED.store(false, Ordering::Release);
        for member in party.members.iter_mut().flatten() {
            member.shield = ShieldPool::default();
            member.fortify = None;
            member.excogitation = None;
            member.mitigation = None;
            member.movement = None;
            member.healing_ward = None;
            member.tank_defense = [None; TANK_DEFENSE_COUNT];
            member.vigil_heal = None;
        }
    }
    ACTIVE.store(active, Ordering::Release);
    true
}

pub fn party_snapshot() -> [Option<PartyMemberSnapshot>; PARTY_SIZE] {
    if !ACTIVE.load(Ordering::Acquire) {
        return [None; PARTY_SIZE];
    }
    let now = Instant::now();
    let party = PARTY.lock();
    std::array::from_fn(|i| party.members[i].map(|member| member.snapshot(i == 0, now)))
}

pub fn shield_snapshot(target: PartyTarget) -> Option<ShieldSnapshot> {
    party_snapshot()
        .into_iter()
        .flatten()
        .find(|m| m.target == target)
        .map(|m| m.shield)
}

pub fn blackest_night_remaining(target: PartyTarget, now: Instant) -> f32 {
    PARTY.lock().members.iter().flatten().find(|member| member.target == target)
        .map_or(0.0, |member| member.shield.remaining_secs(ShieldKind::BlackestNight, now))
}

pub fn grant_blackest_night(target: PartyTarget, now: Instant) -> bool {
    grant_blackest_night_with_fraction(target, 0.25, now)
}

pub fn grant_blackest_night_with_fraction(
    target: PartyTarget,
    hp_fraction: f32,
    now: Instant,
) -> bool {
    let _hit = lock_hit();
    let mut party = PARTY.lock();
    let Some(member) = party
        .members
        .iter_mut()
        .flatten()
        .find(|m| m.target == target && m.hp > 0 && ACTIVE.load(Ordering::Acquire))
    else {
        return false;
    };
    let pct = (hp_fraction.clamp(0.05, 1.0) * 100.0).round() as i64;
    let shield_hp = ((i64::from(member.max_hp) * pct) / 100).max(1) as i32;
    member.shield.grant(
        ShieldKind::BlackestNight,
        shield_hp,
        Duration::from_secs(7),
        now,
    );
    true
}

pub fn tank_defense(target: Option<PartyTarget>, kind: TankDefense, mult: f32, until: Instant) {
    let _hit = lock_hit();
    if !ACTIVE.load(Ordering::Acquire) { return; }
    for member in PARTY.lock().members.iter_mut().flatten()
        .filter(|m| m.hp > 0 && target.is_none_or(|target| m.target == target))
    {
        member.tank_defense[kind as usize] = Some(Defense { until, multiplier: mult });
        if matches!(kind, TankDefense::ShadowedVigil) {
            member.vigil_heal = Some(until + Duration::from_secs(5));
        }
    }
}

pub fn tank_defense_remaining(target: PartyTarget, kind: TankDefense, now: Instant) -> f32 {
    let party = PARTY.lock();
    let buff = party.members.iter().flatten().find(|m| m.target == target)
        .and_then(|m| m.tank_defense[kind as usize]);
    remaining(buff.map(|buff| buff.until), now)
}

pub fn vigil_heal_remaining(target: PartyTarget, now: Instant) -> f32 {
    let party = PARTY.lock();
    remaining(party.members.iter().flatten().find(|m| m.target == target)
        .and_then(|m| m.vigil_heal), now)
}

pub fn choose_tank_support_target(
    members: &[Option<PartyMemberSnapshot>; PARTY_SIZE],
    selected: Option<PartyTarget>,
    smart: bool,
) -> Option<PartyMemberSnapshot> {
    let alive = members.iter().flatten().copied().filter(|m| m.is_alive());
    alive.clone().find(|m| Some(m.target) == selected)
        .or_else(|| smart.then(|| {
            alive.clone().filter(|m| !m.is_player && m.hp < m.max_hp).min_by(|a, b| {
                (i64::from(a.hp) * i64::from(b.max_hp)).cmp(&(i64::from(b.hp) * i64::from(a.max_hp)))
            })
        }).flatten())
        .or_else(|| alive.clone().find(|m| m.is_player))
}

pub fn choose_heal_target(
    members: &[Option<PartyMemberSnapshot>; PARTY_SIZE],
    selected: Option<PartyTarget>,
) -> Option<PartyMemberSnapshot> {
    choose_heal_target_below(members, selected, 85)
}

pub fn choose_heal_target_below(
    members: &[Option<PartyMemberSnapshot>; PARTY_SIZE],
    selected: Option<PartyTarget>,
    hp_percent: i64,
) -> Option<PartyMemberSnapshot> {
    let alive = members.iter().flatten().copied().filter(|m| m.is_alive());
    if let Some(explicit) = alive.clone().find(|m| Some(m.target) == selected) {
        return Some(explicit);
    }
    alive
        .clone()
        .filter(|m| hp_below(*m, hp_percent))
        .min_by(|a, b| {
            (i64::from(a.hp) * i64::from(b.max_hp)).cmp(&(i64::from(b.hp) * i64::from(a.max_hp)))
        })
        .or_else(|| alive.clone().find(|m| m.is_player))
        .or_else(|| alive.into_iter().next())
}

pub fn hp_below(member: PartyMemberSnapshot, percent: i64) -> bool {
    i64::from(member.hp) * 100 < i64::from(member.max_hp) * percent
}

pub fn in_field(position: Vec3, center: Vec3, radius: f32) -> bool {
    let delta = position - center;
    delta.y.abs() <= 4.0 && delta.x * delta.x + delta.z * delta.z <= radius * radius
}

const HOT_INTERVAL: Duration = Duration::from_secs(3);

pub fn set_field(position: Vec3, radius: f32, duration: Duration, hot_hp: [i32; 2]) {
    let now = Instant::now();
    PARTY.lock().field = Some(Field {
        position,
        radius,
        expires: now + duration,
        next_tick: now + HOT_INTERVAL,
        hot_hp,
    });
}

pub fn field_snapshot() -> Option<PartyFieldSnapshot> {
    let field = PARTY.lock().field?;
    let remaining_secs = remaining(Some(field.expires), Instant::now());
    (remaining_secs > 0.0).then_some(PartyFieldSnapshot {
        position: field.position,
        radius: field.radius,
        remaining_secs,
    })
}

pub fn set_party_defense(mitigation: Duration, movement: Duration) {
    let now = Instant::now();
    let mut party = PARTY.lock();
    for member in party
        .members
        .iter_mut()
        .flatten()
        .filter(|member| member.hp > 0)
    {
        member.mitigation = Some(now + mitigation);
        member.movement = Some(now + movement);
    }
}

pub fn set_ally_damage_multiplier(multiplier: f32) {
    PARTY.lock().ally_damage = multiplier;
    ALLY_DAMAGE_ENABLED.store(multiplier != 1.0, Ordering::Release);
}

pub(crate) fn ally_damage_enabled() -> bool {
    ALLY_DAMAGE_ENABLED.load(Ordering::Acquire)
}

pub(crate) fn incoming_multiplier(
    center: Option<(Vec3, f32)>,
    pos: Vec3,
    party_defense: bool,
) -> f32 {
    let field = center.is_some_and(|(center, radius)| in_field(pos, center, radius));
    (if field { 0.9 } else { 1.0 }) * (if party_defense { 0.9 } else { 1.0 })
}

pub(crate) fn hit_slot(module: usize) -> Option<usize> {
    if module == 0 || !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    MODULES
        .iter()
        .position(|p| p.load(Ordering::Acquire) == module)
}

pub(crate) fn ally_outgoing_multiplier(chr: usize) -> f32 {
    if chr == 0 || !ACTIVE.load(Ordering::Acquire) {
        return 1.0;
    }
    let party = PARTY.lock();
    if party.ally_damage != 1.0
        && party.members[1..]
            .iter()
            .flatten()
            .any(|m| m.chr == chr && m.hp > 0)
    {
        party.ally_damage
    } else {
        1.0
    }
}

pub(crate) fn lock_hit() -> parking_lot::ReentrantMutexGuard<'static, ()> {
    HIT_LOCK.lock()
}

#[derive(Clone, Copy)]
pub(crate) struct PartyHit {
    pub target: PartyTarget,
    pub data: *mut CSChrDataModule,
    pub position: Vec3,
    pub shield: i32,
    pub mitigation: f32,
    pub magic_mitigation: f32,
}

pub(super) fn probe_slot(target: PartyTarget) -> Option<(usize, usize)> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    PARTY
        .lock()
        .members
        .iter()
        .enumerate()
        .find_map(|(slot, member)| {
            member.filter(|m| m.target == target && m.hp > 0).map(|m| (slot, m.module))
        })
}

/// Called on the matching damage module while holding the hit lock.
pub(crate) unsafe fn snapshot_hit(slot: usize, module: usize, now: Instant) -> Option<PartyHit> {
    let party = PARTY.lock();
    let member = party.members[slot].filter(|m| m.module == module)?;
    let data = member.data as *mut CSChrDataModule;
    if (*data).hp <= 0 || (*data).owner.as_ptr() as usize != member.chr {
        return None;
    }
    let p = (*(member.physics as *const CSChrPhysicsModule)).position;
    let live_pos = Vec3::new(p.0, p.1, p.2);
    let position = if live_pos.is_finite() {
        live_pos
    } else {
        member.position
    };
    let center = party
        .field
        .filter(|f| f.expires > now)
        .map(|f| (f.position, f.radius));
    let mut tank_mult = if slot == 0 {
        super::tank::incoming_damage_multiplier()
    } else {
        1.0
    };
    let mut tank_magic = 1.0;
    for (i, buff) in member.tank_defense.iter().enumerate() {
        if let Some(buff) = buff.filter(|buff| buff.until > now) {
            if i == TankDefense::DarkMind as usize {
                tank_mult *= 0.9;
                tank_magic *= buff.multiplier / 0.9;
            } else {
                tank_mult *= buff.multiplier;
            }
        }
    }
    Some(PartyHit {
        target: member.target,
        data,
        position,
        shield: member.shield.snapshot((*data).max_hp, now).total_shield,
        mitigation: incoming_multiplier(
            center,
            position,
            member.mitigation.is_some_and(|t| t > now),
        ) * tank_mult,
        magic_mitigation: member.healing_ward.filter(|ward| ward.expires > now)
            .map_or(1.0, |ward| ward.magic_damage_multiplier) * tank_magic,
    })
}

pub(crate) fn settle_hit<T>(
    slot: usize,
    target: PartyTarget,
    now: Instant,
    f: impl FnOnce(&mut ShieldPool) -> (i32, T),
) -> Option<T> {
    let mut party = PARTY.lock();
    let member = party.members[slot]
        .as_mut()
        .filter(|m| m.target == target)?;
    let (hp, result) = f(&mut member.shield);
    member.hp = hp;
    if hp > 0 && i64::from(hp) * 2 < i64::from(member.max_hp) && member.vigil_heal.is_some() {
        member.vigil_heal = Some(now);
    }
    if let Some((heal, expires)) = member.excogitation {
        if excog_due(hp, member.max_hp, expires, now) {
            // Latch the trigger even if subsequent healing lands before the safe barrier.
            member.excogitation = Some((heal, now));
        }
    }
    Some(result)
}

unsafe fn scan_member(raw: *mut ChrIns, player: bool) -> Option<Member> {
    let chr = raw.as_ref()?;
    let mods = safe_owned_ref(ptr::addr_of!(chr.modules))?;
    let data_addr = ptr::read_unaligned(ptr::addr_of!(mods.data).cast::<usize>());
    if !is_valid_user_ptr::<CSChrDataModule>(data_addr) {
        return None;
    }
    let data = &*(data_addr as *const CSChrDataModule);
    let physics = ptr::read_unaligned(ptr::addr_of!(mods.physics).cast::<usize>());
    if !is_valid_user_ptr::<CSChrPhysicsModule>(physics) {
        return None;
    }
    let ph = &*(physics as *const CSChrPhysicsModule);
    let anim_id = safe_owned_ref(ptr::addr_of!(mods.time_act))
        .and_then(|time| time.anim_queue.get(time.read_idx as usize))
        .map_or(-1, |anim| anim.anim_id);
    let p = ph.position;
    let position = Vec3::new(p.0, p.1, p.2);
    let handle = TargetHandleKey::from_handle(chr.field_ins_handle);
    if !position.is_finite() || data.max_hp <= 0 || (!player && !handle.is_valid()) {
        return None;
    }
    let hp = if chr.chr_flags1c5.death_flag() {
        0
    } else {
        data.hp
    };
    Some(Member {
        target: PartyTarget {
            handle,
            generation: 0,
        },
        chr: raw as usize,
        module: safe_read_damage_module_ptr(mods)? as usize,
        data: data_addr,
        physics,
        anim_id,
        hp,
        max_hp: data.max_hp,
        position,
        shield: ShieldPool::default(),
        fortify: None,
        native_max: None,
        excogitation: None,
        native_motion: None,
        mitigation: None,
        movement: None,
        healing_ward: None,
        tank_defense: [None; TANK_DEFENSE_COUNT],
        vigil_heal: None,
    })
}

unsafe fn update_fortify(member: &mut Member, now: Instant) {
    let data = &mut *(member.data as *mut CSChrDataModule);
    let active = member.hp > 0 && member.fortify.is_some_and(|t| t > now);
    if active {
        if member
            .native_max
            .is_none_or(|(_, boosted)| data.max_hp != boosted)
        {
            let native = data.max_hp;
            let boosted = native.saturating_add((f64::from(native) * 0.10).round() as i32);
            member.native_max = Some((native, boosted));
            data.max_hp = boosted;
        }
    } else if let Some((native, boosted)) = member.native_max.take() {
        if data.max_hp == boosted {
            data.max_hp = native;
            data.hp = data.hp.min(native);
        }
        member.fortify = None;
    }
    member.max_hp = data.max_hp;
    member.hp = member.hp.min(data.hp);
}

fn receives_movement_boost(anim_id: i32) -> bool {
    (20_000..=20_299).contains(&(anim_id % 100_000)) || (703_051..=703_057).contains(&anim_id)
}

unsafe fn update_movement(member: &mut Member, has_buff: bool) {
    let ph = &mut *(member.physics as *mut CSChrPhysicsModule);
    if has_buff && member.hp > 0 && receives_movement_boost(member.anim_id) {
        let native = ph.motion_multiplier;
        if native.is_finite()
            && native > 0.0
            && member
                .native_motion
                .is_none_or(|(_, previous)| previous != native)
        {
            let boosted = native * 1.20;
            ph.motion_multiplier = boosted;
            member.native_motion = Some((native, boosted));
        }
    } else if let Some((native, boosted)) = member.native_motion.take() {
        if ph.motion_multiplier == boosted {
            ph.motion_multiplier = native;
        }
    }
}

/// Rebuild membership and resolve current addresses at the existing simulation task barrier.
pub(crate) unsafe fn step_roster(world: Option<&mut WorldChrMan>, enabled: bool, now: Instant) {
    let active = enabled && ACTIVE.load(Ordering::Acquire);
    let _hits = lock_hit();
    let mut party = PARTY.lock();
    if !active {
        party.field = None;
    }
    if !active
        && party
            .members
            .iter()
            .flatten()
            .all(|m| m.native_max.is_none() && m.native_motion.is_none())
    {
        if crate::demo_mode::needs_vitals_step() {
            if let Some((data_addr, data)) = world
                .and_then(|w| safe_opt_owned_mut(ptr::addr_of_mut!(w.main_player)))
                .and_then(|p| safe_owned_ref(ptr::addr_of!(p.chr_ins.modules)))
                .and_then(|mods| {
                    let addr = ptr::read_unaligned(ptr::addr_of!(mods.data).cast::<usize>());
                    is_valid_user_ptr::<CSChrDataModule>(addr)
                        .then(|| (addr, &mut *(addr as *mut CSChrDataModule)))
                })
            {
                crate::demo_mode::step_player_vitals(data_addr, data, None);
            } else {
                crate::demo_mode::on_player_unloaded();
            }
        }
        party.members = [None; PARTY_SIZE];
        for module in &MODULES {
            module.store(0, Ordering::Release);
        }
        return;
    }
    let mut found = [None; PARTY_SIZE];
    if let Some(world) = world {
        found[0] = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player))
            .and_then(|p| scan_member(ptr::addr_of_mut!(p.chr_ins), true));
        if let Some(player) = found[0] {
            let mut count = 1;
            for slot in crate::desktop_data::party_ally_chr_slots(world) {
                let raw = slot.chr;
                if found.iter().flatten().any(|old| old.chr == raw as usize) {
                    continue;
                }
                if count == PARTY_SIZE
                    && !party.members.iter().flatten().any(|m| {
                        m.chr == raw as usize
                            && (m.native_max.is_some() || m.native_motion.is_some())
                    })
                {
                    continue;
                }
                let Some(mut member) = scan_member(raw, false) else {
                    continue;
                };
                if found
                    .iter()
                    .flatten()
                    .any(|old| old.target.handle == member.target.handle)
                {
                    continue;
                }
                if count == PARTY_SIZE || member.position.distance(player.position) > 140.0 {
                    if let Some(old) = party
                        .members
                        .iter()
                        .flatten()
                        .find(|old| same_member(old, &member))
                    {
                        member.native_max = old.native_max;
                        if old.physics == member.physics {
                            member.native_motion = old.native_motion;
                        }
                        update_fortify(&mut member, now);
                        update_movement(&mut member, false);
                    }
                    continue;
                }
                found[count] = Some(member);
                count += 1;
            }
        }
    }
    if found[0].is_none() {
        crate::demo_mode::on_player_unloaded();
    }
    for (i, member) in found.iter_mut().enumerate() {
        if let Some(member) = member.as_mut() {
            let previous = party
                .members
                .iter()
                .flatten()
                .find(|old| same_member(old, member))
                .copied();
            if let Some(old) = previous {
                member.target = old.target;
                member.native_max = old.native_max;
                if old.physics == member.physics {
                    member.native_motion = old.native_motion;
                }
                if active && member.hp > 0 && old.hp > 0 {
                    member.shield = old.shield;
                    member.fortify = old.fortify;
                    member.excogitation = old.excogitation;
                    member.mitigation = old.mitigation;
                    member.movement = old.movement;
                    member.healing_ward = old.healing_ward.filter(|ward| ward.expires > now);
                    member.tank_defense = old.tank_defense;
                    member.vigil_heal = old.vigil_heal;
                } else {
                    party.generation = party.generation.wrapping_add(1);
                    member.target.generation = party.generation;
                }
            } else {
                party.generation = party.generation.wrapping_add(1);
                member.target.generation = party.generation;
            }
            let demo_refilled = if i == 0 {
                let data = &mut *(member.data as *mut CSChrDataModule);
                crate::demo_mode::step_player_vitals(member.data, data, member.native_max)
            } else {
                false
            };
            update_fortify(member, now);
            if demo_refilled {
                let data = &mut *(member.data as *mut CSChrDataModule);
                if data.hp > 0 {
                    data.hp = data.max_hp;
                    member.hp = data.hp;
                    member.max_hp = data.max_hp;
                }
            }
            update_movement(member, member.movement.is_some_and(|t| t > now));
        }
        MODULES[i].store(
            member
                .filter(|m| active && m.hp > 0)
                .map_or(0, |m| m.module),
            Ordering::Release,
        );
    }
    party.members = if active { found } else { [None; PARTY_SIZE] };
}

fn same_member(a: &Member, b: &Member) -> bool {
    a.chr == b.chr && a.module == b.module && a.data == b.data && a.target.handle == b.target.handle
}

/// Called after the roster refresh, using only identity-checked simulation-thread pointers.
pub(crate) fn apply_party_request(req: PartyHealRequest, now: Instant) {
    let Some(slot) = PARTY
        .lock()
        .members
        .iter()
        .position(|m| m.is_some_and(|m| m.target == req.target))
    else {
        return;
    };
    let _hit = lock_hit();
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let mut party = PARTY.lock();
    let Some(member) = party.members[slot]
        .as_mut()
        .filter(|m| m.target == req.target)
    else {
        return;
    };
    let data = unsafe { &mut *(member.data as *mut CSChrDataModule) };
    if data.hp <= 0 || member.hp <= 0 || data.max_hp <= 0 {
        return;
    }
    if matches!(req.effect, PartyEffect::Cleanse) {
        let chr = member.chr as *mut ChrIns;
        drop(party);
        // Native status-clear leaf effects used by grace cleanup. No rest or refill is invoked.
        for id in [102, 103, 104, 105, 107, 108, 109] {
            unsafe { (*chr).apply_speffect(id, true) };
        }
        return;
    }
    match req.effect {
        PartyEffect::Heal {
            flat_hp,
            pct_of_max_hp,
        } => {
            heal_member(
                member,
                data,
                flat_hp,
                pct_of_max_hp,
                req.source_label,
                slot == 0,
                now,
            );
        }
        PartyEffect::Shield {
            base_hp,
            catalyze_hp,
            expires,
        } => {
            member
                .shield
                .grant_until(ShieldKind::Galvanize, base_hp, expires, now);
            member
                .shield
                .grant_until(ShieldKind::Catalyze, catalyze_hp, expires, now);
        }
        PartyEffect::ShieldedHeal {
            flat_hp,
            base_hp,
            catalyze_hp,
            expires,
        } => {
            heal_member(member, data, flat_hp, 0.0, req.source_label, slot == 0, now);
            member
                .shield
                .grant_until(ShieldKind::Galvanize, base_hp, expires, now);
            member
                .shield
                .grant_until(ShieldKind::Catalyze, catalyze_hp, expires, now);
        }
        PartyEffect::Protraction { expires } => {
            member.fortify = Some(expires);
            unsafe { update_fortify(member, now) };
        }
        PartyEffect::BarrierHeal { flat_hp, kind, expires } => {
            let shield = (f64::from(flat_hp) * received_heal_multiplier(member, now)).round() as i32;
            heal_member(member, data, flat_hp, 0.0, req.source_label, slot == 0, now);
            member.shield.grant_until(kind, shield, expires, now);
        }
        PartyEffect::HealingWard(ward) => {
            member.healing_ward = Some(ward);
        }
        PartyEffect::Excogitation { hp, expires } => {
            member.excogitation = Some((hp, expires));
        }
        PartyEffect::Cleanse => unreachable!(),
    }
}

fn heal_member(
    member: &mut Member,
    data: &mut CSChrDataModule,
    flat: i32,
    pct: f32,
    label: &'static str,
    is_player: bool,
    now: Instant,
) {
    let mult = received_heal_multiplier(member, now);
    let hp = healed_hp(data.hp, data.max_hp, flat, pct, mult);
    let actual = (hp - data.hp).max(0);
    data.hp = hp;
    member.hp = hp;
    if actual > 0 {
        push_bridge_heal(PendingBridgeHeal {
            world_pos: member.position + Vec3::Y * 1.55,
            source_name: label.to_string(),
            amount: actual,
            party_ally: (!is_player).then_some(member.target.handle),
        });
    }
}

fn received_heal_multiplier(member: &Member, now: Instant) -> f64 {
    if member.fortify.is_some_and(|t| t > now) { 1.10 } else { 1.0 }
}

fn healed_hp(hp: i32, max: i32, flat: i32, pct: f32, mult: f64) -> i32 {
    if hp <= 0 || max <= 0 {
        return hp;
    }
    let raw = (f64::from(flat) + f64::from(max) * f64::from(pct)) * mult;
    hp.saturating_add(raw.round().max(0.0) as i32).min(max)
}

fn excog_due(hp: i32, max: i32, expires: Instant, now: Instant) -> bool {
    hp > 0 && max > 0 && (now >= expires || i64::from(hp) * 2 <= i64::from(max))
}

impl Field {
    fn take_ticks(&mut self, now: Instant) -> i32 {
        let mut count = 0;
        while self.next_tick <= now && self.next_tick <= self.expires {
            self.next_tick += HOT_INTERVAL;
            count += 1;
        }
        count
    }
}

pub(crate) fn step_periodic_effects(now: Instant) {
    let _guard = lock_hit();
    let mut party = PARTY.lock();
    if party.members[0].is_some_and(|player| crate::game_state::is_grace_animation(player.anim_id)) {
        super::tank::clear();
    }
    let pulse = party.field.as_mut().and_then(|field| {
        let ticks = field.take_ticks(now);
        (ticks > 0).then_some((*field, ticks))
    });
    for (i, member) in party.members.iter_mut().enumerate() {
        let Some(member) = member.as_mut().filter(|m| m.hp > 0) else {
            continue;
        };
        let data = unsafe { &mut *(member.data as *mut CSChrDataModule) };
        if i == 0
            && super::tank::take_death_at_safe_tick(member.target, now)
            && !crate::demo_mode::immortal_1hp_enabled()
        {
            data.hp = 0;
            member.hp = 0;
            continue;
        }
        if member.vigil_heal.is_some_and(|until| {
            now >= until || i64::from(data.hp) * 2 < i64::from(data.max_hp)
        }) {
            member.vigil_heal = None;
            heal_member(member, data, 0, 0.20, "影卫", i == 0, now);
        }
        if let Some((heal, expires)) = member.excogitation {
            if excog_due(data.hp, data.max_hp, expires, now) {
                member.excogitation = None;
                heal_member(member, data, heal, 0.0, "深谋远虑之策", i == 0, now);
            }
        }
        if let Some((field, ticks)) = pulse {
            if in_field(member.position, field.position, field.radius) {
                let heal = field.hot_hp[usize::from(i != 0)];
                for _ in 0..ticks {
                    heal_member(member, data, heal, 0.0, "野战治疗阵", i == 0, now);
                }
            }
        }
    }
}

pub(crate) fn on_confirmed_tank_hit(cast_id: u64, action: u32, target: TargetHandleKey, now: Instant) {
    if !super::tank::is_active() { return; }
    let _guard = lock_hit();
    let mut party = PARTY.lock();
    let Some(player) = party.members[0].as_mut().filter(|m| m.hp > 0) else { return };
    let data = unsafe { &mut *(player.data as *mut CSChrDataModule) };
    if data.hp > 0 {
        let amount = super::tank::heal_on_confirmed_hit(action, player.target, data.max_hp, now);
        if amount > 0 {
            heal_member(player, data, amount, 0.0, "死而不僵", true, now);
        }
        if let Some(reward) = super::tank::take_hit_reward(cast_id, now) {
            if reward.enmity_multiplier > 0.0 {
                super::tank::provoke(target, reward.enmity_multiplier, now);
            }
            if reward.heal_fraction > 0.0 {
                heal_member(player, data, 0, reward.heal_fraction, "暗黑骑士", true, now);
            }
            super::tank::confirm_hit_reward(reward);
        }
    }
}

pub fn galvanize_for(target: PartyTarget) -> Option<(i32, Instant)> {
    PARTY
        .lock()
        .members
        .iter()
        .flatten()
        .find(|m| m.target == target && m.hp > 0)
        .and_then(|m| m.shield.galvanize(Instant::now()))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) fn test_member(slot: u32, hp: i32, max_hp: i32) -> PartyMemberSnapshot {
    PartyMemberSnapshot {
        target: PartyTarget {
            handle: TargetHandleKey {
                selector_raw: 0x1010_0000 + slot,
                block_id_raw: 100,
            },
            generation: u64::from(slot),
        },
        is_player: slot == 0,
        hp,
        max_hp,
        position: Vec3::ZERO,
        shield: ShieldSnapshot::default(),
        galvanize_remaining_secs: 0.0,
        catalyze_remaining_secs: 0.0,
        healing_received_remaining_secs: 0.0,
        excogitation_remaining_secs: 0.0,
        mitigation_remaining_secs: 0.0,
        movement_remaining_secs: 0.0,
        seraphic_remaining_secs: 0.0,
        blackest_night_remaining_secs: 0.0,
        oblation_remaining_secs: 0.0,
        dark_missionary_remaining_secs: 0.0,
        healing_ward: None,
    }
}
