//! Stage 2 bindings. Release timeline rows come from the W12a CN SqPack audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseSlot {
    pub slot: i32,
    pub representative_action: u32,
    pub timeline: &'static str,
}

#[rustfmt::skip]
pub const RELEASE_SLOTS: &[ReleaseSlot] = &[
    ReleaseSlot { slot: 703001, representative_action: 25865, timeline: "8236:magic/swl_summon/mgc014" },
    ReleaseSlot { slot: 703002, representative_action: 16540, timeline: "7135:magic/swl_summon/mgc013" },
    ReleaseSlot { slot: 703005, representative_action: 163, timeline: "495:magic/swl_summon/fieryblast" },
    ReleaseSlot { slot: 703006, representative_action: 164, timeline: "496:magic/swl_summon/bio" },
    ReleaseSlot { slot: 703007, representative_action: 166, timeline: "595:ability/swl_summon/abl012" },
    ReleaseSlot { slot: 703008, representative_action: 167, timeline: "596:ability/swl_summon/abl013" },
    ReleaseSlot { slot: 703009, representative_action: 172, timeline: "517:magic/swl_summon/ruinla" },
    ReleaseSlot { slot: 703010, representative_action: 173, timeline: "518:magic/swl_summon/ressurection" },
    ReleaseSlot { slot: 703011, representative_action: 178, timeline: "509:magic/swl_summon/bioga" },
    ReleaseSlot { slot: 703012, representative_action: 181, timeline: "510:magic/swl_summon/plagueburst" },
    ReleaseSlot { slot: 703013, representative_action: 185, timeline: "515:magic/swl_summon/succor2" },
    ReleaseSlot { slot: 703014, representative_action: 186, timeline: "12774:magic/swl_summon/mgc051" },
    ReleaseSlot { slot: 703015, representative_action: 188, timeline: "5235:ability/swl_summon/abl053" },
    ReleaseSlot { slot: 703016, representative_action: 189, timeline: "440:ability/swl_summon/abl009" },
    ReleaseSlot { slot: 703017, representative_action: 190, timeline: "524:magic/swl_summon/swlcarel" },
    ReleaseSlot { slot: 703018, representative_action: 206, timeline: "2248:limitbreak/lbk_healer_lv1" },
    ReleaseSlot { slot: 703019, representative_action: 207, timeline: "2249:limitbreak/lbk_healer_lv2" },
    ReleaseSlot { slot: 703020, representative_action: 3583, timeline: "12775:ability/swl_summon/abl073" },
    ReleaseSlot { slot: 703021, representative_action: 3584, timeline: "3987:magic/swl_summon/mgc002" },
    ReleaseSlot { slot: 703022, representative_action: 3585, timeline: "5295:ability/swl_summon/abl054" },
    ReleaseSlot { slot: 703023, representative_action: 3586, timeline: "3990:ability/swl_summon/abl025" },
    ReleaseSlot { slot: 703024, representative_action: 3587, timeline: "3989:ability/swl_summon/abl024" },
    ReleaseSlot { slot: 703025, representative_action: 4247, timeline: "3942:limitbreak/lbk_scholar_lv3" },
    ReleaseSlot { slot: 703026, representative_action: 7434, timeline: "5255:ability/swl_summon/abl028" },
    ReleaseSlot { slot: 703027, representative_action: 7435, timeline: "5256:magic/swl_summon/mgc007" },
    ReleaseSlot { slot: 703028, representative_action: 7436, timeline: "5257:ability/swl_summon/abl030" },
    ReleaseSlot { slot: 703029, representative_action: 7437, timeline: "5258:ability/swl_summon/abl031" },
    ReleaseSlot { slot: 703030, representative_action: 7559, timeline: "5446:rol_common/rol029" },
    ReleaseSlot { slot: 703031, representative_action: 7561, timeline: "5448:rol_common/rol031" },
    ReleaseSlot { slot: 703032, representative_action: 7562, timeline: "5449:rol_common/rol032" },
    ReleaseSlot { slot: 703033, representative_action: 7568, timeline: "5455:rol_common/rol038" },
    ReleaseSlot { slot: 703034, representative_action: 7571, timeline: "5458:rol_common/rol041" },
    ReleaseSlot { slot: 703035, representative_action: 16511, timeline: "7091:magic/swl_summon/mgc010" },
    ReleaseSlot { slot: 703036, representative_action: 16539, timeline: "438:ability/swl_summon/abl007" },
    ReleaseSlot { slot: 703037, representative_action: 16541, timeline: "7130:magic/swl_summon/mgc011" },
    ReleaseSlot { slot: 703038, representative_action: 16542, timeline: "7136:ability/swl_summon/abl042" },
    ReleaseSlot { slot: 703039, representative_action: 16545, timeline: "7139:ability/swl_summon/abl043" },
    ReleaseSlot { slot: 703040, representative_action: 16546, timeline: "7144:ability/swl_summon/abl044" },
    ReleaseSlot { slot: 703041, representative_action: 17215, timeline: "189:normal/callpet_end" },
    ReleaseSlot { slot: 703042, representative_action: 25866, timeline: "8237:ability/swl_summon/abl046" },
    ReleaseSlot { slot: 703043, representative_action: 25867, timeline: "8238:ability/swl_summon/abl045" },
    ReleaseSlot { slot: 703044, representative_action: 25868, timeline: "5297:magic/swl_summon/mgc031" },
    ReleaseSlot { slot: 703045, representative_action: 37012, timeline: "11884:ability/swl_summon/abl062" },
    ReleaseSlot { slot: 703046, representative_action: 37013, timeline: "12776:magic/swl_summon/mgc052" },
    ReleaseSlot { slot: 703047, representative_action: 37014, timeline: "11886:magic/swl_summon/mgc035" },
    ReleaseSlot { slot: 703048, representative_action: 37015, timeline: "11887:magic/swl_summon/mgc036" },
    ReleaseSlot { slot: 703049, representative_action: 37016, timeline: "12777:magic/swl_summon/mgc053" },
];

