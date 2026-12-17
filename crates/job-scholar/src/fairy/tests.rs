use std::time::Duration;

use er_ffxiv_core::combat::damage_bridge::PartyEffect;
use er_ffxiv_core::combat::shield_pool::ShieldKind;
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::plugin::{JobPlugin, SeraphismAttire};

use crate::state::ScholarState;

use super::*;

pub(in crate::fairy) struct Harness {
    pub state: ScholarState,
    pub frame: FairyFrame,
    pub healing: Vec<PartyHealRequest>,
    pub appearance: FairyForm,
}

fn member(slot: u32, hp: i32, position: Vec3) -> PartyMemberSnapshot {
    PartyMemberSnapshot {
        target: PartyTarget::new(
            TargetHandleKey {
                selector_raw: 0x1010_0000 + slot,
                block_id_raw: 100,
            },
            u64::from(slot),
        ),
        is_player: slot == 0,
        hp,
        max_hp: 10_000,
        position,
        shield: Default::default(),
        galvanize_remaining_secs: 0.0,
        catalyze_remaining_secs: 0.0,
        healing_received_remaining_secs: 0.0,
        excogitation_remaining_secs: 0.0,
        mitigation_remaining_secs: 0.0,
        movement_remaining_secs: 0.0,
        seraphic_remaining_secs: 0.0,
        blackest_night_remaining_secs: 0.0,
        oblation_remaining_secs: 0.0,
        dark_missionary_remaining_secs: 0.0,
        healing_ward: None,
    }
}

impl Harness {
    fn new() -> Self {
        Self {
            state: ScholarState::default(),
            frame: FairyFrame {
                clock: 0.0,
                now: Instant::now(),
                forward: Vec3::Z,
                origin: Vec3::ZERO,
                preset: ScholarPreset::SoloTactician,
                selected: None,
                members: [
                    Some(member(0, 10_000, Vec3::ZERO)),
                    Some(member(1, 10_000, Vec3::X * 3.0)),
                    Some(member(2, 0, Vec3::X * 4.0)),
                    None,
                    None,
                ],
            },
            healing: Vec::new(),
            appearance: FairyForm::Eos,
        }
    }

    fn cast(&mut self, slot: u32) -> bool {
        let Some(prepared) = self
            .state
            .action(slot)
            .and_then(|skill| self.state.prepare(skill))
        else {
            return false;
        };
        let target = if prepared.skill.id == 7437 {
            let Some(target) = self.state.fairy.union_target(&self.frame) else {
                return false;
            };
            Some(target)
        } else {
            None
        };
        self.state.start(prepared);
        self.state.release(prepared);
        self.state.fairy.release(
            prepared.skill.id,
            self.appearance,
            &self.frame,
            target,
            &mut |heal| self.healing.push(heal),
        );
        true
    }

    fn tick(&mut self, dt: f32) {
        self.state.advance(dt, true);
        self.frame.clock = self.state.clock;
        self.frame.now += Duration::from_secs_f32(dt);
        self.state.fairy.set_appearance(self.appearance);
        self.state
            .fairy
            .tick(&self.frame, dt, &mut self.state.gauge, &mut |heal| {
                self.healing.push(heal);
            });
    }

    fn events(&mut self) -> Vec<CompanionVfxEvent> {
        self.state.fairy.take_events()
    }

    fn last_cast(&mut self) -> er_ffxiv_core::companion::CompanionVfxCast {
        self.events()
            .into_iter()
            .rev()
            .find_map(|event| {
                if let CompanionVfxEvent::Cast(cast) = event {
                    Some(cast)
                } else {
                    None
                }
            })
            .unwrap()
    }
}

