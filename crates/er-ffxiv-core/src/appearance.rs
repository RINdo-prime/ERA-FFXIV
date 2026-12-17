//! Player-only profession appearance projection on the native attachment update group.

use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use eldenring::cs::{CSTaskGroupIndex, CSTaskImp};
use eldenring::fd4::FD4TaskData;
use fromsoftware_shared::SharedTaskImpExt;

use crate::logging;
use crate::overlay;
use crate::plugin::JobId;
use crate::weapon_detect::{self, PredictedJob, RawWeaponSample};

mod chaos;
mod greatsword;
mod native;
mod outfit;
mod remo;
mod seraphism;
pub(crate) use chaos::set_darkknight_attire;
pub(crate) use seraphism::set_seraphism_attire;
use native::{LiveAppearance, Native};
use outfit::{
    all_parts_ready, asset_path, projected_mask, HideMask, Part, ProjectionScope, PART_COUNT,
};

static DESIRED: AtomicU64 = AtomicU64::new(JobId::VanillaFallback as u64);
static STATUS: AtomicU8 = AtomicU8::new(0);
const LOAD_TIMEOUT: Duration = Duration::from_secs(5);

fn next_desired(current: u64, job: JobId) -> Option<u64> {
    (current as u8 != job as u8).then_some((current & !0xff).wrapping_add(0x100) | job as u64)
}

pub(crate) fn set_job(job: JobId) {
    let _ = DESIRED.try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
        next_desired(current, job)
    });
}

pub(crate) fn status_label() -> &'static str {
    match STATUS.load(Ordering::Acquire) {
        1 => "正在加载职业外观",
        2 => "明珍套装与菊一文字已投影",
        3 => "斗剑套装与死印剑已投影",
        4 => "职业外观加载失败，当前使用实际装备外观",
        5 => "职业外观入口校验失败",
        6 => "等待原生装备模型",
        7 => "菊一文字已投影，当前体型使用实际防具",
        8 => "死印剑已投影，当前体型使用实际防具",
        9 => "折中主义魔导书已投影",
        10 => "教育套装与折中主义已投影",
        11 => "炽天长袍与折中主义已投影",
        12 => "死亡使者已投影",
        13 => "混沌套装与死亡使者已投影",
        14 => "混沌套装(隐藏头盔)与死亡使者已投影",
        _ => "使用实际装备外观",
    }
}

pub(crate) fn refresh_weapon_attach() -> bool {
    panic::catch_unwind(AssertUnwindSafe(native::refresh_weapon_attach_cached)).unwrap_or(false)
}

/// Restore the temporary stance parameter during an explicit runtime unload.
pub fn restore_greatsword_on_detach() {
    let _ = panic::catch_unwind(AssertUnwindSafe(greatsword::restore));
}

pub(crate) fn is_remo_active() -> bool {
    remo::is_active()
}