pub fn release_slot(action_id: u32) -> Option<i32> {
    let representative = match action_id {
        17864 => 164,
        17865 => 178,
        17869 => 163,
        17870 => 172,
        16537 | 16538 | 16543 => 7437,
        17216 => 17215,
        37037 => 3586,
        _ => action_id,
    };
    RELEASE_SLOTS
        .iter()
        .find(|s| s.representative_action == representative)
        .map(|s| s.slot)
}

pub const NO_MOTION_RELEASE: (u32, &str) = (7869, "367:ability/no_mot_ability");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitBreakSlots {
    pub action_id: u32,
    pub start_slot: i32,
    pub loop_slot: i32,
    pub release_slot: i32,
    pub start_timeline: &'static str,
    pub loop_timeline: &'static str,
    pub release_tmb: &'static str,
}

pub const LB_HEALER_START: u32 = 703_058;
pub const LB_HEALER_LOOP: u32 = 703_059;
pub const LB_SCHOLAR_START: u32 = 703_060;
pub const LB_SCHOLAR_LOOP: u32 = 703_061;

// W12a locomotion slots 703051..703057 are occupied. LB1 and LB2 share the same native cast clips.
pub const LIMIT_BREAK_SLOTS: [LimitBreakSlots; 3] = [
    LimitBreakSlots {
        action_id: 206,
        start_slot: LB_HEALER_START as i32,
        loop_slot: LB_HEALER_LOOP as i32,
        release_slot: 703_018,
        start_timeline: "2236:limitbreak/lbk_healer_start",
        loop_timeline: "2237:limitbreak/lbk_healer_loop",
        release_tmb: "chara/action/limitbreak/lbk_healer_lv1.tmb",
    },
    LimitBreakSlots {
        action_id: 207,
        start_slot: LB_HEALER_START as i32,
        loop_slot: LB_HEALER_LOOP as i32,
        release_slot: 703_019,
        start_timeline: "2236:limitbreak/lbk_healer_start",
        loop_timeline: "2237:limitbreak/lbk_healer_loop",
        release_tmb: "chara/action/limitbreak/lbk_healer_lv2.tmb",
    },
    LimitBreakSlots {
        action_id: 4247,
        start_slot: LB_SCHOLAR_START as i32,
        loop_slot: LB_SCHOLAR_LOOP as i32,
        release_slot: 703_025,
        start_timeline: "3940:limitbreak/lbk_scholar_start",
        loop_timeline: "3941:limitbreak/lbk_scholar_loop",
        release_tmb: "chara/action/limitbreak/lbk_scholar_lv3.tmb",
    },
];

