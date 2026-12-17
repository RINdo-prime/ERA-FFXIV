use er_ffxiv_core::combat::party::PARTY_SIZE;
use er_ffxiv_core::companion::{
    CompanionAnimation, CompanionAnimationPhase as Phase, CompanionModel, CompanionVfxAnchor,
    CompanionVfxCast, CompanionVfxEvent,
};

pub(super) const UNION_AVFX: &str = "vfx/channeling/eff/chn_m7001sp10h.avfx";
pub(super) const SERAPHISM_LOOP: &str = "vfx/common/eff/mgc_swl035_stlp01x.avfx";
pub(super) const SERAPHISM_OFF: &str = "vfx/common/eff/mgc_swl035_off01x.avfx";

pub(super) fn ambient(model: CompanionModel) -> &'static str {
    match model {
        CompanionModel::Eos => "chara/monster/m7001/obj/body/b0001/vfx/eff/vm0001.avfx",
        CompanionModel::Selene => "chara/monster/m7001/obj/body/b0002/vfx/eff/vm0001.avfx",
        CompanionModel::Seraph => "chara/monster/m7105/obj/body/b0001/vfx/eff/vm0001.avfx",
        CompanionModel::Fray => "chara/equipment/e9174/vfx/eff/ve0001.avfx",
    }
}

pub(super) fn resident_clip(model: CompanionModel, phase: Phase) -> CompanionAnimation {
    let seraph = model == CompanionModel::Seraph;
    let pap_path = if seraph {
        "chara/monster/m7105/animation/a0001/bt_common/resident/monster.pap"
    } else {
        "chara/monster/m7001/animation/a0001/bt_common/resident/monster.pap"
    };
    // Summoning uses the native idle motion under the summon timeline.
    let (clip_index, clip_name, duration_sec) = match phase {
        Phase::Dismissing => (4, "cbbm_ft_ded_3", 4.0),
        Phase::Moving => (
            if seraph { 0 } else { 1 },
            "cbbm_02f_lp0",
            if seraph { 3.5 } else { 2.0 },
        ),
        _ => (5, "cbbm_id0", if seraph { 3.5 } else { 2.0 }),
    };
    CompanionAnimation {
        phase,
        pap_path,
        clip_index,
        clip_name,
        duration_sec,
        looping: matches!(phase, Phase::Idle | Phase::Moving),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Media {
    release_tmb: &'static str,
    hit_tmb: Option<&'static str>,
    avfx_paths: &'static [&'static str],
    scd_paths: &'static [&'static str],
}

impl Media {
    pub(super) fn event(
        self,
        action_id: u32,
        source: CompanionVfxAnchor,
        targets: [Option<CompanionVfxAnchor>; PARTY_SIZE],
    ) -> CompanionVfxEvent {
        CompanionVfxEvent::Cast(CompanionVfxCast {
            action_id,
            source,
            targets,
            release_tmb: self.release_tmb,
            hit_tmb: self.hit_tmb,
            avfx_paths: self.avfx_paths,
            scd_paths: self.scd_paths,
        })
    }
}

pub(super) struct PetSkill {
    pub animation: CompanionAnimation,
    pub range: f32,
    pub label: &'static str,
    pub media: Media,
}

fn pet_skill(
    pap_path: &'static str,
    clip_name: &'static str,
    frames: u16,
    range: f32,
    label: &'static str,
    media: Media,
) -> PetSkill {
    PetSkill {
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path,
            clip_index: 0,
            clip_name,
            duration_sec: f32::from(frames) / 30.0,
            looping: false,
        },
        range,
        label,
        media,
    }
}

