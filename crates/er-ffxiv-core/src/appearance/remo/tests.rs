use std::cell::{Cell, RefCell};

use super::*;
use crate::weapon_detect::{
    PredictedJob, WEP_TYPE_GREATSWORD, WEP_TYPE_KATANA, WEP_TYPE_SEAL, WEP_TYPE_THRUSTING_SWORD,
};

struct MockRemo {
    remo_active: Cell<bool>,
    frame: Cell<Option<LiveRemoAppearance>>,
    requests: RefCell<Vec<String>>,
    ready: Cell<bool>,
    model_has_caps: Cell<bool>,
    writes: Cell<usize>,
    refreshes: RefCell<Vec<(usize, usize)>>,
    releases: RefCell<Vec<ReleaseCap>>,
}

impl MockRemo {
    fn new(frame: LiveRemoAppearance) -> Self {
        Self {
            remo_active: Cell::new(true),
            frame: Cell::new(Some(frame)),
            requests: RefCell::default(),
            ready: Cell::new(true),
            model_has_caps: Cell::new(false),
            writes: Cell::new(0),
            refreshes: RefCell::default(),
            releases: RefCell::default(),
        }
    }
}

impl RemoNative for MockRemo {
    fn live_remo(&self, _: RawWeaponSample) -> (bool, Option<LiveRemoAppearance>) {
        (self.remo_active.get(), self.frame.get())
    }

    fn request(&self, path: &str) -> Option<usize> {
        let mut reqs = self.requests.borrow_mut();
        reqs.push(path.to_owned());
        Some(500 + reqs.len())
    }

    fn ready(&self, _: JobId, _: Part, _: usize) -> bool {
        self.ready.get()
    }

    fn write_slots(&self, resources: usize, updates: &SlotUpdates) {
        let mut frame = self.frame.get().expect("active remo frame");
        assert_eq!(frame.resources, resources);
        self.writes.set(self.writes.get() + 1);
        for (slot, update) in frame.slots.iter_mut().zip(updates) {
            if let Some(update) = update {
                assert_eq!(slot.native_source, update.native_source);
                *slot = *update;
            }
        }
        self.frame.set(Some(frame));
    }

    fn model_has_caps(&self, _: usize, _: JobId, _: &[usize; PART_COUNT]) -> bool {
        self.model_has_caps.get()
    }

    fn refresh_model(
        &self,
        actor: usize,
        model: usize,
        _: usize,
        _: usize,
        _: &SlotUpdates,
    ) {
        self.refreshes.borrow_mut().push((actor, model));
    }

    fn release_cap(&self, cap: ReleaseCap) -> bool {
        if !matches!(cap, ReleaseCap::Attached(0) | ReleaseCap::Unattached(0)) {
            self.releases.borrow_mut().push(cap);
        }
        true
    }
}

fn weapon_for(job: PredictedJob) -> RawWeaponSample {
    let wep_type = match job {
        PredictedJob::Samurai => WEP_TYPE_KATANA,
        PredictedJob::RedMage => WEP_TYPE_THRUSTING_SWORD,
        PredictedJob::Scholar => WEP_TYPE_SEAL,
        PredictedJob::DarkKnight => WEP_TYPE_GREATSWORD,
        PredictedJob::VanillaFallback => 0,
    };
    RawWeaponSample {
        valid: true,
        raw_weapon_id: 19_000,
        wep_type,
        arm_style_raw: 1,
        is_unarmed: false,
        is_mounted: false,
        raw_job: job,
        ..RawWeaponSample::default()
    }
}

fn remo_frame(resources: usize, male: bool, weapon_ready: bool) -> LiveRemoAppearance {
    LiveRemoAppearance {
        resources,
        chr_asm: 0x2000,
        male,
        slots: std::array::from_fn(|i| RenderSlot {
            native_source: 1000 + i as i32,
            filecap: 100 + i,
            masks: [i as u32; 4],
        }),
        ready: [weapon_ready, true, true, true, true],
        weapon_ready,
        models: [None; 4],
        model_count: 0,
    }
}