#[test]
fn auto_embrace_smart_heals_below_99_percent_every_three_seconds() {
    let mut h = Harness::new();
    h.frame.members[0].as_mut().unwrap().hp = 9_900;
    h.frame.members[1].as_mut().unwrap().hp = 9_890;
    assert!(!h.cast(16537));
    assert!(h.cast(17215));
    assert_eq!(h.last_cast().action_id, 17215);
    h.tick(0.49);
    assert!(h.healing.is_empty());
    h.tick(0.02);
    let cast = h.last_cast();
    assert_eq!(cast.action_id, 802);
    assert!(matches!(cast.source, CompanionVfxAnchor::Companion(render)
        if render.animation.clip_name == "cbbm_sp01" && render.scale == 1.0));
    assert_eq!(h.healing[0].target, h.frame.members[1].unwrap().target);
    assert!(matches!(
        h.healing[0].effect,
        PartyEffect::Heal { flat_hp: 180, .. }
    ));
    h.appearance = FairyForm::Selene;
    h.tick(2.99);
    assert_eq!(h.healing.len(), 1);
    assert_eq!(
        h.state.fairy.render().unwrap().model,
        CompanionModel::Selene
    );
    h.tick(0.02);
    assert_eq!(h.last_cast().action_id, 806);
    assert_eq!(h.healing.len(), 2);
    h.frame.members[1].as_mut().unwrap().hp = 9_900;
    h.tick(3.0);
    assert_eq!(h.healing.len(), 2);
}

#[test]
fn companion_motion_follows_with_inertia_and_snaps_on_teleport() {
    let mut h = Harness::new();
    h.cast(17215);
    assert_eq!(
        h.state.fairy.render().unwrap().animation.phase,
        Phase::Summoning
    );
    h.tick(1.0);
    let idle = h.state.fairy.render().unwrap();
    h.frame.origin = Vec3::X * 6.0;
    h.tick(0.1);
    let moving = h.state.fairy.render().unwrap();
    assert!(moving.position.x > idle.position.x && moving.position.x < idle.position.x + 3.0);
    assert_eq!(moving.animation.clip_name, "cbbm_02f_lp0");
    h.frame.origin = Vec3::X * 80.0;
    h.frame.forward = Vec3::X;
    h.tick(0.1);
    let snapped = h.state.fairy.render().unwrap();
    assert!(snapped.position.distance(h.frame.origin) < 2.5);
    assert_eq!(snapped.animation.clip_name, "cbbm_id0");
    assert!((snapped.orientation * Vec3::Z - Vec3::X).length() < 1e-5);
}

#[test]
fn queued_fairy_orders_apply_exact_hot_ward_and_aoe_heal_to_living_party() {
    let mut h = Harness::new();
    h.cast(17215);
    assert!(h.cast(16537));
    assert!(h.cast(16538));
    assert!(h.cast(16543));
    h.tick(0.5);
    assert_eq!(h.last_cast().action_id, 803);
    let player = h.frame.members[0].unwrap().target;
    assert_eq!(
        h.state
            .fairy
            .buffs(player, h.frame.clock)
            .next()
            .unwrap()
            .status_id,
        315
    );
    h.tick(2.5);
    assert_eq!(h.last_cast().action_id, 805);
    assert_eq!(h.healing.len(), 2);
    assert!(h.healing.iter().all(|r| matches!(
        r.effect, PartyEffect::HealingWard(w) if w.status_id == 317
            && w.healing_magic_multiplier == 1.10 && w.magic_damage_multiplier == 0.95
            && w.expires == h.frame.now + Duration::from_secs(20)
    )));
    h.tick(2.5);
    assert_eq!(h.last_cast().action_id, 16544);
    assert_eq!(
        h.healing
            .iter()
            .filter(|r| matches!(r.effect, PartyEffect::Heal { flat_hp: 300, .. }))
            .count(),
        2
    );
    h.tick(16.25);
    assert_eq!(
        h.healing
            .iter()
            .filter(|r| matches!(r.effect, PartyEffect::Heal { flat_hp: 80, .. }))
            .count(),
        14
    );
    assert!(h.state.fairy.buffs(player, h.frame.clock).next().is_none());
}

