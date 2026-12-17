//! Short-lived animated props from a caster PAP. The companion stays on its own clock.
use super::mdl::{u16_le, u32_le};
use super::renderer::SkinnedDraw;
use super::{
    skin_palette, Companion3dStore, CompanionAssetSpec, CompanionModelBundle, ParsedPap,
    SkinnedModel,
};
use crate::avfx::tmb::{parse_tmb, ModelCue};
use glam::{Mat4, Vec3};
use std::sync::Arc;

pub(super) struct Attachment {
    cue: ModelCue,
    anim_start: u16,
    bundle: Arc<CompanionModelBundle>,
    pap: Arc<ParsedPap>,
    clip: usize,
}

impl Companion3dStore {
    fn load_attachment(&mut self, path: &str) -> Result<Option<Attachment>, String> {
        let Some(key) = path
            .strip_prefix("chara/action/")
            .and_then(|p| p.strip_suffix(".tmb"))
        else {
            return Ok(None);
        };
        let path = format!("chara/human/c0101/animation/a0001/bt_common/{key}.pap");
        let raw = self
            .ironworks
            .file::<Vec<u8>>(&path)
            .map_err(|e| format!("{path}: {e:?}"))?;
        // Only a single-clip caster PAP has an unambiguous clip/timeline pair here.
        if raw.get(..4) != Some(b"pap ") || u16_le(&raw, 8)? != 1 {
            return Ok(None);
        }
        let info = u32_le(&raw, 14)? as usize;
        let timeline = u32_le(&raw, 22)? as usize;
        let doc = parse_tmb(raw.get(timeline..).ok_or("invalid embedded TMLB offset")?)?;
        let (Some(cue), Some(anim_start)) = (doc.model_cue, doc.model_anim_start) else {
            return Ok(None);
        };
        // Only register a GPU slot for a confirmed model, body and material variant.
        if (cue.model, cue.body, cue.variant) != (1947, 1, 1) || cue.duration == 0 {
            return Ok(None);
        }
        let name = raw.get(info..info + 32).ok_or("invalid PAP clip name")?;
        let name = std::str::from_utf8(name.split(|&x| x == 0).next().unwrap_or_default())
            .map_err(|_| "invalid PAP clip")?;
        let suffix = name
            .strip_prefix("cbbm_")
            .ok_or("unrecognized caster clip")?;
        let wanted = format!("cbbw_{suffix}");
        let pap =
            self.ensure_pap("chara/weapon/w1947/animation/a0001/wp_common/resident/weapon.pap")?;
        let clip = pap
            .clips
            .iter()
            .position(|c| c.name == wanted)
            .ok_or_else(|| format!("no exact attachment clip {wanted}"))?;
        let bundle = self.load_model(
            SkinnedModel::WingProp,
            CompanionAssetSpec {
                mdl_path: "chara/weapon/w1947/obj/body/b0001/model/w1947b0001.mdl",
                mtrl_path: "chara/weapon/w1947/obj/body/b0001/material/v0001/mt_w1947b0001_a.mtrl",
                sklb_path: "chara/weapon/w1947/skeleton/base/b0001/skl_w1947b0001.sklb",
                eid_path: "",
            },
        )?;
        Ok(Some(Attachment {
            cue,
            anim_start,
            bundle,
            pap,
            clip,
        }))
    }

    pub(super) fn transition_draw(
        &mut self,
        path: &str,
        frame: f32,
        root: Mat4,
    ) -> Option<SkinnedDraw> {
        if self.transition.as_ref().is_none_or(|(key, _)| key != path) {
            let loaded = self.load_attachment(path).unwrap_or_else(|err| {
                crate::logging::log_warn(&format!("Skipping temporary model for {path}: {err}"));
                None
            });
            self.transition = Some((path.to_owned(), loaded));
        }
        let a = self.transition.as_ref()?.1.as_ref()?;
        let start = a.cue.start as f32;
        if !(start..start + a.cue.duration as f32).contains(&frame) || !root.is_finite() {
            return None;
        }
        let seconds = (frame - a.anim_start as f32).max(0.0) / 30.0;
        let skeleton = &a.bundle.skeleton;
        let pose = a.pap.clips[a.clip].sample_pose(skeleton, seconds, false);
        let mats = skeleton.compute_model_matrices(&pose);
        // The PAP already contains elevation. Follow the grounded player root only.
        let world = root * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        Some(SkinnedDraw {
            bundle: Arc::clone(&a.bundle),
            skin_world_mats: skin_palette(&a.bundle, world, &mats),
            alpha: 1.0,
        })
    }
}

#[cfg(test)]
#[path = "transition_tests.rs"]
mod tests;