pub(crate) fn register(tasks: &CSTaskImp) {
    let Some(native) = Native::resolve() else {
        STATUS.store(5, Ordering::Release);
        logging::log_warn(
            "Appearance projection unavailable: native parts entry signature changed",
        );
        return;
    };
    let mut projection = Projection::default();
    let handle = tasks.run_recurring(
        move |_task_data: &FD4TaskData| {
            let result = panic::catch_unwind(AssertUnwindSafe(|| projection.step(&native)));
            if let Err(payload) = result {
                let _ = panic::catch_unwind(AssertUnwindSafe(greatsword::restore));
                set_job(JobId::VanillaFallback);
                overlay::trip_fault("appearance::PrePhysicsSafe", payload);
            }
        },
        CSTaskGroupIndex::ChrIns_PrePhysicsSafe,
    );
    mem::forget(handle);

    let mut remo_projection = remo::RemoProjection::default();
    let remo_handle = tasks.run_recurring(
        move |_task_data: &FD4TaskData| {
            let result = panic::catch_unwind(AssertUnwindSafe(|| {
                let faulted = overlay::is_faulted();
                let desired = if faulted {
                    JobId::VanillaFallback
                } else {
                    JobId::from_u8(DESIRED.load(Ordering::Acquire) as u8)
                };
                let attire = if faulted { 0 } else { seraphism::intent() };
                let drk_attire = if faulted { 0 } else { chaos::intent() };
                let weapon = weapon_detect::read_live_main_hand_weapon();
                remo_projection.step(&native, desired, weapon, attire, drk_attire);
            }));
            if let Err(payload) = result {
                overlay::trip_fault("appearance::REMOTEMAN", payload);
            }
        },
        CSTaskGroupIndex::REMOTEMAN,
    );
    mem::forget(remo_handle);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Owner {
    player: usize,
    game_data: usize,
    character_id: u32,
    resources: usize,
    model: usize,
    chr_asm: usize,
}

impl Owner {
    fn owns_same_resource_slots(self, live: Self) -> bool {
        // The visual instances can be recreated on the same resource slots.
        self.player == live.player
            && self.game_data == live.game_data
            && self.character_id == live.character_id
            && self.resources == live.resources
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RenderSlot {
    native_source: i32,
    filecap: usize,
    masks: HideMask,
}

type SlotUpdates = [Option<RenderSlot>; PART_COUNT];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    stamp: u64,
    job: JobId,
    scope: ProjectionScope,
    owner: Owner,
    actual_ids: [i32; PART_COUNT],
    baseline: [RenderSlot; PART_COUNT],
}

impl Target {
    fn current(stamp: u64, job: JobId, live: LiveAppearance) -> Self {
        let mut actual_ids = [0; PART_COUNT];
        let mut baseline = [RenderSlot::default(); PART_COUNT];
        for &part in live.scope.parts() {
            let index = part as usize;
            actual_ids[index] = live.actual_ids[index];
            baseline[index] = live.slots[index];
        }
        Self {
            stamp,
            job,
            scope: live.scope,
            owner: live.owner,
            actual_ids,
            baseline,
        }
    }

    fn applied_status(self) -> u8 {
        match (self.job, self.scope) {
            (JobId::Samurai, ProjectionScope::Outfit | ProjectionScope::Armor) => 2,
            (JobId::RedMage, ProjectionScope::Outfit | ProjectionScope::Armor) => 3,
            (JobId::Samurai, ProjectionScope::Weapon) => 7,
            (JobId::RedMage, ProjectionScope::Weapon) => 8,
            (JobId::Scholar, _) => 9,
            (JobId::DarkKnight, _) => 12,
            (JobId::VanillaFallback, _) => 0,
        }
    }
}

struct Pending {
    target: Target,
    aliases: [usize; PART_COUNT],
    requested: Instant,
}

impl Pending {
    fn payloads(&self) -> SlotUpdates {
        let mut projected = [None; PART_COUNT];
        for &part in self.target.scope.parts() {
            let index = part as usize;
            let old = self.target.baseline[index];
            projected[index] = Some(RenderSlot {
                filecap: self.aliases[index],
                masks: projected_mask(part, old.masks),
                ..old
            });
        }
        projected
    }
}

struct Installed {
    target: Target,
    projected: SlotUpdates,
}

impl Installed {
    fn still_wanted(&self, stamp: u64, live: LiveAppearance, matching_job: bool) -> bool {
        self.target.stamp == stamp
            && matching_job
            && self.target.owner == live.owner
            && self.target.scope == live.scope
            && self.target.scope.parts().iter().all(|&part| {
                let index = part as usize;
                self.target.actual_ids[index] == live.actual_ids[index]
                    && self.projected[index] == Some(live.slots[index])
            })
    }

    fn restoration(&self, live: LiveAppearance) -> SlotUpdates {
        let mut updates = [None; PART_COUNT];
        if !self.target.owner.owns_same_resource_slots(live.owner) {
            return updates;
        }
        for &part in self.target.scope.parts() {
            let index = part as usize;
            let Some(installed) = self.projected[index] else {
                continue;
            };
            let current = live.slots[index];
            if current.filecap == installed.filecap
                && current.native_source == installed.native_source
            {
                let baseline = self.target.baseline[index];
                // Preserve an intervening owner-side visibility update on an otherwise owned slot.
                let masks = if current.masks == installed.masks {
                    baseline.masks
                } else {
                    current.masks
                };
                updates[index] = Some(RenderSlot { masks, ..baseline });
            }
        }
        updates
    }
}

#[derive(Clone, Copy)]
enum ReleaseCap {
    Unattached(usize),
    Attached(usize),
}

impl ReleaseCap {
    fn release(self, api: &Native) -> bool {
        match self {
            Self::Unattached(0) | Self::Attached(0) => true,
            Self::Unattached(cap) => api.release_unattached(cap),
            Self::Attached(cap) => api.release_attached(cap),
        }
    }
}

#[derive(Default)]
struct Projection {
    pending: Option<Pending>,
    installed: Option<Installed>,
    failed: Option<Target>,
    deferred_release: Vec<ReleaseCap>,
    seraphism: seraphism::Layer,
    chaos: chaos::Layer,
}

impl Projection {
    fn step(&mut self, api: &Native) {
        self.deferred_release.retain(|&cap| !cap.release(api));
        let stamp = DESIRED.load(Ordering::Acquire);
        let faulted = overlay::is_faulted();
        let desired = if faulted {
            JobId::VanillaFallback
        } else {
            JobId::from_u8(stamp as u8)
        };
        let attire = if faulted { 0 } else { seraphism::intent() };
        let drk_attire = if faulted { 0 } else { chaos::intent() };
        if !desired.is_active_job()
            && self.installed.is_none()
            && self.pending.is_none()
            && !self.seraphism.needs_update(attire)
            && !self.chaos.needs_update(drk_attire)
        {
            self.failed = None;
            show(0);
            return;
        }

        let weapon = weapon_detect::read_live_main_hand_weapon();
        let mut live = api.live_appearance(desired, weapon);
        // Keep glamour intact across player death until reload rebuilds PlayerIns.
        let matching_job = matches_job(desired, weapon);
        let outgoing_armor = self.installed.as_ref().is_some_and(|installed| {
            installed.target.scope == ProjectionScope::Outfit && installed.target.job != desired
        });
        if outgoing_armor {
            self.keep_or_restore(api, stamp, live, matching_job);
            live = api.live_appearance(desired, weapon);
        }
        let scholar = desired == JobId::Scholar && matching_job;
        let darkknight = desired == JobId::DarkKnight && matching_job;
        // Always restore any outgoing resident armor layer before an incoming job captures native slots.
        if !scholar && self.seraphism.step(api, live, attire, false, &mut self.deferred_release) {
            live = api.live_appearance(desired, weapon);
        }
        if !darkknight && self.chaos.step(api, live, drk_attire, false, &mut self.deferred_release) {
            live = api.live_appearance(desired, weapon);
        }
        if scholar && self.seraphism.step(api, live, attire, true, &mut self.deferred_release) {
            live = api.live_appearance(desired, weapon);
        }
        if darkknight && self.chaos.step(api, live, drk_attire, true, &mut self.deferred_release) {
            live = api.live_appearance(desired, weapon);
        }
        if !self.keep_or_restore(api, stamp, live, matching_job) {
            let target = live
                .filter(|frame| matching_job && all_parts_ready(frame.scope, frame.ready))
                .map(|frame| Target::current(stamp, desired, frame));
            self.step_loading(api, desired, target);
        }
        if scholar && self.installed.as_ref().is_some_and(|part| part.target.job == JobId::Scholar) {
            if let Some(status) = self.seraphism.status() {
                show(status);
            }
        }
        if darkknight
            && self
                .installed
                .as_ref()
                .is_some_and(|part| part.target.job == JobId::DarkKnight)
        {
            if let Some(status) = self.chaos.status() {
                show(status);
            }
        }
    }

    fn keep_or_restore(
        &mut self,
        api: &Native,
        stamp: u64,
        live: Option<LiveAppearance>,
        matching_job: bool,
    ) -> bool {
        let Some(installed) = self.installed.as_ref() else {
            return false;
        };
        let Some(live) = live else {
            // During unload the native resource owner may be temporarily inaccessible.
            // The next live frame identifies whether the slots survived the transition.
            if installed.target.job == JobId::DarkKnight && !matching_job {
                greatsword::restore();
            }
            show(6);
            return true;
        };
        if installed.still_wanted(stamp, live, matching_job) {
            let anchor = if installed.target.job == JobId::DarkKnight {
                greatsword::install()
            } else {
                Some(false)
            };
            if anchor == Some(true) {
                api.refresh_live_weapon_attach();
            }
            if anchor.is_some() {
                show(installed.target.applied_status());
                return true;
            }
        }

        let installed = self.installed.take().expect("projected slots just checked");
        let updates = installed.restoration(live);
        let stance_restored = installed.target.job == JobId::DarkKnight && greatsword::restore();
        api.replace(live.owner, &updates);
        if stance_restored && updates[Part::Weapon as usize].is_none() {
            api.refresh_live_weapon_attach();
        }
        for &part in installed.target.scope.parts() {
            let index = part as usize;
            let release = if updates[index].is_some() {
                installed.projected[index].expect("installed part").filecap
            } else {
                // The game owns and dismantles the alias when it replaces a slot or owner.
                installed.target.baseline[index].filecap
            };
            self.release(api, ReleaseCap::Attached(release));
        }
        show(0);
        logging::log_info(&format!(
            "Appearance restored job={:?} local_parts={}",
            installed.target.job,
            updates.iter().flatten().count()
        ));
        true
    }

    fn step_loading(&mut self, api: &Native, desired: JobId, target: Option<Target>) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| Some(pending.target) != target)
        {
            self.cancel_pending(api);
        }
        let Some(target) = target else {
            self.failed = None;
            show(if desired.is_active_job() { 6 } else { 0 });
            return;
        };
        if self.failed == Some(target) {
            return;
        }
        self.failed = None;
        if let Some(pending) = self.pending.as_ref() {
            let mut ready = [false; PART_COUNT];
            for &part in target.scope.parts() {
                let index = part as usize;
                ready[index] = api.ready(pending.target.job, part, pending.aliases[index]);
            }
            if all_parts_ready(target.scope, ready)
                && DESIRED.load(Ordering::Acquire) == target.stamp
            {
                let pending = self.pending.take().expect("pending parts just checked");
                self.install(api, pending);
            } else if pending.requested.elapsed() >= LOAD_TIMEOUT {
                self.cancel_pending(api);
                self.fail(target);
            }
            return;
        }

        let mut pending = Pending {
            target,
            aliases: [0; PART_COUNT],
            requested: Instant::now(),
        };
        for &part in target.scope.parts() {
            let path = asset_path(target.job, part);
            let utf16: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let Some(alias) = api.request(&utf16) else {
                self.release_pending(api, pending);
                self.fail(target);
                return;
            };
            pending.aliases[part as usize] = alias;
        }
        self.pending = Some(pending);
        show(1);
        logging::log_info(&format!(
            "Appearance requested job={:?} scope={:?} actual_item={}",
            target.job,
            target.scope,
            target.actual_ids[Part::Weapon as usize]
        ));
    }

    fn install(&mut self, api: &Native, pending: Pending) {
        let target = pending.target;
        if target.job == JobId::DarkKnight && greatsword::install().is_none() {
            self.release_pending(api, pending);
            self.fail(target);
            return;
        }
        let projected = pending.payloads();
        api.replace(target.owner, &projected);
        let verified = target.scope.parts().iter().all(|&part| {
            api.attached_models(
                target.owner,
                target.job,
                part,
                pending.aliases[part as usize],
            )
        });
        if !verified {
            if target.job == JobId::DarkKnight {
                greatsword::restore();
            }
            let mut rollback = [None; PART_COUNT];
            for &part in target.scope.parts() {
                let index = part as usize;
                rollback[index] = Some(target.baseline[index]);
            }
            api.replace(target.owner, &rollback);
            for alias in pending.aliases {
                self.release(api, ReleaseCap::Attached(alias));
            }
            self.fail(target);
            return;
        }
        self.installed = Some(Installed { target, projected });
        show(target.applied_status());
        logging::log_info(&format!(
            "Appearance applied job={:?} scope={:?} actual_item={} parts={}",
            target.job,
            target.scope,
            target.actual_ids[Part::Weapon as usize],
            target.scope.parts().len()
        ));
    }

    fn cancel_pending(&mut self, api: &Native) {
        if let Some(pending) = self.pending.take() {
            self.release_pending(api, pending);
        }
    }

    fn release_pending(&mut self, api: &Native, pending: Pending) {
        for alias in pending.aliases {
            self.release(api, ReleaseCap::Unattached(alias));
        }
    }

    fn fail(&mut self, target: Target) {
        self.failed = Some(target);
        show(4);
        logging::log_warn(&format!(
            "Appearance unavailable job={:?} scope={:?}",
            target.job, target.scope
        ));
    }

    fn release(&mut self, api: &Native, cap: ReleaseCap) {
        if !cap.release(api) {
            self.deferred_release.push(cap);
        }
    }
}

fn show(status: u8) {
    STATUS.store(status, Ordering::Release);
}

fn matches_job(job: JobId, weapon: RawWeaponSample) -> bool {
    weapon.valid
        && !weapon.is_unarmed
        && !weapon.is_mounted
        && matches!(weapon.arm_style_raw, 1 | 3)
        && matches!(
            (job, weapon.raw_job),
            (JobId::Samurai, PredictedJob::Samurai)
                | (JobId::RedMage, PredictedJob::RedMage)
                | (JobId::Scholar, PredictedJob::Scholar)
                | (JobId::DarkKnight, PredictedJob::DarkKnight)
        )
}

#[cfg(test)]
mod tests;