#[test]
fn seraph_has_two_consolations_veil_and_a_twenty_two_second_window() {
    let mut h = Harness::new();
    h.appearance = FairyForm::Selene;
    h.cast(17215);
    assert!(h.cast(16545));
    assert_eq!(h.state.fairy.render().unwrap().scale, 1.25);
    assert_eq!(h.state.gauge(h.frame.preset).seraph_remaining_ms, 22_000);
    assert_eq!(h.state.action(16545).unwrap().id, 16546);
    assert!(!h.cast(16543));
    assert!(!h.cast(3587));
    h.frame.members[0].as_mut().unwrap().hp -= 700;
    h.tick(0.5);
    assert_eq!(h.last_cast().action_id, 16548);
    assert!(matches!(
        h.healing[0].effect,
        PartyEffect::BarrierHeal {
            flat_hp: 180,
            kind: ShieldKind::Seraphic,
            ..
        }
    ));
    assert!(h.cast(16545));
    assert!(h.cast(16545));
    assert_eq!(h.state.fairy.charges(), 0);
    assert!(!h.cast(16545));
    h.tick(2.5);
    assert_eq!(h.last_cast().action_id, 16547);
    h.tick(3.25);
    assert_eq!(h.last_cast().action_id, 16547);
    assert_eq!(
        h.healing
            .iter()
            .filter(|r| matches!(
                r.effect,
                PartyEffect::BarrierHeal {
                    flat_hp: 250,
                    kind: ShieldKind::Seraphic,
                    ..
                }
            ))
            .count(),
        4
    );
    assert!(h.cast(16537));
    assert!(h.cast(16538));
    h.tick(3.25);
    assert_eq!(h.last_cast().action_id, 16550);
    h.tick(2.5);
    assert_eq!(h.last_cast().action_id, 16551);
    h.tick(9.75);
    assert_eq!(h.state.gauge(h.frame.preset).seraph_remaining_ms, 250);
    h.tick(0.25);
    assert_eq!(h.state.gauge(h.frame.preset).seraph_remaining_ms, 0);
    assert_eq!(h.state.action(16545).unwrap().id, 16545);
    assert_eq!(
        h.state.fairy.render().unwrap().model,
        CompanionModel::Selene
    );
}

#[test]
fn aetherpact_tracks_endpoints_spends_ten_and_ends_on_dissolve_or_depletion() {
    let mut h = Harness::new();
    h.cast(17215);
    assert!(!h.cast(7437));
    h.state.gauge = 30;
    h.frame.selected = h.frame.members[1].map(|m| m.target);
    assert!(h.cast(7437));
    assert_eq!(h.state.action(7437).unwrap().id, 7869);
    let link = h.state.fairy.link().unwrap();
    assert_eq!(link.avfx_path, "vfx/channeling/eff/chn_m7001sp10h.avfx");
    assert_eq!((link.source_bpid, link.target_bpid), (30, 30));
    assert_eq!(Some(link.target), h.frame.selected);
    assert!(h
        .events()
        .iter()
        .any(|event| *event == CompanionVfxEvent::LinkStarted(link)));
    h.frame.members[1].as_mut().unwrap().position.x += 2.0;
    h.tick(3.0);
    assert_eq!(h.state.gauge, 20);
    assert_eq!(h.state.fairy.link().unwrap().target_position.x, 5.0);
    assert!(matches!(
        h.healing[0].effect,
        PartyEffect::Heal { flat_hp: 300, .. }
    ));
    assert!(h.cast(7437));
    assert_eq!(h.state.action(7437).unwrap().id, 7437);
    assert!(matches!(
        &h.events()[..],
        [CompanionVfxEvent::LinkEnded {
            exit_timeline: 1,
            ..
        }]
    ));
    assert!(h.cast(7437));
    h.tick(6.0);
    assert_eq!(h.state.gauge, 0);
    assert!(h.state.fairy.link().is_none());
    assert_eq!(h.healing.len(), 3);
}

