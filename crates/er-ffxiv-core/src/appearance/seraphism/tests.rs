use std::cell::{Cell, RefCell};

use super::*;

struct Renderer {
    frame: Cell<LiveAppearance>,
    requests: RefCell<Vec<String>>,
    batches: Cell<usize>,
    ready: Cell<bool>,
    fail_part: Cell<Option<Part>>,
}

impl Renderer {
    fn new(male: bool) -> Self {
        Self {
            frame: Cell::new(LiveAppearance {
                male,
                ..crate::appearance::tests::live(ProjectionScope::Weapon)
            }),
            requests: RefCell::default(),
            batches: Cell::new(0),
            ready: Cell::new(true),
            fail_part: Cell::new(None),
        }
    }

    fn assert_wears(&self, offset: usize) {
        for &part in ARMOR.parts() {
            let index = part as usize;
            assert_eq!(self.frame.get().slots[index].filecap, offset + index);
        }
    }

    fn step(&self, layer: &mut Layer, intent: u64, release: &mut Vec<ReleaseCap>) -> bool {
        layer.step(self, Some(self.frame.get()), intent, true, release)
    }
}

impl ArmorNative for Renderer {
    fn request(&self, path: &str) -> Option<usize> {
        let mut requests = self.requests.borrow_mut();
        requests.push(path.to_owned());
        Some(100 + requests.len())
    }

    fn ready(&self, _: Part, _: usize) -> bool {
        self.ready.get()
    }

    fn replace(&self, owner: Owner, updates: &SlotUpdates) {
        let mut frame = self.frame.get();
        assert_eq!(owner, frame.owner);
        assert_eq!(updates[Part::Weapon as usize], None);
        if updates.iter().any(Option::is_some) {
            self.batches.set(self.batches.get() + 1);
        }
        for (slot, payload) in frame.slots.iter_mut().zip(updates) {
            if let Some(payload) = payload {
                *slot = *payload;
            }
        }
        self.frame.set(frame);
    }

    fn attached(&self, _: Owner, part: Part, cap: usize) -> bool {
        self.fail_part.get() != Some(part) && self.frame.get().slots[part as usize].filecap == cap
    }
}

#[test]
fn both_costumes_follow_the_priority_matrix_without_requesting_on_switches() {
    for (male, sex) in [(true, "m"), (false, "f")] {
        let renderer = Renderer::new(male);
        let baseline = renderer.frame.get();
        let mut layer = Layer::default();
        let mut release = Vec::new();

        assert!(!renderer.step(&mut layer, ACTIVE, &mut release));
        assert_eq!(renderer.frame.get(), baseline);
        let paths: Vec<_> = [9380, 9399]
            .into_iter()
            .flat_map(|id| {
                ["hd", "bd", "am", "lg"].map(|slot| format!("parts:/{slot}_{sex}_{id}.partsbnd"))
            })
            .collect();
        assert_eq!(*renderer.requests.borrow(), paths);

        let automatic = ACTIVE | AUTOMATIC;
        let standing = ACTIVE | PERMANENT;
        for (flags, selected) in [
            (automatic, Some(100)),
            (automatic | TIMED, Some(104)),
            (automatic, Some(100)),
            (automatic | PERMANENT, Some(104)),
            (standing, Some(104)),
            (standing | TIMED, Some(104)),
            (standing, Some(104)),
            (ACTIVE, None),
        ] {
            let before = renderer.batches.get();
            let changed = renderer.step(&mut layer, flags, &mut release);
            assert_eq!(renderer.batches.get(), before + usize::from(changed));
            if let Some(offset) = selected {
                renderer.assert_wears(offset);
                assert_eq!(renderer.frame.get().actual_ids, baseline.actual_ids);
            } else {
                assert_eq!(renderer.frame.get(), baseline);
            }
            assert_eq!(*renderer.requests.borrow(), paths);
            assert!(release.is_empty());
        }
        assert_eq!(renderer.batches.get(), 5);
    }
}

#[test]
fn fallback_releases_resident_caps_and_restores_armor_before_another_job() {
    for (job, mounted, style) in [
        (PredictedJob::Samurai, false, 1),
        (PredictedJob::RedMage, false, 1),
        (PredictedJob::VanillaFallback, false, 1),
        (PredictedJob::Scholar, true, 1),
        (PredictedJob::Scholar, false, 2),
    ] {
        let renderer = Renderer::new(true);
        let baseline = renderer.frame.get();
        let mut layer = Layer::default();
        let mut release = Vec::new();
        renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release);
        renderer.assert_wears(100);
        let weapon = RawWeaponSample {
            raw_job: job,
            valid: true,
            is_unarmed: false,
            is_mounted: mounted,
            arm_style_raw: style,
            ..RawWeaponSample::default()
        };
        assert!(layer.step(
            &renderer,
            Some(renderer.frame.get()),
            ACTIVE | PERMANENT,
            matches_job(JobId::Scholar, weapon),
            &mut release
        ));
        assert_eq!(renderer.frame.get(), baseline);
        assert_eq!(
            release
                .iter()
                .filter(|cap| matches!(cap, ReleaseCap::Attached(101..=104)))
                .count(),
            4
        );
        assert_eq!(
            release
                .iter()
                .filter(|cap| matches!(cap, ReleaseCap::Unattached(105..=108)))
                .count(),
            4
        );

        if job == PredictedJob::Samurai {
            // Exercise the outgoing 9360 transaction before Scholar captures armor again.
            let target = Target::current(
                1,
                JobId::Samurai,
                LiveAppearance {
                    scope: ProjectionScope::Outfit,
                    ..baseline
                },
            );
            let costume = Pending {
                target,
                aliases: [10, 11, 12, 13, 14],
                requested: Instant::now(),
            };
            let projected = costume.payloads();
            let mut wearing_samurai = baseline;
            for i in 0..PART_COUNT {
                wearing_samurai.slots[i] = projected[i].expect("male Samurai outfit");
            }
            let installed = Installed { target, projected };
            let restored = installed.restoration(wearing_samurai);
            for i in 0..PART_COUNT {
                wearing_samurai.slots[i] = restored[i].expect("restored 9360 outfit");
            }
            renderer.frame.set(wearing_samurai);
            renderer.step(&mut layer, ACTIVE | PERMANENT, &mut release);
            renderer.assert_wears(112);
            assert!(renderer.step(&mut layer, 0, &mut release));
            assert_eq!(renderer.frame.get(), baseline);
        }
    }
}