#[test]
fn remo_plan_covers_all_four_jobs_body_types_and_helmet_toggle() {
    // SAM male: wp_a_9550 + 9360 full set
    let sam = build_remo_plan(JobId::Samurai, weapon_for(PredictedJob::Samurai), true, true, 0, 0)
        .expect("sam plan");
    assert_eq!(sam[0].as_ref().unwrap().path, "parts:/wp_a_9550.partsbnd");
    assert_eq!(sam[2].as_ref().unwrap().path, "parts:/bd_m_9360.partsbnd");

    // RDM male: wp_a_9250 + 9378 full set
    let rdm = build_remo_plan(JobId::RedMage, weapon_for(PredictedJob::RedMage), true, true, 0, 0)
        .expect("rdm plan");
    assert_eq!(rdm[0].as_ref().unwrap().path, "parts:/wp_a_9250.partsbnd");
    assert_eq!(rdm[1].as_ref().unwrap().path, "parts:/hd_m_9378.partsbnd");

    // SCH female: wp_a_9330 + 9380 education or 9399 seraphism
    let sch_edu = build_remo_plan(
        JobId::Scholar,
        weapon_for(PredictedJob::Scholar),
        false,
        true,
        1 | 8, // ACTIVE | AUTOMATIC
        0,
    )
    .expect("sch edu");
    assert_eq!(sch_edu[0].as_ref().unwrap().path, "parts:/wp_a_9330.partsbnd");
    assert_eq!(sch_edu[2].as_ref().unwrap().path, "parts:/bd_f_9380.partsbnd");

    let sch_sera = build_remo_plan(
        JobId::Scholar,
        weapon_for(PredictedJob::Scholar),
        true,
        true,
        1 | 4, // ACTIVE | PERMANENT
        0,
    )
    .expect("sch seraphism");
    assert_eq!(sch_sera[2].as_ref().unwrap().path, "parts:/bd_m_9399.partsbnd");

    // DRK female: wp_a_9450 + 9370 Chaos AF2 with helmet OFF skips Part::Head
    let drk_no_helm = build_remo_plan(
        JobId::DarkKnight,
        weapon_for(PredictedJob::DarkKnight),
        false,
        false, // weaponless cutscene still projects armor!
        0,
        1 | 2, // ACTIVE | OUTFIT (no HELMET)
    )
    .expect("drk no helm");
    assert!(drk_no_helm[Part::Weapon as usize].is_none());
    assert!(drk_no_helm[Part::Head as usize].is_none());
    assert_eq!(drk_no_helm[Part::Body as usize].as_ref().unwrap().path, "parts:/bd_f_9370.partsbnd");
    assert_eq!(drk_no_helm[Part::Legs as usize].as_ref().unwrap().path, "parts:/lg_f_9370.partsbnd");
}

#[test]
fn remo_projection_installs_evicts_vanilla_refreshes_once_and_clears_without_double_release() {
    let mock = MockRemo::new(remo_frame(0xA000, true, true));
    let mut proj = RemoProjection::default();
    let sam_wep = weapon_for(PredictedJob::Samurai);

    // Frame 0: already-resident assets install immediately on the same tick!
    proj.step(&mock, JobId::Samurai, sam_wep, 0, 0);
    assert_eq!(mock.writes.get(), 1);
    assert!(mock.refreshes.borrow().is_empty());
    // Evicted vanilla caps 100..=104 released via Attached; installed aliases 501..=505 belong to CSRemoRes.
    assert_eq!(mock.releases.borrow().len(), 5);
    assert!(mock
        .releases
        .borrow()
        .iter()
        .all(|cap| matches!(cap, ReleaseCap::Attached(100..=104))));

    // Frame 1: CSRemoAnimAct constructs CSChrAsmModelIns with stale vanilla model -> refreshes ONCE.
    let mut frame = mock.frame.get().unwrap();
    frame.models[0] = Some(crate::appearance::native::RemoModelRef {
        actor: 0xB001,
        model: 0xC001,
    });
    frame.model_count = 1;
    mock.frame.set(Some(frame));
    proj.step(&mock, JobId::Samurai, sam_wep, 0, 0);
    assert_eq!(*mock.refreshes.borrow(), vec![(0xB001, 0xC001)]);

    // Frame 2: steady state -> zero extra writes, zero extra refreshes.
    proj.step(&mock, JobId::Samurai, sam_wep, 0, 0);
    assert_eq!(mock.writes.get(), 1);
    assert_eq!(mock.refreshes.borrow().len(), 1);

    // Cutscene ends / Esc skipped -> resources disappears -> zero writes, zero double-releases!
    let releases_before_end = mock.releases.borrow().len();
    mock.remo_active.set(false);
    mock.frame.set(None);
    proj.step(&mock, JobId::Samurai, sam_wep, 0, 0);
    assert_eq!(mock.writes.get(), 1);
    assert_eq!(mock.releases.borrow().len(), releases_before_end);
    assert!(proj.applied.is_none());
}

#[test]
fn remo_skip_during_pending_load_releases_unattached_aliases() {
    let mock = MockRemo::new(remo_frame(0xD000, true, true));
    mock.ready.set(false);
    let mut proj = RemoProjection::default();
    let rdm_wep = weapon_for(PredictedJob::RedMage);

    proj.step(&mock, JobId::RedMage, rdm_wep, 0, 0);
    assert_eq!(mock.writes.get(), 0);
    assert!(proj.pending.is_some());
    assert!(mock.releases.borrow().is_empty());

    // Esc skip mid-load releases all 5 unattached aliases cleanly.
    mock.remo_active.set(false);
    mock.frame.set(None);
    proj.step(&mock, JobId::RedMage, rdm_wep, 0, 0);
    assert!(proj.pending.is_none());
    assert_eq!(mock.releases.borrow().len(), 5);
    assert!(mock
        .releases
        .borrow()
        .iter()
        .all(|cap| matches!(cap, ReleaseCap::Unattached(501..=505))));
}
