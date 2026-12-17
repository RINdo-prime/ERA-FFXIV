use super::*;

pub(super) fn live(scope: ProjectionScope) -> LiveAppearance {
    let actual_ids = [19_000, 11_000, 11_100, 11_200, 11_300];
    LiveAppearance {
        owner: Owner {
            player: 1,
            game_data: 2,
            character_id: 3,
            resources: 4,
            model: 5,
            chr_asm: 6,
        },
        scope,
        male: true,
        alive: true,
        actual_ids,
        slots: std::array::from_fn(|index| RenderSlot {
            native_source: actual_ids[index],
            filecap: 10 + index,
            masks: [index as u32; 4],
        }),
        ready: [true; PART_COUNT],
    }
}

fn installed(original: LiveAppearance) -> (Installed, LiveAppearance) {
    let target = Target::current(0x102, JobId::RedMage, original);
    let pending = Pending {
        target,
        aliases: [20, 21, 22, 23, 24],
        requested: Instant::now(),
    };
    let projected = pending.payloads();
    let mut current = original;
    for (slot, update) in current.slots.iter_mut().zip(projected) {
        if let Some(update) = update {
            *slot = update;
        }
    }
    (Installed { target, projected }, current)
}

#[test]
fn returning_to_same_job_invalidates_older_requests() {
    let start = JobId::VanillaFallback as u64;
    let first = next_desired(start, JobId::RedMage).unwrap();
    assert_eq!(next_desired(first, JobId::RedMage), None);
    let off = next_desired(first, JobId::VanillaFallback).unwrap();
    let next = next_desired(off, JobId::RedMage).unwrap();
    assert_eq!(first as u8, next as u8);
    assert_ne!(first, next);
    let live = live(ProjectionScope::Outfit);
    assert_ne!(
        Target::current(first, JobId::RedMage, live),
        Target::current(next, JobId::RedMage, live),
    );
}

#[test]
fn native_baseline_includes_empty_parts_and_is_restored() {
    let mut original = live(ProjectionScope::Outfit);
    original.slots[Part::Head as usize].filecap = 0;
    let (installed, mut current) = installed(original);
    assert!(installed.still_wanted(0x102, current, true));
    assert!(!installed.still_wanted(0x202, current, true));
    assert!(!installed.still_wanted(0x102, current, false));
    // The model instance can be rebuilt without transferring the resource slots.
    current.owner.model = 7;
    assert!(!installed.still_wanted(0x102, current, true));
    assert_eq!(installed.restoration(current), original.slots.map(Some));
    current.owner.resources = 8;
    assert_eq!(installed.restoration(current), [None; PART_COUNT]);
}

#[test]
fn native_armor_switch_retains_new_equipment_and_restores_owned_slots() {
    let original = live(ProjectionScope::Outfit);
    let (installed, mut current) = installed(original);
    let body = Part::Body as usize;
    current.actual_ids[body] = 21_100;
    current.slots[body] = RenderSlot {
        native_source: 21_100,
        filecap: 30,
        masks: [0; 4],
    };
    let hands = Part::Hands as usize;
    current.slots[hands].masks = [0x01, 0x02, 0x04, 0x08];
    assert!(!installed.still_wanted(0x102, current, true));
    let mut updates = original.slots.map(Some);
    updates[body] = None;
    updates[hands].as_mut().unwrap().masks = current.slots[hands].masks;
    assert_eq!(installed.restoration(current), updates);
}

#[test]
fn weapon_only_scope_ignores_armor_updates() {
    let original = live(ProjectionScope::Weapon);
    let (installed, mut current) = installed(original);
    let body = Part::Body as usize;
    current.actual_ids[body] = 21_100;
    current.slots[body].filecap = 30;
    assert!(installed.still_wanted(0x102, current, true));
    assert_eq!(
        installed.restoration(current),
        [Some(original.slots[0]), None, None, None, None],
    );
}

#[test]
fn visual_baseline_requires_a_completed_native_commit() {
    assert!(native::slot_is_committed(true, -1, -1, 0));
    assert!(native::slot_is_committed(true, 87_000, 87_000, 0));
    assert!(!native::slot_is_committed(true, 87_000, 10_000, 0));
    assert!(!native::slot_is_committed(true, 87_000, 87_000, 15));
    assert!(!native::slot_is_committed(false, 87_000, 87_000, 0));
}

#[test]
fn scholar_projects_weapon_only_and_matches_sacred_seal() {
    let original = live(ProjectionScope::for_job_and_body_type(JobId::Scholar, 1));
    assert_eq!(original.scope, ProjectionScope::Weapon);
    let target = Target::current(0x103, JobId::Scholar, original);
    assert_eq!(target.applied_status(), 9);
    let seal = RawWeaponSample {
        valid: true,
        raw_weapon_id: 34_000_000,
        wep_type: crate::weapon_detect::WEP_TYPE_SEAL,
        is_unarmed: false,
        is_two_handed: false,
        arm_style_raw: 1,
        is_mounted: false,
        raw_job: PredictedJob::Scholar,
        ..RawWeaponSample::default()
    };
    assert!(matches_job(JobId::Scholar, seal));
    assert!(matches_job(
        JobId::Scholar,
        RawWeaponSample {
            arm_style_raw: 3,
            is_two_handed: true,
            ..seal
        }
    ));
    assert!(!matches_job(
        JobId::Scholar,
        RawWeaponSample {
            arm_style_raw: 2,
            ..seal
        }
    ));
    assert!(!matches_job(JobId::RedMage, seal));
}

