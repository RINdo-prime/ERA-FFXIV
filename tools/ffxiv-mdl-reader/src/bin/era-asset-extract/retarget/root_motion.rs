use super::Options;
use glam::DVec3;

pub(super) type Motion = (Vec<DVec3>, Vec<[f32; 4]>);

pub(super) fn build(raw: &[DVec3], options: &Options) -> Result<Motion, String> {
    let last = raw.len() - 1;
    if !options.rm_scale.is_finite() || !options.max_xz_excursion.is_finite() {
        return Err("Root motion settings must be finite".into());
    }
    if let Some((first, end, meters)) = options.synthetic_rm_z {
        if first >= end || end > last || !meters.is_finite() {
            return Err("Invalid cosine root motion window".into());
        }
    }
    if let Some(samples) = &options.authored_rm_z {
        if options.synthetic_rm_z.is_some()
            || options.root_motion
            || samples.len() != raw.len()
            || samples.iter().any(|v| !v.is_finite())
        {
            return Err("Authored root motion must be exclusive and match the frame count".into());
        }
    }

    let mut offsets = Vec::with_capacity(raw.len());
    let mut motion = Vec::with_capacity(raw.len());
    for (i, &current) in raw.iter().enumerate() {
        let mut displacement = DVec3::ZERO;
        let mut local = current;
        if options.root_motion {
            displacement = (current - raw[0]) * options.rm_scale;
            displacement.y = 0.0;
            local.x = 0.0;
            local.z = 0.0;
        } else {
            let drift = if options.in_place {
                raw[0].lerp(raw[last], i as f64 / last.max(1) as f64)
            } else {
                raw[0]
            };
            local -= DVec3::new(drift.x, 0.0, drift.z);
            if options.in_place {
                let limit = options.max_xz_excursion;
                let radius = local.x.hypot(local.z);
                let scale = if limit <= 0.0 {
                    0.0
                } else if radius > 1e-8 {
                    limit * (radius / limit).tanh() / radius
                } else {
                    1.0
                };
                local.x *= scale;
                local.z *= scale;
            }
        }
        if let Some((start, end, dz)) = options.synthetic_rm_z {
            let progress = (i.saturating_sub(start) as f64 / (end - start) as f64).min(1.0);
            displacement = DVec3::new(
                0.0,
                0.0,
                dz * (0.5 - 0.5 * (progress * std::f64::consts::PI).cos()),
            );
        }
        if let Some(samples) = &options.authored_rm_z {
            displacement.z = samples[i] as f64;
        }
        offsets.push(local);
        motion.push([displacement.x as f32, 0.0, displacement.z as f32, 0.0]);
    }
    Ok((offsets, motion))
}
