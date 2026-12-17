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

    fn step(&self, layer: &mut Layer, intent: u64, release: &mut Vec<ReleaseCap>) -> bool {
        layer.step(self, Some(self.frame.get()), intent, true, release)
    }
}

impl ArmorNative for Renderer {
    fn request(&self, path: &str) -> Option<usize> {
        let mut requests = self.requests.borrow_mut();
        requests.push(path.to_owned());
        Some(200 + requests.len())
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
fn chaos_dual_body_and_helmet_toggle_switches_masks_without_reloading() {
    for (male, sex) in [(true, "m"), (false, "f")] {
        let renderer = Renderer::new(male);
        let baseline = renderer.frame.get();
        let mut layer = Layer::default();
        let mut release = Vec::new();

        // Equip DRK with outfit + helmet ON -> preloads all 4 slots once and installs all 4.
        assert!(renderer.step(&mut layer, ACTIVE | OUTFIT | HELMET, &mut release));
        assert_eq!(layer.status(), Some(13));
        let expected_paths: Vec<_> = ["hd", "bd", "am", "lg"]
            .into_iter()
            .map(|slot| format!("parts:/{slot}_{sex}_9370.partsbnd"))
            .collect();
        assert_eq!(*renderer.requests.borrow(), expected_paths);
        for &part in ARMOR.parts() {
            let i = part as usize;
            assert_eq!(renderer.frame.get().slots[i].filecap, 200 + i);
            assert_eq!(renderer.frame.get().slots[i].masks, chaos_mask(part));
        }

        // Toggle helmet OFF -> immediately restores native Head slot & masks, keeps Body/Hands/Legs!
        assert!(renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
        assert_eq!(layer.status(), Some(14));
        assert_eq!(
            renderer.frame.get().slots[Part::Head as usize],
            baseline.slots[Part::Head as usize],
        );
        for &part in &[Part::Body, Part::Hands, Part::Legs] {
            let i = part as usize;
            assert_eq!(renderer.frame.get().slots[i].filecap, 200 + i);
            assert_eq!(renderer.frame.get().slots[i].masks, chaos_mask(part));
        }
        // Zero re-requests and zero releases while resident.
        assert_eq!(*renderer.requests.borrow(), expected_paths);
        assert!(release.is_empty());

        // Steady-state frame is a zero-write no-op.
        assert!(!renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));

        // Toggle helmet back ON -> re-installs resident hd_{m,f}_9370 with zero reload.
        assert!(renderer.step(&mut layer, ACTIVE | OUTFIT | HELMET, &mut release));
        assert_eq!(layer.status(), Some(13));
        assert_eq!(renderer.frame.get().slots[Part::Head as usize].filecap, 201);
        assert_eq!(
            renderer.frame.get().slots[Part::Head as usize].masks,
            chaos_mask(Part::Head)
        );
        assert_eq!(*renderer.requests.borrow(), expected_paths);

        // Toggle outfit OFF -> restores all 4 native slots cleanly.
        assert!(renderer.step(&mut layer, ACTIVE, &mut release));
        assert_eq!(layer.status(), None);
        assert_eq!(renderer.frame.get(), baseline);
        assert!(release.is_empty());
    }
}

#[test]
fn five_state_weapon_swap_death_and_world_exit_restore_native_armor() {
    for (job, unarmed, mounted, style) in [
        (PredictedJob::VanillaFallback, false, false, 1), // Colossal sword / other vanilla weapon
        (PredictedJob::Samurai, false, false, 1),         // Katana
        (PredictedJob::RedMage, false, false, 1),         // Rapier
        (PredictedJob::Scholar, false, false, 1),         // Sacred seal
        (PredictedJob::DarkKnight, true, false, 1),       // Unarmed
        (PredictedJob::DarkKnight, false, true, 1),       // Mounted
        (PredictedJob::DarkKnight, false, false, 2),      // 2H-L
    ] {
        let renderer = Renderer::new(true);
        let baseline = renderer.frame.get();
        let mut layer = Layer::default();
        let mut release = Vec::new();
        assert!(renderer.step(&mut layer, ACTIVE | OUTFIT | HELMET, &mut release));
        assert_eq!(layer.status(), Some(13));

        let weapon = RawWeaponSample {
            raw_job: job,
            valid: true,
            is_unarmed: unarmed,
            is_mounted: mounted,
            arm_style_raw: style,
            ..RawWeaponSample::default()
        };
        assert!(!matches_job(JobId::DarkKnight, weapon));
        assert!(layer.step(
            &renderer,
            Some(renderer.frame.get()),
            ACTIVE | OUTFIT | HELMET,
            matches_job(JobId::DarkKnight, weapon),
            &mut release,
        ));
        assert_eq!(renderer.frame.get(), baseline);
        assert_eq!(layer.status(), None);
        assert_eq!(
            release
                .iter()
                .filter(|cap| matches!(cap, ReleaseCap::Attached(201..=204)))
                .count(),
            4
        );
    }

    // World exit while helmet is hidden (3 owned slots + 1 unattached resident hd cap).
    {
        let renderer = Renderer::new(false);
        let baseline = renderer.frame.get();
        let mut layer = Layer::default();
        let mut release = Vec::new();
        assert!(renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
        assert_eq!(layer.status(), Some(14));
        assert!(!layer.step(&renderer, None, 0, false, &mut release));
        assert!(renderer.step(&mut layer, 0, &mut release));
        assert_eq!(renderer.frame.get().slots, baseline.slots);
        assert!(layer.key.is_none());
        assert_eq!(release.len(), 4);
    }

    // Death preserves Chaos AF2 (helmet hidden & visible), and respawn cleanly switches owners.
    {
        let renderer = Renderer::new(false);
        let mut layer = Layer::default();
        let mut release = Vec::new();
        assert!(renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
        assert_eq!(layer.status(), Some(14));
        renderer.frame.set(LiveAppearance {
            alive: false,
            ..renderer.frame.get()
        });
        assert!(!renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
        assert_eq!(layer.status(), Some(14));
        assert!(layer.key.is_some());
        assert!(release.is_empty());

        // Reload spawns new PlayerIns with new resources pointer -> zero writes, releases 3 baselines, then re-installs.
        let mut respawned = crate::appearance::tests::live(ProjectionScope::Weapon);
        respawned.male = false;
        respawned.owner.player = 77;
        respawned.owner.resources = 88;
        renderer.frame.set(respawned);
        let batches_before = renderer.batches.get();
        assert!(!renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
        assert_eq!(renderer.batches.get(), batches_before);
        assert_eq!(release.len(), 3);
        assert!(renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
        assert_eq!(layer.status(), Some(14));
    }
}

#[test]
fn native_head_swap_while_helmet_hidden_is_preserved_and_failed_attach_rolls_back() {
    let renderer = Renderer::new(true);
    let baseline = renderer.frame.get();
    let mut layer = Layer::default();
    let mut release = Vec::new();

    assert!(renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
    // Swap native head item while Chaos helmet is OFF; Body/Hands/Legs must stay undisturbed.
    let head = Part::Head as usize;
    let mut swapped = renderer.frame.get();
    swapped.actual_ids[head] = 99_001;
    swapped.slots[head] = RenderSlot {
        native_source: 99_001,
        filecap: 77,
        masks: [9, 8, 7, 6],
    };
    renderer.frame.set(swapped);
    assert!(!renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
    assert_eq!(renderer.frame.get().slots[head].filecap, 77);

    // Toggle helmet ON then OFF -> must restore the NEW native head (77), not the stale baseline!
    assert!(renderer.step(&mut layer, ACTIVE | OUTFIT | HELMET, &mut release));
    assert_eq!(renderer.frame.get().slots[head].filecap, 201);
    assert!(renderer.step(&mut layer, ACTIVE | OUTFIT, &mut release));
    assert_eq!(renderer.frame.get().slots[head], swapped.slots[head]);

    // Rollback on failed attach.
    let renderer2 = Renderer::new(true);
    let mut layer2 = Layer::default();
    let mut release2 = Vec::new();
    renderer2.fail_part.set(Some(Part::Body));
    assert!(renderer2.step(&mut layer2, ACTIVE | OUTFIT | HELMET, &mut release2));
    assert_eq!(renderer2.frame.get(), baseline);
    assert_eq!(layer2.status(), None);
}
