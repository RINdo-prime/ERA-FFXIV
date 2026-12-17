//! Compare reimported HKX slots, not the pose arrays used for encoding.
use crate::{havok::BoneTrs, hkx, pipeline, Result};
use glam::Quat;
use std::{fs, path::Path};
pub fn valid_transform(trs: &BoneTrs) -> bool {
    trs.translation.is_finite()
        && trs.rotation.is_finite()
        && trs.rotation.is_normalized()
        && trs.scale.is_finite()
}
pub fn angle(a: Quat, b: Quat) -> f64 {
    let a = a.as_dquat().normalize();
    let b = b.as_dquat().normalize();
    2. * a.dot(b).abs().min(1.).acos().to_degrees()
}
#[derive(Default)]
struct Peak(f64, String);
impl Peak {
    fn track(&mut self, value: f64, frame: usize, bone: &str) {
        if value > self.0 {
            self.0 = value;
            self.1 = format!("{bone}@{frame}")
        }
    }
}
pub fn verify(dir: &Path, actual: &Path, reference: &Path) -> Result<()> {
    let rig = pipeline::rig(dir)?;
    let mut failed = 0;
    let mut flagged = 0;
    let mut seam_mm = 0_f64;
    let mut seam_deg = 0_f64;
    let mut toe_delta = 0_f64;
    let mut knee_min = 180_f64;
    let mut total = 0;
    let mut maxima = [0_f64; 5];
    println!("slot\tframes\tlocal_mm\tlocal_t_bone\tlocal_deg\tlocal_r_bone\tmodel_mm\tmodel_t_bone\tmodel_deg\tmodel_r_bone\tmotion_abs\tstatus");
    for row in pipeline::PLAN.lines() {
        let slot = row.split('\t').next().unwrap();
        let get = |root: &Path| -> Result<hkx::Clip> {
            let path = root.join(format!("a000_{slot}.hkx"));
            hkx::decode(&fs::read(&path).map_err(|e| format!("{path:?}: {e}"))?)
                .map_err(|e| format!("{path:?}: {e}"))
        };
        let a = get(actual)?;
        let b = get(reference)?;
        if a.anim.num_frames != b.anim.num_frames
            || (a.anim.duration_sec - b.anim.duration_sec).abs() > 1e-5
            || a.tcrf != b.tcrf
            || a.anim.name != b.anim.name
            || a.anim.track_to_bone != b.anim.track_to_bone
            || a.motion.len() != b.motion.len()
        {
            eprintln!("{slot}: metadata mismatch {} vs {} frames, {} vs {} tracks, {} vs {} motion, TCRF equal={}",a.anim.num_frames,b.anim.num_frames,a.anim.track_to_bone.len(),b.anim.track_to_bone.len(),a.motion.len(),b.motion.len(),a.tcrf==b.tcrf);
            failed += 1;
            continue;
        }
        let motion = a
            .motion
            .iter()
            .flatten()
            .zip(b.motion.iter().flatten())
            .map(|(x, y)| (x - y).abs() as f64)
            .fold(0., f64::max);
        let (mut lp, mut lr, mut wp, mut wr) = (
            Peak::default(),
            Peak::default(),
            Peak::default(),
            Peak::default(),
        );
        let pose = row.contains("\tpose");
        let start = a.anim.sample_pose(&rig, 0., false);
        for frame in 0..a.anim.num_frames as usize {
            let time = frame as f32 / 30.;
            let x = a.anim.sample_pose(&rig, time, false);
            let y = b.anim.sample_pose(&rig, time, false);
            let xw = rig.compute_model_transforms(&x);
            let yw = rig.compute_model_transforms(&y);
            for &bone in &a.anim.track_to_bone {
                let i = bone as usize;
                let name = &rig.bone_names[i];
                if ![&x[i], &y[i], &xw[i], &yw[i]]
                    .into_iter()
                    .all(valid_transform)
                {
                    return Err(format!("{slot}: invalid transform {name}@{frame}"));
                }
                if pose {
                    if name.ends_with("_Calf") {
                        let q = x[i].rotation;
                        let knee = 2. * (q.y * q.w.signum()).atan2(q.w.abs()).to_degrees();
                        knee_min = knee_min.min(knee as f64);
                        if knee < 0. || q.x.abs().max(q.z.abs()) > 0.001 {
                            return Err(format!("{slot} knee hinge {name}@{frame}"));
                        }
                    }
                    if name.ends_with("_Toe0") {
                        toe_delta = toe_delta
                            .max((xw[i].translation.y - yw[i].translation.y).abs() as f64 * 1000.)
                    }
                    if frame + 1 == a.anim.num_frames as usize
                        && !matches!(
                            name.as_str(),
                            "Master" | "RootPos" | "RootRotY" | "RootRotXZ"
                        )
                    {
                        seam_mm = seam_mm
                            .max((x[i].translation - start[i].translation).length() as f64 * 1000.);
                        seam_deg = seam_deg.max(angle(x[i].rotation, start[i].rotation));
                    }
                }
                lp.track(
                    (x[i].translation - y[i].translation).length() as f64 * 1000.,
                    frame,
                    name,
                );
                lr.track(angle(x[i].rotation, y[i].rotation), frame, name);
                wp.track(
                    (xw[i].translation - yw[i].translation).length() as f64 * 1000.,
                    frame,
                    name,
                );
                wr.track(angle(xw[i].rotation, yw[i].rotation), frame, name);
            }
            total += 1;
        }
        for (peak, x) in maxima.iter_mut().zip([lp.0, lr.0, wp.0, wr.0, motion]) {
            *peak = peak.max(x)
        }
        // Keep the early, stricter screening result visible. The two codecs
        // solve weapon anchors in different decoded parent frames (W09a/W12a).
        let screen = lp.0 <= 2. && lr.0 <= 0.5;
        if !screen {
            flagged += 1
        }
        let ok = lp.0 <= if pose { 0.4 } else { 4. }
            && lr.0 <= if pose { 1. } else { 0.5 }
            && wp.0 <= 6.
            && wr.0 <= 1.
            && motion <= 1e-5;
        if !ok {
            failed += 1
        }
        println!(
            "{slot}\t{}\t{:.5}\t{}\t{:.5}\t{}\t{:.5}\t{}\t{:.5}\t{}\t{motion:.7}\t{}",
            a.anim.num_frames,
            lp.0,
            lp.1,
            lr.0,
            lr.1,
            wp.0,
            wp.1,
            wr.0,
            wr.1,
            if !ok {
                "FAIL"
            } else if screen {
                "PASS"
            } else {
                "REVIEW"
            }
        );
    }
    eprintln!("{}/236 matched, {total} frames, peak local {:.5} mm / {:.5} deg, model {:.5} mm / {:.5} deg, motion {:.7}",236-failed,maxima[0],maxima[1],maxima[2],maxima[3],maxima[4]);
    eprintln!("{flagged} outside 2mm/0.5deg screen; pose seam {seam_mm:.5} mm / {seam_deg:.5} deg, toe Y delta {toe_delta:.5} mm, minimum knee {knee_min:.4} deg");
    if seam_mm > 0.4 || seam_deg > 0.1 || toe_delta > 6. {
        return Err("pose contact or loop drift".into());
    }
    if failed != 0 {
        return Err(format!("{failed} clips outside tolerance"));
    }
    Ok(())
}
