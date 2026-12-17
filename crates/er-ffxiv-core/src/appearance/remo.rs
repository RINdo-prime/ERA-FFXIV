//! Cutscene (`CSRemo`) local-player protagonist projection on `CSTaskGroupIndex::REMOTEMAN`.
//!
//! `CSRemo` constructs its own transient `ChrAsmModelRes` at `CSRemoRes+0x1a8[0]` (slot 0)
//! independent of `WorldChrMan.main_player`. When the cutscene finishes or is skipped (`Esc`),
//! `CSRemoRes` destroys `ChrAsmModelRes` (`~ChrAsmModelRes` at `0x9e8190`), which calls
//! `ReleaseAttached (0xe7a6c0)` on every non-null slot `FileCap`.
//!
//! Ownership contract:
//! - Pending (not yet installed) aliases are owned by `RemoProjection` and released via
//!   `ReleaseCap::Unattached` if cancelled or if the cutscene disappears before installation.
//! - Once installed into `CSRemoRes+0x1a8[0]`, the alias `FileCap` transfers ownership to
//!   `CSRemoRes` (released automatically by `~ChrAsmModelRes`), while the evicted vanilla
//!   `FileCap` is released by `RemoProjection` via `ReleaseCap::Attached`.
//! - When `CSRemoRes+0x1a8[0]` disappears or changes address (cutscene end / Esc skip / next
//!   cutscene), `applied` is dropped with zero memory writes and zero double-releases.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::logging;
use crate::plugin::JobId;
use crate::weapon_detect::RawWeaponSample;

use super::native::{LiveRemoAppearance, Native};
use super::outfit::{asset_path, projected_mask, HideMask, Part, ProjectionScope, PART_COUNT};
use super::{chaos, matches_job, seraphism, ReleaseCap, RenderSlot, SlotUpdates, LOAD_TIMEOUT};

