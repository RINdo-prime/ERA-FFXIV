use std::time::Instant;

use er_ffxiv_core::combat::party::TankDefense;
use er_ffxiv_core::combat::tank::{
    DarkKnightHudSnapshot, DarkKnightStatusSnapshot, LivingDeadPhase,
};
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::combat::{combat_pacing, party, tank};

use super::DarkKnightPlugin;

// CN 7.0 Status.exd row and icon IDs, read directly from the W13a SqPack version.
const DARKSIDE: (u32, u32) = (751, 213106);
const DARK_ARTS: (u32, u32) = (752, 213107);
const GRIT: (u32, u32) = (743, 213108);
const DELIRIUM: (u32, u32) = (3836, 217147);
const BLOOD_WEAPON: (u32, u32) = (742, 217926);
const DISESTEEM: (u32, u32) = (3837, 213126);
const SALTED_EARTH: (u32, u32) = (749, 213104);
const LIVING_DEAD: (u32, u32) = (810, 213115);
const WALKING_DEAD: (u32, u32) = (811, 213116);
const UNDEAD_REBIRTH: (u32, u32) = (3255, 213124);
const BLACKEST_NIGHT: (u32, u32) = (1178, 213118);
const VIGIL_HEAL: (u32, u32) = (3902, 213127);
const REPRISAL: (u32, u32) = (1193, 213901);
const ARMS_LENGTH: (u32, u32) = (1209, 213915);
const SLOW: (u32, u32) = (9, 215009);
const STUN: (u32, u32) = (2, 215004);

const DEFENSES: &[(TankDefense, (u32, u32))] = &[
    (TankDefense::Oblation, (2682, 213123)),
    (TankDefense::DarkMissionary, (1894, 213122)),
    (TankDefense::ShadowWall, (747, 213113)),
    (TankDefense::ShadowedVigil, (3835, 213125)),
    (TankDefense::DarkMind, (746, 213114)),
    (TankDefense::Rampart, (1191, 213911)),
];

pub(super) const LB_STATUS: [(u32, u32); 3] = [(194, 216306), (195, 216306), (864, 216306)];

pub(super) fn icons() -> Vec<(er_ffxiv_core::ffxiv_assets::HudSprite, u32)> {
    [
        DARKSIDE,
        DARK_ARTS,
        GRIT,
        DELIRIUM,
        BLOOD_WEAPON,
        DISESTEEM,
        SALTED_EARTH,
        LIVING_DEAD,
        WALKING_DEAD,
        UNDEAD_REBIRTH,
        BLACKEST_NIGHT,
        VIGIL_HEAL,
        REPRISAL,
        ARMS_LENGTH,
        SLOW,
        STUN,
    ]
    .into_iter()
    .chain(DEFENSES.iter().map(|&(_, id)| id))
    .chain(LB_STATUS)
    .map(|(id, icon)| (er_ffxiv_core::ffxiv_assets::HudSprite::Custom(id), icon))
    .collect()
}

fn push_status(
    list: &mut Vec<DarkKnightStatusSnapshot>,
    id: (u32, u32),
    remaining_secs: Option<f32>,
    stacks: u8,
) {
    if remaining_secs.is_none_or(|time| time > 0.0) {
        list.push(DarkKnightStatusSnapshot {
            status_id: id.0,
            icon_id: id.1,
            remaining_secs,
            stacks,
        });
    }
}

impl DarkKnightPlugin {
    pub fn hud_snapshot(&self, target: TargetHandleKey) -> DarkKnightHudSnapshot {
        let now = Instant::now();
        let mut snapshot = DarkKnightHudSnapshot {
            darkside_remaining_ms: self.state.darkside_remaining(),
            dark_arts_active: self.has_dark_arts(),
            living_shadow_remaining_ms: self.state.shadow_remaining(),
            blood: self.state.blood,
            grit_active: self.state.grit,
            preset_mode: self.settings().0,
            player_buffs: Vec::new(),
            target_debuffs: Vec::new(),
        };
        let buffs = &mut snapshot.player_buffs;
        push_status(
            buffs,
            DARKSIDE,
            Some(snapshot.darkside_remaining_ms as f32 / 1000.0),
            0,
        );
        if snapshot.grit_active {
            push_status(buffs, GRIT, None, 0);
        }
        if snapshot.dark_arts_active {
            push_status(buffs, DARK_ARTS, None, 0);
        }
        for (id, (stacks, ms)) in [
            (DELIRIUM, self.state.delirium()),
            (BLOOD_WEAPON, self.state.blood_weapon()),
        ] {
            if stacks > 0 {
                push_status(buffs, id, Some(ms as f32 / 1000.0), stacks);
            }
        }
        push_status(
            buffs,
            DISESTEEM,
            Some(self.state.disesteem_remaining() as f32 / 1000.0),
            0,
        );
        push_status(
            buffs,
            SALTED_EARTH,
            Some(self.state.field_remaining() as f32 / 1000.0),
            0,
        );
        if self.live {
            self.append_native_buffs(buffs, now);
            push_status(
                &mut snapshot.target_debuffs,
                REPRISAL,
                Some(combat_pacing::enemy_debuff_remaining(target, "雪仇")),
                0,
            );
            let (slow, stun) = tank::enemy_control_remaining(target, now);
            push_status(&mut snapshot.target_debuffs, SLOW, Some(slow), 0);
            push_status(&mut snapshot.target_debuffs, STUN, Some(stun), 0);
        }
        snapshot
    }

    fn append_native_buffs(&self, buffs: &mut Vec<DarkKnightStatusSnapshot>, now: Instant) {
        if let Some((phase, time)) = tank::living_dead_status(now) {
            let id = match phase {
                LivingDeadPhase::LivingDead => LIVING_DEAD,
                LivingDeadPhase::WalkingDead => WALKING_DEAD,
                LivingDeadPhase::UndeadRebirth => UNDEAD_REBIRTH,
            };
            push_status(buffs, id, Some(time.as_secs_f32()), 0);
        }
        push_status(
            buffs,
            ARMS_LENGTH,
            Some(tank::arms_length_remaining(now)),
            0,
        );
        if let Some(player) = party::party_snapshot()[0] {
            push_status(
                buffs,
                BLACKEST_NIGHT,
                Some(party::blackest_night_remaining(player.target, now)),
                0,
            );
            push_status(
                buffs,
                VIGIL_HEAL,
                Some(party::vigil_heal_remaining(player.target, now)),
                0,
            );
            for &(kind, id) in DEFENSES {
                push_status(
                    buffs,
                    id,
                    Some(party::tank_defense_remaining(player.target, kind, now)),
                    0,
                );
            }
            if let Some(tier) = self.lb_released_tier {
                push_status(
                    buffs,
                    LB_STATUS[usize::from(tier - 1)],
                    Some(party::tank_defense_remaining(
                        player.target,
                        TankDefense::LimitBreak,
                        now,
                    )),
                    0,
                );
            }
        }
    }
}