// Primary release and target timelines from the CN SqPack audit. Common generic hit
// TMBs are omitted when the primary timeline already owns the authored hit effect.
pub(super) fn pet_skill_for(action: u32) -> PetSkill {
    match action {
        802 | 806 => pet_skill(
            "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp001.pap",
            "cbbm_sp01",
            70,
            40.0,
            if action == 802 {
                "仙光的拥抱"
            } else {
                "月光的拥抱"
            },
            Media {
                release_tmb: "chara/action/mon_sp/m7001/mon_sp001.tmb",
                hit_tmb: None,
                avfx_paths: &[
                    "vfx/common/eff/smsa_shoot1s.avfx",
                    "vfx/monster/m7001/eff/m7001sp_01t0h.avfx",
                ],
                scd_paths: &["sound/vfx/monster/SE_Vfx_Monster_Picsiee_Iyashi_t.scd"],
            },
        ),
        803 => pet_skill(
            "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp012.pap",
            "cbbm_sp02",
            70,
            20.0,
            "仙光的低语",
            Media {
                release_tmb: "chara/action/mon_sp/m7001/mon_sp012.tmb",
                hit_tmb: Some("chara/action/mon_sp/m7001/mon_sp002_hit.tmb"),
                avfx_paths: &[
                    "vfx/common/eff/smsa_shoot1s.avfx",
                    "vfx/monster/m7001/eff/m7001sp_12c0x.avfx",
                    "vfx/monster/m7001/eff/m7001sp_02t1t.avfx",
                ],
                scd_paths: &[
                    "sound/vfx/monster10/SE_Vfx_Monster_m7001_sp12.scd",
                    "sound/vfx/monster/SE_Vfx_Monster_Picsiee_Sasayaki_t.scd",
                ],
            },
        ),
        805 => pet_skill(
            "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp004.pap",
            "cbbm_sp03",
            70,
            30.0,
            "异想的幻光",
            Media {
                release_tmb: "chara/action/mon_sp/m7001/mon_sp004.tmb",
                hit_tmb: Some("chara/action/mon_sp/m7001/mon_sp004_hit.tmb"),
                avfx_paths: &[
                    "vfx/common/eff/smsa_shoot1s.avfx",
                    "vfx/monster/m7001/eff/m7001sp_04c0f.avfx",
                    "vfx/monster/m7001/eff/m7001sp04t0g.avfx",
                ],
                scd_paths: &[
                    "sound/vfx/monster/SE_Vfx_Monster_Picsiee_Feiilumination_c.scd",
                    "sound/vfx/monster/SE_Vfx_Monster_Picsiee_Feiilumination_t.scd",
                ],
            },
        ),
        7438 => pet_skill(
            "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp010.pap",
            "cbbm_sp05",
            70,
            30.0,
            "异想的融光",
            Media {
                release_tmb: "chara/action/mon_sp/m7001/mon_sp010.tmb",
                hit_tmb: None,
                avfx_paths: &["vfx/monster/m7001/eff/m7001sp_10c0h.avfx"],
                scd_paths: &["sound/vfx/monster5/SE_Vfx_Monster_Picsiee_FairyChHeal_c.scd"],
            },
        ),
        16544 => pet_skill(
            "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp013.pap",
            "cbbm_sp05",
            70,
            20.0,
            "异想的祥光",
            Media {
                release_tmb: "chara/action/mon_sp/m7001/mon_sp013.tmb",
                hit_tmb: Some("chara/action/mon_sp/m7001/mon_sp011_hit.tmb"),
                avfx_paths: &[
                    "vfx/common/eff/smsa_shoot1s.avfx",
                    "vfx/monster/m7001/eff/m7001sp_13c0x.avfx",
                    "vfx/monster/m7001/eff/m7001sp_11t0h.avfx",
                ],
                scd_paths: &[
                    "sound/vfx/monster10/SE_Vfx_Monster_m7001_sp13.scd",
                    "sound/vfx/monster7/SE_Vfx_Monster_Picsiee_AetherPBAEHeal_t.scd",
                ],
            },
        ),
        16547 => pet_skill(
            "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp006.pap",
            "cbbm_sp02",
            96,
            30.0,
            "慰藉",
            Media {
                release_tmb: "chara/action/mon_sp/m7105/mon_sp006.tmb",
                hit_tmb: Some("chara/action/mon_sp/m7105/mon_sp002_hit.tmb"),
                avfx_paths: &[
                    "vfx/common/eff/cmma_shoot1c.avfx",
                    "vfx/monster/m7105/eff/m7105sp006c0g.avfx",
                    "vfx/monster/m7105/eff/m7105sp_02t0h.avfx",
                ],
                scd_paths: &[
                    "sound/vfx/monster8/SE_Vfx_Monster_m7105_sp06.scd",
                    "sound/vfx/monster7/SE_Vfx_Monster_BigPicsiee_RangeHeal_st.scd",
                ],
            },
        ),
        16548 => pet_skill(
            "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp004.pap",
            "cbbm_sp01",
            75,
            40.0,
            "炽天的幕帘",
            Media {
                release_tmb: "chara/action/mon_sp/m7105/mon_sp004.tmb",
                hit_tmb: None,
                avfx_paths: &[
                    "vfx/common/eff/smsa_shoot1s.avfx",
                    "vfx/monster/m7105/eff/m7105sp_04t0h.avfx",
                ],
                scd_paths: &["sound/vfx/monster7/SE_Vfx_Monster_BigPicsiee_TantaiBarrier_mt.scd"],
            },
        ),
        16550 => pet_skill(
            "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp007.pap",
            "cbbm_sp01",
            75,
            20.0,
            "天使的低语",
            Media {
                release_tmb: "chara/action/mon_sp/m7105/mon_sp007.tmb",
                hit_tmb: Some("chara/action/mon_sp/m7105/mon_sp003_hit.tmb"),
                avfx_paths: &[
                    "vfx/common/eff/smsa_shoot1s.avfx",
                    "vfx/monster/m7105/eff/m7105sp_07c0x.avfx",
                    "vfx/monster/m7105/eff/m7105sp_03t0h.avfx",
                ],
                scd_paths: &[
                    "sound/vfx/monster10/SE_Vfx_Monster_m7105_sp07.scd",
                    "sound/vfx/monster7/SE_Vfx_Monster_BigPicsiee_Sasayaki_st.scd",
                ],
            },
        ),
        16551 => pet_skill(
            "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp001.pap",
            "cbbm_sp01",
            75,
            30.0,
            "炽天的幻光",
            Media {
                release_tmb: "chara/action/mon_sp/m7105/mon_sp001.tmb",
                hit_tmb: Some("chara/action/mon_sp/m7105/mon_sp001_hit.tmb"),
                avfx_paths: &[
                    "vfx/common/eff/smsa_shoot1s.avfx",
                    "vfx/monster/m7105/eff/m7105sp_01c0h.avfx",
                    "vfx/monster/m7105/eff/m7105sp_01t0h.avfx",
                ],
                scd_paths: &[
                    "sound/vfx/monster7/SE_Vfx_Monster_BigPicsiee_Feiilumi_c.scd",
                    "sound/vfx/monster7/SE_Vfx_Monster_BigPicsiee_Feiilumi_st.scd",
                ],
            },
        ),
        _ => unreachable!("unknown Scholar companion action {action}"),
    }
}