#[test]
fn all_four_job_projection_slots_and_five_state_weapon_gating_stay_disjoint() {
    use crate::appearance::outfit::{asset_path, chaos_asset_path};
    use crate::weapon_detect::{
        WEP_TYPE_COLOSSAL_SWORD, WEP_TYPE_GREATSWORD, WEP_TYPE_KATANA, WEP_TYPE_SEAL,
        WEP_TYPE_THRUSTING_SWORD,
    };

    // Verify all 4 jobs' distinct virtual weapon + armor projection slots.
    assert_eq!(asset_path(JobId::Samurai, Part::Weapon), "parts:/wp_a_9550.partsbnd");
    assert_eq!(asset_path(JobId::Samurai, Part::Body), "parts:/bd_m_9360.partsbnd");
    assert_eq!(asset_path(JobId::RedMage, Part::Weapon), "parts:/wp_a_9250.partsbnd");
    assert_eq!(asset_path(JobId::RedMage, Part::Body), "parts:/bd_m_9378.partsbnd");
    assert_eq!(asset_path(JobId::Scholar, Part::Weapon), "parts:/wp_a_9330.partsbnd");
    assert_eq!(asset_path(JobId::DarkKnight, Part::Weapon), "parts:/wp_a_9450.partsbnd");
    for (male, sex) in [(true, "m"), (false, "f")] {
        assert_eq!(chaos_asset_path(male, Part::Head), format!("parts:/hd_{sex}_9370.partsbnd"));
        assert_eq!(chaos_asset_path(male, Part::Body), format!("parts:/bd_{sex}_9370.partsbnd"));
        assert_eq!(chaos_asset_path(male, Part::Hands), format!("parts:/am_{sex}_9370.partsbnd"));
        assert_eq!(chaos_asset_path(male, Part::Legs), format!("parts:/lg_{sex}_9370.partsbnd"));
    }

    // Colossal sword (wepType=7) & 2H-L Greatsword (arm_style=2) must never match any FFXIV job.
    let sample = |wep_type, arm_style_raw, raw_job| RawWeaponSample {
        valid: true,
        raw_weapon_id: 3_000_000,
        wep_type,
        arm_style_raw,
        is_unarmed: false,
        is_mounted: false,
        is_two_handed: arm_style_raw >= 2,
        raw_job,
        ..RawWeaponSample::default()
    };
    let colossal = sample(WEP_TYPE_COLOSSAL_SWORD, 1, PredictedJob::VanillaFallback);
    let left_2h_gs = sample(WEP_TYPE_GREATSWORD, 2, PredictedJob::VanillaFallback);
    for job in [JobId::Samurai, JobId::RedMage, JobId::Scholar, JobId::DarkKnight] {
        assert!(!matches_job(job, colossal));
        assert!(!matches_job(job, left_2h_gs));
    }

    // 1H & 2H-R Greatsword match DarkKnight exclusively; other 3 jobs remain isolated.
    let drk_1h = sample(WEP_TYPE_GREATSWORD, 1, PredictedJob::DarkKnight);
    let drk_2hr = sample(WEP_TYPE_GREATSWORD, 3, PredictedJob::DarkKnight);
    let sam = sample(WEP_TYPE_KATANA, 1, PredictedJob::Samurai);
    let rdm = sample(WEP_TYPE_THRUSTING_SWORD, 1, PredictedJob::RedMage);
    let sch = sample(WEP_TYPE_SEAL, 1, PredictedJob::Scholar);
    assert!(matches_job(JobId::DarkKnight, drk_1h) && matches_job(JobId::DarkKnight, drk_2hr));
    assert!(matches_job(JobId::Samurai, sam) && !matches_job(JobId::DarkKnight, sam));
    assert!(matches_job(JobId::RedMage, rdm) && !matches_job(JobId::DarkKnight, rdm));
    assert!(matches_job(JobId::Scholar, sch) && !matches_job(JobId::DarkKnight, sch));
}

#[test]
fn death_preserves_projection_and_respawn_replaces_owner_without_stale_writes() {
    use crate::overlay::resolve_seraphism_attire_for_sync;
    use crate::plugin::SeraphismAttire;

    let original = live(ProjectionScope::Outfit);
    let (installed, mut dead_frame) = installed(original);
    dead_frame.alive = false;

    // On death, Installed remains wanted without stripping back to vanilla.
    assert!(installed.still_wanted(0x102, dead_frame, true));

    // After reload rebuilds PlayerIns (new resources ptr), restoration emits zero writes.
    let mut respawned = live(ProjectionScope::Outfit);
    respawned.owner.player = 99;
    respawned.owner.resources = 100;
    assert!(!installed.still_wanted(0x102, respawned, true));
    assert_eq!(installed.restoration(respawned), [None; PART_COUNT]);

    // Scholar death drops only 20s timed Seraphism while keeping permanent/automatic standing attire.
    let timed_only = Some(SeraphismAttire {
        timed: true,
        permanent: false,
    });
    assert_eq!(
        resolve_seraphism_attire_for_sync(true, true, timed_only),
        Some(SeraphismAttire {
            timed: false,
            permanent: false,
        })
    );
    let perm_and_timed = Some(SeraphismAttire {
        timed: true,
        permanent: true,
    });
    assert_eq!(
        resolve_seraphism_attire_for_sync(true, true, perm_and_timed),
        Some(SeraphismAttire {
            timed: false,
            permanent: true,
        })
    );
    assert_eq!(resolve_seraphism_attire_for_sync(false, false, perm_and_timed), None);
}