static REMO_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(super) fn is_active() -> bool {
    REMO_ACTIVE.load(Ordering::Acquire)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RemoPartSpec {
    pub path: String,
    pub masks: Option<HideMask>,
}

pub(super) type RemoPlan = [Option<RemoPartSpec>; PART_COUNT];

pub(super) fn build_remo_plan(
    desired: JobId,
    weapon: RawWeaponSample,
    male: bool,
    weapon_ready: bool,
    seraphism_intent: u64,
    chaos_intent: u64,
) -> Option<RemoPlan> {
    if !desired.is_active_job() || !matches_job(desired, weapon) {
        return None;
    }
    let mut plan: RemoPlan = std::array::from_fn(|_| None);
    if weapon_ready {
        plan[Part::Weapon as usize] = Some(RemoPartSpec {
            path: asset_path(desired, Part::Weapon).to_owned(),
            masks: None,
        });
    }
    match desired {
        JobId::Samurai | JobId::RedMage => {
            if ProjectionScope::for_body_type(u8::from(male)) == ProjectionScope::Outfit {
                for &part in ProjectionScope::Armor.parts() {
                    plan[part as usize] = Some(RemoPartSpec {
                        path: asset_path(desired, part).to_owned(),
                        masks: Some(projected_mask(part, [0; 4])),
                    });
                }
            }
        }
        JobId::Scholar => {
            for &part in ProjectionScope::Armor.parts() {
                if let Some((path, masks)) = seraphism::wanted_part_spec(seraphism_intent, male, part) {
                    plan[part as usize] = Some(RemoPartSpec {
                        path,
                        masks: Some(masks),
                    });
                }
            }
        }
        JobId::DarkKnight => {
            for &part in ProjectionScope::Armor.parts() {
                if let Some((path, masks)) = chaos::wanted_part_spec(chaos_intent, male, part) {
                    plan[part as usize] = Some(RemoPartSpec {
                        path,
                        masks: Some(masks),
                    });
                }
            }
        }
        JobId::VanillaFallback => return None,
    }
    plan.iter().any(Option::is_some).then_some(plan)
}

pub(super) trait RemoNative {
    fn live_remo(&self, weapon: RawWeaponSample) -> (bool, Option<LiveRemoAppearance>);
    fn request(&self, path: &str) -> Option<usize>;
    fn ready(&self, job: JobId, part: Part, cap: usize) -> bool;
    fn write_slots(&self, resources: usize, updates: &SlotUpdates);
    fn model_has_caps(&self, model: usize, job: JobId, caps: &[usize; PART_COUNT]) -> bool;
    fn refresh_model(
        &self,
        actor: usize,
        model: usize,
        chr_asm: usize,
        resources: usize,
        updates: &SlotUpdates,
    );
    fn release_cap(&self, cap: ReleaseCap) -> bool;
}

impl RemoNative for Native {
    fn live_remo(&self, weapon: RawWeaponSample) -> (bool, Option<LiveRemoAppearance>) {
        self.live_remo_appearance(weapon)
    }

    fn request(&self, path: &str) -> Option<usize> {
        let utf16: Vec<u16> = path.encode_utf16().chain([0]).collect();
        self.request(&utf16)
    }

    fn ready(&self, job: JobId, part: Part, cap: usize) -> bool {
        self.ready(job, part, cap)
    }

    fn write_slots(&self, resources: usize, updates: &SlotUpdates) {
        self.write_remo_slots(resources, updates);
    }

    fn model_has_caps(&self, model: usize, job: JobId, caps: &[usize; PART_COUNT]) -> bool {
        self.remo_model_has_caps(model, job, caps)
    }

    fn refresh_model(
        &self,
        actor: usize,
        model: usize,
        chr_asm: usize,
        resources: usize,
        updates: &SlotUpdates,
    ) {
        self.refresh_remo_model(actor, model, chr_asm, resources, updates);
    }

    fn release_cap(&self, cap: ReleaseCap) -> bool {
        cap.release(self)
    }
}

struct RemoPending {
    resources: usize,
    job: JobId,
    plan: RemoPlan,
    aliases: [usize; PART_COUNT],
    requested: Instant,
}

struct RemoApplied {
    resources: usize,
    job: JobId,
    updates: SlotUpdates,
    installed_caps: [usize; PART_COUNT],
    refreshed_models: Vec<usize>,
}

#[derive(Default)]
pub(super) struct RemoProjection {
    pending: Option<RemoPending>,
    applied: Option<RemoApplied>,
    failed: Option<(usize, JobId)>,
    deferred_release: Vec<ReleaseCap>,
}

impl RemoProjection {
    pub(super) fn step(
        &mut self,
        api: &impl RemoNative,
        desired: JobId,
        weapon: RawWeaponSample,
        seraphism_intent: u64,
        chaos_intent: u64,
    ) {
        self.deferred_release.retain(|&cap| !api.release_cap(cap));
        let (remo_active, live) = api.live_remo(weapon);
        REMO_ACTIVE.store(remo_active, Ordering::Release);

        let Some(frame) = live else {
            self.cancel_pending(api);
            // CSRemoRes owns its installed aliases and frees them in ~ChrAsmModelRes.
            self.applied = None;
            self.failed = None;
            return;
        };

        if self
            .applied
            .as_ref()
            .is_some_and(|applied| applied.resources != frame.resources)
        {
            self.applied = None;
        }

        if let Some(applied) = self.applied.as_mut() {
            for model_ref in frame.models[..frame.model_count].iter().flatten() {
                if applied.refreshed_models.contains(&model_ref.model) {
                    continue;
                }
                if !api.model_has_caps(model_ref.model, applied.job, &applied.installed_caps) {
                    api.refresh_model(
                        model_ref.actor,
                        model_ref.model,
                        frame.chr_asm,
                        frame.resources,
                        &applied.updates,
                    );
                }
                applied.refreshed_models.push(model_ref.model);
            }
            return;
        }

        let Some(plan) = build_remo_plan(
            desired,
            weapon,
            frame.male,
            frame.weapon_ready,
            seraphism_intent,
            chaos_intent,
        ) else {
            self.cancel_pending(api);
            return;
        };

        let target_slots_ready = Part::ALL
            .iter()
            .all(|&part| plan[part as usize].is_none() || frame.ready[part as usize]);
        if !target_slots_ready {
            if self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.resources != frame.resources)
            {
                self.cancel_pending(api);
            }
            return;
        }

        if self.failed == Some((frame.resources, desired)) {
            return;
        }

        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.resources != frame.resources || p.job != desired || p.plan != plan)
        {
            self.cancel_pending(api);
        }

        if self.pending.is_none() {
            let mut aliases = [0usize; PART_COUNT];
            for part in Part::ALL {
                let i = part as usize;
                let Some(spec) = plan[i].as_ref() else {
                    continue;
                };
                let Some(alias) = api.request(&spec.path) else {
                    for cap in aliases {
                        self.release(api, ReleaseCap::Unattached(cap));
                    }
                    self.failed = Some((frame.resources, desired));
                    return;
                };
                aliases[i] = alias;
            }
            self.pending = Some(RemoPending {
                resources: frame.resources,
                job: desired,
                plan,
                aliases,
                requested: Instant::now(),
            });
        }

        let ready = self.pending.as_ref().is_some_and(|pending| {
            Part::ALL.iter().all(|&part| {
                let i = part as usize;
                pending.plan[i].is_none() || api.ready(pending.job, part, pending.aliases[i])
            })
        });
        if ready {
            let pending = self.pending.take().expect("pending remo checked");
            self.install(api, frame, pending);
        } else if self
            .pending
            .as_ref()
            .is_some_and(|p| p.requested.elapsed() >= LOAD_TIMEOUT)
        {
            self.cancel_pending(api);
            self.failed = Some((frame.resources, desired));
        }
    }

    fn install(&mut self, api: &impl RemoNative, frame: LiveRemoAppearance, pending: RemoPending) {
        let mut updates: SlotUpdates = [None; PART_COUNT];
        let mut installed_caps = [0usize; PART_COUNT];
        let mut evicted_caps = [0usize; PART_COUNT];
        for part in Part::ALL {
            let i = part as usize;
            let Some(spec) = pending.plan[i].as_ref() else {
                continue;
            };
            let old = frame.slots[i];
            let alias = pending.aliases[i];
            updates[i] = Some(RenderSlot {
                native_source: old.native_source,
                filecap: alias,
                masks: spec.masks.unwrap_or(old.masks),
            });
            installed_caps[i] = alias;
            if old.filecap != 0 && old.filecap != alias {
                evicted_caps[i] = old.filecap;
            }
        }

        api.write_slots(frame.resources, &updates);
        let mut refreshed_models = Vec::new();
        for model_ref in frame.models[..frame.model_count].iter().flatten() {
            api.refresh_model(
                model_ref.actor,
                model_ref.model,
                frame.chr_asm,
                frame.resources,
                &updates,
            );
            refreshed_models.push(model_ref.model);
        }
        for evicted in evicted_caps {
            if evicted != 0 {
                self.release(api, ReleaseCap::Attached(evicted));
            }
        }
        let part_count = updates.iter().flatten().count();
        self.applied = Some(RemoApplied {
            resources: frame.resources,
            job: pending.job,
            updates,
            installed_caps,
            refreshed_models,
        });
        logging::log_info(&format!(
            "CSRemo appearance applied job={:?} parts={} res=0x{:x}",
            pending.job, part_count, frame.resources
        ));
    }

    fn cancel_pending(&mut self, api: &impl RemoNative) {
        if let Some(pending) = self.pending.take() {
            for alias in pending.aliases {
                self.release(api, ReleaseCap::Unattached(alias));
            }
        }
    }

    fn release(&mut self, api: &impl RemoNative, cap: ReleaseCap) {
        if !api.release_cap(cap) {
            self.deferred_release.push(cap);
        }
    }
}

#[cfg(test)]
mod tests;