#[test]
fn union_clears_on_dead_target_out_of_range_and_other_pet_orders() {
    for reason in [0, 1, 2, 3] {
        let mut h = Harness::new();
        h.cast(17215);
        h.state.gauge = 20;
        h.frame.selected = h.frame.members[1].map(|m| m.target);
        assert!(h.cast(7437));
        h.events();
        match reason {
            0 => h.frame.members[1].as_mut().unwrap().hp = 0,
            1 => h.frame.members[1].as_mut().unwrap().position.x = 32.0,
            2 => assert!(h.cast(16537)),
            _ => assert!(h.cast(16545)),
        }
        h.tick(3.0);
        assert_eq!(h.state.gauge, 20);
        assert!(h.state.fairy.link().is_none());
        assert!(h.events().iter().any(|e| matches!(
            e,
            CompanionVfxEvent::LinkEnded {
                exit_timeline: 1,
                ..
            }
        )));
    }
}

#[test]
fn dissipation_uses_frozen_fairy_bpt_and_resummons_after_thirty_seconds() {
    let mut h = Harness::new();
    h.appearance = FairyForm::Selene;
    h.cast(17215);
    h.state.gauge = 10;
    assert!(h.cast(7437));
    assert!(h.cast(3587));
    let cast = h.last_cast();
    let Some(CompanionVfxAnchor::FrozenCompanion(departing)) = cast.targets[0] else {
        panic!("missing BPT=1")
    };
    assert_eq!(departing.animation.phase, Phase::Dismissing);
    assert_eq!(departing.model, CompanionModel::Selene);
    assert_eq!(cast.action_id, 3587);
    assert_eq!(h.state.stacks, 3);
    assert_eq!(h.state.gauge(h.frame.preset).dissipate_remaining_ms, 30_000);
    assert!(h.state.fairy.link().is_none());
    for id in [17215, 7437, 16537, 16538, 16543, 16545, 37014] {
        assert!(!h.cast(id), "{id} during Dissipation");
    }
    h.tick(29.5);
    assert!(h.state.fairy.render().is_none());
    h.tick(0.5);
    assert_eq!(h.last_cast().action_id, 17216);
    assert_eq!(
        h.state.fairy.render().unwrap().model,
        CompanionModel::Selene
    );
    assert!(h.cast(16537));
}

#[test]
fn seraphism_resets_emergency_replaces_three_slots_and_ticks_six_times() {
    let mut h = Harness::new();
    assert!(!h.cast(37014));
    h.cast(17215);
    assert!(h.cast(3586));
    assert!(h.cast(37014));
    assert_eq!(h.state.gauge(h.frame.preset).seraphism_remaining_ms, 20_000);
    assert!(h.events().iter().any(|e| matches!(
        e,
        CompanionVfxEvent::PlayerLoopStarted {
            avfx_path: media::SERAPHISM_LOOP,
            duration_sec: 20.0
        }
    )));
    assert_eq!(h.state.action(185).unwrap().id, 37015);
    assert_eq!(h.state.action(186).unwrap().id, 37016);
    assert_eq!(h.state.action(37013).unwrap().id, 37016);
    assert_eq!(h.state.action(3586).unwrap().id, 37037);
    assert!(!h.cast(3587));
    assert!(h.cast(3586));
    assert!(!h.cast(3586));
    h.tick(1.0);
    assert!(h.cast(3586));
    h.tick(1.5);
    let prepared = h.state.prepare(h.state.action(185).unwrap()).unwrap();
    assert_eq!(prepared.cast_secs, 0.0);
    assert_eq!(prepared.mp_cost, 900);
    assert!(h.cast(185));
    assert!(!h.cast(186));
    h.tick(17.5);
    assert_eq!(
        h.healing
            .iter()
            .filter(|r| matches!(r.effect, PartyEffect::Heal { flat_hp: 100, .. }))
            .count(),
        12
    );
    assert_eq!(h.state.action(185).unwrap().id, 185);
    assert_eq!(h.state.action(37013).unwrap().id, 37013);
    assert_eq!(h.state.action(3586).unwrap().id, 3586);
    assert!(h.events().iter().any(|e| matches!(
        e,
        CompanionVfxEvent::PlayerLoopEnded {
            release_avfx_path: media::SERAPHISM_OFF,
            exit_timeline: 1,
            ..
        }
    )));
}

