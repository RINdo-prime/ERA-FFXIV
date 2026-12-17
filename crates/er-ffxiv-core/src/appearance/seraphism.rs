//! Resident Scholar armor sets share one transaction over the native armor slots.

use super::outfit::{education_mask, seraphism_mask};
use super::*;
use crate::plugin::SeraphismAttire;

const ACTIVE: u64 = 1;
const TIMED: u64 = 2;
const PERMANENT: u64 = 4;
const AUTOMATIC: u64 = 8;
const FLAGS: u64 = ACTIVE | TIMED | PERMANENT | AUTOMATIC;
const ARMOR: ProjectionScope = ProjectionScope::Armor;
static INTENT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn set_seraphism_attire(attire: Option<SeraphismAttire>, automatic: bool) {
    let flags = attire.map_or(0, |attire| {
        ACTIVE
            | (u64::from(attire.timed) * TIMED)
            | (u64::from(attire.permanent) * PERMANENT)
            | (u64::from(automatic) * AUTOMATIC)
    });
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
    if intent & ACTIVE == 0 {
        return None;
    }
    let outfit = Outfit::wanted(intent)?;
    Some((outfit.path(male, part), outfit.mask(part)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Outfit {
    Education,
    Seraphism,
}

impl Outfit {
    const ALL: [Self; 2] = [Self::Education, Self::Seraphism];

    fn wanted(intent: u64) -> Option<Self> {
        if intent & (TIMED | PERMANENT) != 0 {
            Some(Self::Seraphism)
        } else {
            (intent & AUTOMATIC != 0).then_some(Self::Education)
        }
    }

    fn path(self, male: bool, part: Part) -> String {
        let id = match self {
            Self::Education => 9380,
            Self::Seraphism => 9399,
        };
        let sex = if male { "m" } else { "f" };
        let prefix = match part {
            Part::Head => "hd",
            Part::Body => "bd",
            Part::Hands => "am",
            Part::Legs => "lg",
            Part::Weapon => unreachable!("Scholar armor does not own the weapon slot"),
        };
        format!("parts:/{prefix}_{sex}_{id}.partsbnd")
    }

    fn mask(self, part: Part) -> HideMask {
        match self {
            Self::Education => education_mask(part),
            Self::Seraphism => seraphism_mask(part),
        }
    }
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
    fn preload(
        &mut self,
        api: &impl ArmorNative,
        outfit: Outfit,
        male: bool,
        release: &mut Vec<ReleaseCap>,
    ) {
        if self.ready || self.failed {
            return;
        }
        let started = *self.started.get_or_insert_with(Instant::now);
        for &part in ARMOR.parts() {
            let cap = &mut self.caps[part as usize];
            if cap.is_none() {
                let Some(ptr) = api.request(&outfit.path(male, part)) else {
                    self.fail(release, outfit);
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
            .all(|&part| api.ready(part, self.caps[part as usize].expect("requested armor").ptr));
        if !self.ready && started.elapsed() >= LOAD_TIMEOUT {
            self.fail(release, outfit);
        }
    }

    fn fail(&mut self, release: &mut Vec<ReleaseCap>, outfit: Outfit) {
        self.retire(release);
        self.failed = true;
        logging::log_warn(&format!("Scholar {outfit:?} armor unavailable"));
    }

    fn retire(&mut self, release: &mut Vec<ReleaseCap>) {
        for cap in mem::take(self).caps.into_iter().flatten() {
            cap.retire(release);
        }
    }
}

struct Worn {
    outfit: Outfit,
    slots: Installed,
}

#[derive(Default)]
pub(super) struct Layer {
    key: Option<Key>,
    sets: [Resident; 2],
    worn: Option<Worn>,
}

impl Layer {
    pub(super) fn needs_update(&self, intent: u64) -> bool {
        intent & ACTIVE != 0 || self.key.is_some()
    }

    pub(super) fn status(&self) -> Option<u8> {
        self.worn.as_ref().map(|worn| match worn.outfit {
            Outfit::Education => 10,
            Outfit::Seraphism => 11,
        })
    }

    pub(super) fn step(
        &mut self,
        api: &impl ArmorNative,
        live: Option<LiveAppearance>,
        intent: u64,
        scholar: bool,
        release: &mut Vec<ReleaseCap>,
    ) -> bool {
        let Some(frame) = live else {
            // A temporarily inaccessible owner cannot be written through stale pointers.
            if self.worn.is_none() && (!scholar || intent & ACTIVE == 0) {
                self.reset(release);
            }
            return false;
        };
        let key = (scholar && intent & ACTIVE != 0).then_some(Key {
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
            if !worn
                .slots
                .target
                .owner
                .owns_same_resource_slots(frame.owner)
                || ARMOR.parts().iter().any(|&part| {
                    let i = part as usize;
                    let alias = worn.slots.projected[i].expect("projected armor slot");
                    frame.slots[i].filecap != alias.filecap
                        || frame.slots[i].native_source != alias.native_source
                })
            {
                // Native equip can replace one or more slots. Recover the untouched lanes
                // and capture the new native set only after the game commits its requests.
                return self.restore(api, frame, release);
            }
        }
        let wanted = Outfit::wanted(intent);
        for outfit in Outfit::ALL {
            let set = &mut self.sets[outfit as usize];
            // Poll in-flight preloads during the reveal, but do not begin a request there.
            if intent & TIMED == 0 || set.started.is_some() {
                set.preload(api, outfit, frame.male, release);
            }
        }
        let Some(outfit) = wanted else {
            return self.restore(api, frame, release);
        };
        if !self.sets[outfit as usize].ready {
            if self.sets[outfit as usize].failed {
                return self.restore(api, frame, release);
            }
            return false;
        }
        if !all_parts_ready(ARMOR, frame.ready) {
            return false;
        }
        if let Some(worn) = &self.worn {
            let target = &worn.slots.target;
            if ARMOR
                .parts()
                .iter()
                .any(|&part| frame.actual_ids[part as usize] != target.actual_ids[part as usize])
            {
                return false;
            }
            if worn.outfit == outfit && worn.slots.still_wanted(target.stamp, frame, true) {
                return false;
            }
            let baseline = worn.slots.restoration(frame);
            for &part in ARMOR.parts() {
                let i = part as usize;
                frame.slots[i] = baseline[i].expect("checked ownership of every armor slot");
            }
        }
        self.install(api, frame, outfit, release)
    }

    fn reset(&mut self, release: &mut Vec<ReleaseCap>) {
        for set in &mut self.sets {
            set.retire(release);
        }
        self.key = None;
    }

    fn install(
        &mut self,
        api: &impl ArmorNative,
        frame: LiveAppearance,
        outfit: Outfit,
        release: &mut Vec<ReleaseCap>,
    ) -> bool {
        let target = Target::current(
            self.key.expect("active Scholar").generation,
            JobId::Scholar,
            frame,
        );
        let mut projected = [None; PART_COUNT];
        for &part in ARMOR.parts() {
            let i = part as usize;
            let cap = self.sets[outfit as usize].caps[i]
                .as_mut()
                .expect("resident armor");
            cap.attached = true;
            projected[i] = Some(RenderSlot {
                filecap: cap.ptr,
                masks: outfit.mask(part),
                ..target.baseline[i]
            });
        }
        self.worn = Some(Worn {
            outfit,
            slots: Installed { target, projected },
        });
        api.replace(frame.owner, &projected);
        if ARMOR.parts().iter().any(|&part| {
            !api.attached(
                frame.owner,
                part,
                projected[part as usize].expect("projected armor").filecap,
            )
        }) {
            let mut rollback = target.baseline.map(Some);
            rollback[Part::Weapon as usize] = None;
            api.replace(frame.owner, &rollback);
            self.worn = None;
            self.sets[outfit as usize].fail(release, outfit);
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
        let updates = worn.slots.restoration(frame);
        self.restore_with(api, frame.owner, updates, release)
    }

    fn restore_with(
        &mut self,
        api: &impl ArmorNative,
        owner: Owner,
        updates: SlotUpdates,
        release: &mut Vec<ReleaseCap>,
    ) -> bool {
        let worn = self.worn.as_ref().expect("worn armor transaction");
        api.replace(owner, &updates);
        let set = &mut self.sets[worn.outfit as usize];
        for &part in ARMOR.parts() {
            let i = part as usize;
            if updates[i].is_none() {
                // The game took ownership of the previous alias. Only its swapped-out
                // original cap still belongs to this transaction.
                set.caps[i] = None;
                set.ready = false;
                set.started = None;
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

pub(super) trait ArmorNative {
    fn request(&self, path: &str) -> Option<usize>;
    fn ready(&self, part: Part, cap: usize) -> bool;
    fn replace(&self, owner: Owner, updates: &SlotUpdates);
    fn attached(&self, owner: Owner, part: Part, cap: usize) -> bool;
}

impl ArmorNative for Native {
    fn request(&self, path: &str) -> Option<usize> {
        let utf16: Vec<u16> = path.encode_utf16().chain([0]).collect();
        self.request(&utf16)
    }

    fn ready(&self, part: Part, cap: usize) -> bool {
        self.ready(JobId::Scholar, part, cap)
    }

    fn replace(&self, owner: Owner, updates: &SlotUpdates) {
        self.replace(owner, updates);
    }

    fn attached(&self, owner: Owner, part: Part, cap: usize) -> bool {
        self.attached_models(owner, JobId::Scholar, part, cap)
    }
}

#[cfg(test)]
mod tests;