pub(super) fn player_media(action: u32) -> Media {
    match action {
        17215 | 17216 => Media {
            release_tmb: "chara/action/normal/callpet_end.tmb",
            hit_tmb: None,
            avfx_paths: &["vfx/common/eff/cmpt_shoot0t.avfx"],
            scd_paths: &[
                "sound/vfx/magic/SE_Vfx_Magic_SummonPet_Eisyo_c.scd",
                "sound/vfx/magic/SE_Vfx_Magic_SummonPet_Hatsudo_c.scd",
            ],
        },
        16545 => Media {
            release_tmb: "chara/action/ability/swl_summon/abl043.tmb",
            hit_tmb: None,
            avfx_paths: &[
                "vfx/action/ab_swl_abl043/eff/ab_swl043c0h.avfx",
                "vfx/action/ab_swl_abl043/eff/ab_swl043c1h.avfx",
                "vfx/common/eff/cmab_shoot1c.avfx",
            ],
            scd_paths: &["sound/vfx/ability/SE_VFX_Abi_Sch_SmnFairy_c.scd"],
        },
        3587 => Media {
            release_tmb: "chara/action/ability/swl_summon/abl024.tmb",
            hit_tmb: None,
            avfx_paths: &[
                "vfx/action/ab_swl_abl024/eff/ab_swl024c0t.avfx",
                "vfx/action/ab_swl_abl024/eff/ab_swl024c1t.avfx",
                "vfx/action/ab_swl_abl024/eff/ab_swl024t0t.avfx",
                "vfx/common/eff/cmab_shoot1c.avfx",
            ],
            scd_paths: &["sound/vfx/ability/SE_VFX_Abi_Sch_PetSacrifice_c.scd"],
        },
        37014 => Media {
            release_tmb: "chara/action/magic/swl_summon/mgc035.tmb",
            hit_tmb: None,
            avfx_paths: &[
                "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c0x.avfx",
                "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c1x.avfx",
                "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c2x.avfx",
                "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c3x.avfx",
                "vfx/common/eff/cmab_shoot1c.avfx",
            ],
            scd_paths: &["sound/vfx/magic/SE_Vfx_Magic_Sch_mgc35_c.scd"],
        },
        _ => unreachable!("unknown Scholar companion transition {action}"),
    }
}