#[test]
fn outfit_waits_for_landing_but_gameplay_keeps_the_full_twenty_seconds() {
    let mut h = Harness::new();
    let mut job = crate::ScholarPlugin::default();
    let mut read_intent = |h: &mut Harness| {
        std::mem::swap(&mut h.state, &mut job.state);
        let intent = job.seraphism_attire().unwrap();
        std::mem::swap(&mut h.state, &mut job.state);
        intent
    };
    assert_eq!(read_intent(&mut h), SeraphismAttire::default());
    assert!(h.cast(17215));
    assert!(h.cast(37014));
    assert_eq!(h.state.action(185).unwrap().id, 37015);
    assert!(!read_intent(&mut h).timed);
    h.tick(1.625);
    assert!(!read_intent(&mut h).timed);
    h.tick(0.0625);
    assert!(read_intent(&mut h).timed);
    h.tick(18.0625);
    assert!(read_intent(&mut h).timed);
    h.tick(0.25);
    assert_eq!(read_intent(&mut h), SeraphismAttire::default());
    assert_eq!(h.state.action(185).unwrap().id, 185);
}

#[test]
fn landing_cue_drives_attire_once_and_a_stalled_animation_is_bounded() {
    for cue_arrives in [false, true] {
        let mut h = Harness::new();
        assert!(h.cast(17215));
        assert!(h.cast(37014));
        h.tick(1.75);
        h.state.fairy.sync_reveal(h.state.clock, Some(false));
        assert!(!h.state.fairy.timed_attire_visible(h.state.clock));
        h.state.fairy.sync_reveal(h.state.clock, Some(cue_arrives));
        assert_eq!(h.state.fairy.timed_attire_visible(h.state.clock), cue_arrives);
        h.tick(0.55);
        h.state.fairy.sync_reveal(h.state.clock, Some(false));
        assert!(h.state.fairy.timed_attire_visible(h.state.clock));
        h.state.fairy.clear();
        assert!(!h.state.fairy.timed_attire_visible(h.state.clock));
    }
}

#[test]
fn clearing_during_lift_cannot_reveal_late_or_disable_permanent_attire() {
    let mut h = Harness::new();
    assert!(h.cast(17215));
    assert!(h.cast(37014));
    h.tick(0.5);
    let mut job = crate::ScholarPlugin::default();
    job.settings.lock().unwrap().permanent_seraphism_attire = true;
    job.state = h.state;
    let expected = SeraphismAttire { timed: false, permanent: true };
    assert_eq!(job.seraphism_attire(), Some(expected));
    job.state.fairy.clear();
    job.state.advance(2.0, true);
    assert_eq!(job.seraphism_attire(), Some(expected));
}

#[test]
fn companion_cleanup_publishes_both_release_edges_only_once() {
    let mut h = Harness::new();
    h.cast(17215);
    h.state.gauge = 20;
    h.cast(7437);
    h.cast(37014);
    h.events();
    h.state.fairy.clear();
    h.state.fairy.clear();
    assert!(h.state.fairy.render().is_none());
    assert!(h.state.fairy.link().is_none());
    assert_eq!(h.state.action(185).unwrap().id, 185);
    assert!(matches!(
        &h.events()[..],
        [
            CompanionVfxEvent::LinkEnded { .. },
            CompanionVfxEvent::PlayerLoopEnded { .. }
        ]
    ));
    assert!(h.events().is_empty());
}