#[test]
fn new_native_equipment_survives_layer_switches_death_and_respawn_cleanup() {
    // 1. World exit restores native equipment cleanly.
    {
        let renderer = Renderer::new(false);
        let baseline = renderer.frame.get();
        let mut layer = Layer::default();
        let mut release = Vec::new();
        renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release);
        let body = Part::Body as usize;
        let mut changed = renderer.frame.get();
        changed.actual_ids[body] += 1;
        changed.slots[body] = RenderSlot {
            filecap: 37,
            native_source: changed.actual_ids[body],
            masks: [1, 2, 3, 4],
        };
        renderer.frame.set(changed);
        assert!(renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release));
        let mut expected = baseline.slots;
        expected[body] = changed.slots[body];
        assert_eq!(renderer.frame.get().slots, expected);
        renderer.step(&mut layer, ACTIVE | PERMANENT, &mut release);
        renderer.assert_wears(104);

        assert!(!layer.step(&renderer, None, 0, false, &mut release));
        assert!(renderer.step(&mut layer, 0, &mut release));
        assert_eq!(renderer.frame.get().slots, expected);
        assert!(layer.key.is_none());
    }

    // 2. Player death keeps standing Education/Seraphism attire, drops timed Seraphism back to
    // Education, and seamlessly re-installs on a rebuilt PlayerIns after reload.
    {
        let renderer = Renderer::new(false);
        let mut layer = Layer::default();
        let mut release = Vec::new();
        renderer.step(&mut layer, ACTIVE | AUTOMATIC | TIMED, &mut release);
        // Preload education & seraphism on non-timed frame first, then activate timed Seraphism.
        renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release);
        renderer.assert_wears(100);
        renderer.step(&mut layer, ACTIVE | AUTOMATIC | TIMED, &mut release);
        renderer.assert_wears(104);

        // Death clears TIMED in overlay sync -> reverts smoothly to Education (9380) without vanilla flash.
        renderer.frame.set(LiveAppearance {
            alive: false,
            ..renderer.frame.get()
        });
        assert!(renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release));
        renderer.assert_wears(100);
        assert!(layer.key.is_some());

        // Reload destroys old PlayerIns and spawns a new one with a new resources pointer.
        let mut respawned = crate::appearance::tests::live(ProjectionScope::Weapon);
        respawned.male = false;
        respawned.owner.player = 88;
        respawned.owner.resources = 99;
        renderer.frame.set(respawned);
        // First step detects new owner: zero writes to new slots, releases 4 evicted baseline caps.
        let batches_before = renderer.batches.get();
        assert!(!renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release));
        assert_eq!(renderer.batches.get(), batches_before);
        assert_eq!(release.len(), 4);
        // Next step re-requests and re-installs Education seamlessly on the new PlayerIns.
        assert!(renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release));
        assert_eq!(layer.status(), Some(10));
    }
}

#[test]
fn cold_reveal_does_not_request_and_failed_attach_restores_the_native_payloads() {
    let renderer = Renderer::new(true);
    let baseline = renderer.frame.get();
    let mut layer = Layer::default();
    let mut release = Vec::new();
    assert!(!renderer.step(&mut layer, ACTIVE | TIMED, &mut release));
    assert!(renderer.requests.borrow().is_empty());
    renderer.ready.set(false);
    renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release);
    assert_eq!(renderer.frame.get(), baseline);
    renderer.ready.set(true);
    renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release);
    renderer.assert_wears(100);
    renderer.fail_part.set(Some(Part::Hands));
    assert!(renderer.step(&mut layer, ACTIVE | AUTOMATIC | TIMED, &mut release));
    assert_eq!(renderer.frame.get(), baseline);
    assert_eq!(
        release
            .iter()
            .filter(|cap| matches!(cap, ReleaseCap::Attached(105..=108)))
            .count(),
        4
    );
    assert!(!renderer.step(&mut layer, ACTIVE | AUTOMATIC | TIMED, &mut release));
    renderer.fail_part.set(None);
    assert!(renderer.step(&mut layer, ACTIVE | AUTOMATIC, &mut release));
    renderer.assert_wears(100);
    assert_eq!(renderer.requests.borrow().len(), 8);
}
