//! Resident Dark Knight Chaos AF2 (`*_9370`) armor projection with independent `[F10]` helmet toggle.

use super::outfit::{chaos_asset_path, chaos_mask, chaos_parts};
use super::seraphism::ArmorNative;
use super::*;

const ACTIVE: u64 = 1;
const OUTFIT: u64 = 2;
const HELMET: u64 = 4;
const FLAGS: u64 = ACTIVE | OUTFIT | HELMET;
const ARMOR: ProjectionScope = ProjectionScope::Armor;
static INTENT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn set_darkknight_attire(active: bool, outfit: bool, show_helmet: bool) {
    let flags = if active {
        ACTIVE
            | (u64::from(outfit) * OUTFIT)
            | (u64::from(outfit && show_helmet) * HELMET)
    } else {
        0
    };
    let _ = INTENT.try_update(Ordering::AcqRel, Ordering::Acquire, |old| {
        let generation = (old & !FLAGS).wrapping_add(if (old ^ flags) & ACTIVE != 0 {
            FLAGS + 1
        } else {
            0
        });
        let new = generation | flags;
        (old != new).then_some(new)
    });
}

pub(super) fn intent() -> u64 {
    INTENT.load(Ordering::Acquire)
}

pub(super) fn wanted_part_spec(intent: u64, male: bool, part: Part) -> Option<(String, HideMask)> {
    if intent & ACTIVE == 0 || intent & OUTFIT == 0 {
        return None;
    }
    let want_helmet = intent & HELMET != 0;
    if !chaos_parts(want_helmet).contains(&part) {
        return None;
    }
    Some((chaos_asset_path(male, part), chaos_mask(part)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    generation: u64,
    male: bool,
}

#[derive(Clone, Copy)]
struct Cap {
    ptr: usize,
    attached: bool,
}

impl Cap {
    fn retire(self, release: &mut Vec<ReleaseCap>) {
        release.push(if self.attached {
            ReleaseCap::Attached(self.ptr)
        } else {
            ReleaseCap::Unattached(self.ptr)
        });
    }
}

#[derive(Default)]
struct Resident {
    caps: [Option<Cap>; PART_COUNT],
    started: Option<Instant>,
    ready: bool,
    failed: bool,
}

impl Resident {
    fn preload(&mut self, api: &impl ArmorNative, male: bool, release: &mut Vec<ReleaseCap>) {
        if self.ready || self.failed {
            return;
        }
        let started = *self.started.get_or_insert_with(Instant::now);
        for &part in ARMOR.parts() {
            let cap = &mut self.caps[part as usize];
            if cap.is_none() {
                let Some(ptr) = api.request(&chaos_asset_path(male, part)) else {
                    self.fail(release);
                    return;
                };
                *cap = Some(Cap {
                    ptr,
                    attached: false,
                });
            }
        }
        self.ready = ARMOR
            .parts()
            .iter()
            .all(|&part| api.ready(part, self.caps[part as usize].expect("requested chaos part").ptr));
        if !self.ready && started.elapsed() >= LOAD_TIMEOUT {
            self.fail(release);
        }
    }

    fn fail(&mut self, release: &mut Vec<ReleaseCap>) {
        self.retire(release);
        self.failed = true;
        logging::log_warn("Dark Knight Chaos AF2 (9370) armor unavailable");
    }

    fn retire(&mut self, release: &mut Vec<ReleaseCap>) {
        for cap in mem::take(self).caps.into_iter().flatten() {
            cap.retire(release);
        }
    }
}

struct Worn {
    helmet: bool,
    slots: Installed,
}

impl Worn {
    fn active_parts(&self) -> &'static [Part] {
        chaos_parts(self.helmet)
    }

    fn restoration(&self, live: LiveAppearance) -> SlotUpdates {
        let mut updates = [None; PART_COUNT];
        if !self.slots.target.owner.owns_same_resource_slots(live.owner) {
            return updates;
        }
        for &part in self.active_parts() {
            let i = part as usize;
            let Some(installed) = self.slots.projected[i] else {
                continue;
            };
            let current = live.slots[i];
            if current.filecap == installed.filecap
                && current.native_source == installed.native_source
            {
                let baseline = self.slots.target.baseline[i];
                let masks = if current.masks == installed.masks {
                    baseline.masks
                } else {
                    current.masks
                };
                updates[i] = Some(RenderSlot { masks, ..baseline });
            }
        }
        updates
    }
}

#[derive(Default)]
pub(super) struct Layer {
    key: Option<Key>,
    resident: Resident,
    worn: Option<Worn>,
}

impl Layer {
    pub(super) fn needs_update(&self, intent: u64) -> bool {
        intent & ACTIVE != 0 || self.key.is_some()
    }

    pub(super) fn status(&self) -> Option<u8> {
        self.worn.as_ref().map(|worn| if worn.helmet { 13 } else { 14 })
    }

    pub(super) fn step(
        &mut self,
        api: &impl ArmorNative,
        live: Option<LiveAppearance>,
        intent: u64,
        darkknight: bool,
        release: &mut Vec<ReleaseCap>,
    ) -> bool {
        let Some(frame) = live else {
            if self.worn.is_none() && (!darkknight || intent & ACTIVE == 0) {
                self.reset(release);
            }
            return false;
        };
        let key = (darkknight && intent & ACTIVE != 0).then_some(Key {
            generation: intent & !FLAGS,
            male: frame.male,
        });
        if key != self.key || key.is_none() {
            let changed = self.restore(api, frame, release);
            self.reset(release);
            self.key = key;
            if changed || key.is_none() {
                return changed;
            }
        }

        let mut frame = LiveAppearance {
            scope: ARMOR,
            ..frame
        };
        if let Some(worn) = &self.worn {
            if !worn.slots.target.owner.owns_same_resource_slots(frame.owner)
                || worn.active_parts().iter().any(|&part| {
                    let i = part as usize;
                    let alias = worn.slots.projected[i].expect("projected chaos slot");
                    frame.slots[i].filecap != alias.filecap
                        || frame.slots[i].native_source != alias.native_source
                })
            {
                return self.restore(api, frame, release);
            }
        }

        let want_outfit = intent & OUTFIT != 0;
        let want_helmet = want_outfit && intent & HELMET != 0;
        if want_outfit {
            self.resident.preload(api, frame.male, release);
        }
        if !want_outfit {
            return self.restore(api, frame, release);
        }
        if !self.resident.ready {
            if self.resident.failed {
                return self.restore(api, frame, release);
            }
            return false;
        }
        let target_parts = chaos_parts(want_helmet);
        if !target_parts.iter().all(|&part| frame.ready[part as usize]) {
            return false;
        }
        if let Some(worn) = &self.worn {
            let target = &worn.slots.target;
            if worn
                .active_parts()
                .iter()
                .any(|&part| frame.actual_ids[part as usize] != target.actual_ids[part as usize])
            {
                return false;
            }
            if worn.helmet == want_helmet
                && target.owner == frame.owner
                && worn.active_parts().iter().all(|&part| {
                    let i = part as usize;
                    worn.slots.projected[i] == Some(frame.slots[i])
                })
            {
                return false;
            }
            // Transitioning helmet ON <-> OFF: restore currently owned slots into frame baseline first.
            let baseline = worn.restoration(frame);
            for &part in worn.active_parts() {
                let i = part as usize;
                frame.slots[i] = baseline[i].expect("owned chaos armor slot");
            }
            if worn.helmet && !want_helmet {
                let mut restore_head = [None; PART_COUNT];
                restore_head[Part::Head as usize] = baseline[Part::Head as usize];
                api.replace(frame.owner, &restore_head);
                let worn_mut = self.worn.as_mut().expect("worn chaos");
                worn_mut.helmet = false;
                worn_mut.slots.projected[Part::Head as usize] = None;
                return true;
            }
        }
        self.install(api, frame, want_helmet, release)
    }

    fn reset(&mut self, release: &mut Vec<ReleaseCap>) {
        self.resident.retire(release);
        self.key = None;
    }

    fn install(
        &mut self,
        api: &impl ArmorNative,
        frame: LiveAppearance,
        helmet: bool,
        release: &mut Vec<ReleaseCap>,
    ) -> bool {
        let target = Target::current(
            self.key.expect("active Dark Knight").generation,
            JobId::DarkKnight,
            frame,
        );
        let parts = chaos_parts(helmet);
        let mut projected = [None; PART_COUNT];
        for &part in parts {
            let i = part as usize;
            let cap = self.resident.caps[i].as_mut().expect("resident chaos part");
            cap.attached = true;
            projected[i] = Some(RenderSlot {
                filecap: cap.ptr,
                masks: chaos_mask(part),
                ..target.baseline[i]
            });
        }
        self.worn = Some(Worn {
            helmet,
            slots: Installed { target, projected },
        });
        api.replace(frame.owner, &projected);
        if parts.iter().any(|&part| {
            !api.attached(
                frame.owner,
                part,
                projected[part as usize].expect("projected chaos").filecap,
            )
        }) {
            let mut rollback = [None; PART_COUNT];
            for &part in parts {
                let i = part as usize;
                rollback[i] = Some(target.baseline[i]);
            }
            api.replace(frame.owner, &rollback);
            self.worn = None;
            self.resident.fail(release);
        }
        true
    }

    fn restore(
        &mut self,
        api: &impl ArmorNative,
        frame: LiveAppearance,
        release: &mut Vec<ReleaseCap>,
    ) -> bool {
        let Some(worn) = &self.worn else {
            return false;
        };
        let updates = worn.restoration(frame);
        let active_parts = worn.active_parts();
        api.replace(frame.owner, &updates);
        for &part in active_parts {
            let i = part as usize;
            if updates[i].is_none() {
                self.resident.caps[i] = None;
                self.resident.ready = false;
                self.resident.started = None;
                let cap = worn.slots.target.baseline[i].filecap;
                if cap != 0 {
                    release.push(ReleaseCap::Attached(cap));
                }
            }
        }
        self.worn = None;
        updates.iter().any(Option::is_some)
    }
}

#[cfg(test)]
mod tests;