pub const ANGEL_FEATHERS_AVFX: [&str; 4] = [
    "vfx/limitbreak/lbk_scholar_lv3/eff/lbk_scholar_lv3c0f.avfx",
    "vfx/limitbreak/lbk_scholar_lv3/eff/lbk_scholar_lv3c1f.avfx",
    "vfx/limitbreak/lbk_scholar_lv3/eff/lbk_scholar_lv3c2f.avfx",
    "vfx/limitbreak/lbk_scholar_lv3/eff/lbk_scholar_lv3t0f.avfx",
];

pub fn limit_break_slots(action_id: u32) -> Option<&'static LimitBreakSlots> {
    LIMIT_BREAK_SLOTS
        .iter()
        .find(|slot| slot.action_id == action_id)
}

/// Havok event names expected from the Stage 2 behavior packer.
pub(crate) const fn packed_hkb_event(slot: i32) -> Option<&'static str> {
    match slot {
        703001 => Some("W_FfxivSch703001"),
        703002 => Some("W_FfxivSch703002"),
        703005 => Some("W_FfxivSch703005"),
        703006 => Some("W_FfxivSch703006"),
        703007 => Some("W_FfxivSch703007"),
        703008 => Some("W_FfxivSch703008"),
        703009 => Some("W_FfxivSch703009"),
        703010 => Some("W_FfxivSch703010"),
        703011 => Some("W_FfxivSch703011"),
        703012 => Some("W_FfxivSch703012"),
        703013 => Some("W_FfxivSch703013"),
        703014 => Some("W_FfxivSch703014"),
        703015 => Some("W_FfxivSch703015"),
        703016 => Some("W_FfxivSch703016"),
        703017 => Some("W_FfxivSch703017"),
        703018 => Some("W_FfxivSch703018"),
        703019 => Some("W_FfxivSch703019"),
        703020 => Some("W_FfxivSch703020"),
        703021 => Some("W_FfxivSch703021"),
        703022 => Some("W_FfxivSch703022"),
        703023 => Some("W_FfxivSch703023"),
        703024 => Some("W_FfxivSch703024"),
        703025 => Some("W_FfxivSch703025"),
        703026 => Some("W_FfxivSch703026"),
        703027 => Some("W_FfxivSch703027"),
        703028 => Some("W_FfxivSch703028"),
        703029 => Some("W_FfxivSch703029"),
        703030 => Some("W_FfxivSch703030"),
        703031 => Some("W_FfxivSch703031"),
        703032 => Some("W_FfxivSch703032"),
        703033 => Some("W_FfxivSch703033"),
        703034 => Some("W_FfxivSch703034"),
        703035 => Some("W_FfxivSch703035"),
        703036 => Some("W_FfxivSch703036"),
        703037 => Some("W_FfxivSch703037"),
        703038 => Some("W_FfxivSch703038"),
        703039 => Some("W_FfxivSch703039"),
        703040 => Some("W_FfxivSch703040"),
        703041 => Some("W_FfxivSch703041"),
        703042 => Some("W_FfxivSch703042"),
        703043 => Some("W_FfxivSch703043"),
        703044 => Some("W_FfxivSch703044"),
        703045 => Some("W_FfxivSch703045"),
        703046 => Some("W_FfxivSch703046"),
        703047 => Some("W_FfxivSch703047"),
        703048 => Some("W_FfxivSch703048"),
        703049 => Some("W_FfxivSch703049"),
        703058 => Some("W_FfxivSch703058"),
        703059 => Some("W_FfxivSch703059"),
        703060 => Some("W_FfxivSch703060"),
        703061 => Some("W_FfxivSch703061"),
        _ => None,
    }
}
