use super::*;
use crate::pipeline::{ordered_pap, sample};
use std::collections::HashSet;

#[test]
fn plan_has_unique_jobs_and_states() {
    let mut ids = HashSet::new();
    let mut events = HashSet::new();
    let mut jobs = [0; 4];
    for line in pipeline::PLAN.lines() {
        let cols: Vec<_> = line.split('\t').collect();
        assert_eq!(cols.len(), 7);
        let id = cols[0].parse::<usize>().unwrap();
        assert!(ids.insert(id));
        jobs[id / 1000 - 701] += 1;
        if cols[3].starts_with("pose") {
            assert_eq!(cols[6], "-")
        } else {
            assert!(events.insert(cols[6].split("beh=").nth(1).unwrap()))
        }
    }
    assert_eq!(jobs, [52, 71, 53 + 7, 46 + 7]);
    assert_eq!(events.len(), 208);
}

#[test]
fn client_scholar_idle_and_long_samurai_round_trip() {
    let Ok(root) = env::var("ERA_FFXIV_ROOT") else {
        return;
    };
    let iw = client(&root).unwrap();
    let sk = havok::parse_sklb(
        &read(
            &iw,
            "chara/human/c0101/skeleton/base/b0001/skl_c0101b0001.sklb",
        )
        .unwrap(),
    )
    .unwrap();
    for (file, index, count) in [
        ("bt_2bk_emp/resident/idle", 1, 71),
        ("bt_common/limitbreak/lbk_samurai_lv3", 0, 266),
    ] {
        let bytes = read(
            &iw,
            &format!("chara/human/c0101/animation/a0001/{file}.pap"),
        )
        .unwrap();
        let pap = ordered_pap(&bytes).unwrap();
        let clip = &pap.clips[index];
        assert_eq!(clip.num_frames, count);
        let input = sample(clip, &sk);
        let encoded = hkx::encode(&input, &clip.track_to_bone, &[], &[0; 24], "c0000").unwrap();
        let decoded = hkx::decode(&encoded).unwrap();
        assert_eq!(decoded.anim.num_frames, count);
        assert_eq!(decoded.anim.name, "c0000");
        assert_eq!(decoded.anim.track_to_bone, clip.track_to_bone);
        assert!(hkx::decode(&encoded[..encoded.len() - 1]).is_err());
        for (before, after) in input.iter().zip(sample(&decoded.anim, &sk)) {
            for (a, b) in before.iter().zip(after) {
                assert!((a.translation - b.translation).length() < 0.0004);
                assert!(compare::angle(a.rotation, b.rotation) < 0.2);
            }
        }
    }
}
