mod effects;
mod media;
mod motion;

use std::collections::VecDeque;
use std::time::Instant;

use er_ffxiv_core::combat::damage_bridge::PartyHealRequest;
use er_ffxiv_core::combat::party::{self, PartyMemberSnapshot, PartyTarget, PARTY_SIZE};
use er_ffxiv_core::companion::{
    CompanionAnimationPhase as Phase, CompanionModel, CompanionRenderState, CompanionVfxAnchor,
    CompanionVfxEvent, CompanionVfxLink,
};
use glam::Vec3;

use crate::state::{ScholarPreset, StatusSnapshot};
use crate::{slots, status};

use self::effects::Effects;
use self::motion::Motion;

const PET_TICK: f64 = 3.0;
const SERAPH_SEC: f64 = 22.0;
const DISSIPATE_SEC: f64 = 30.0;
const SERAPHISM_SEC: f64 = 20.0;
// Fallback when the live C093 cue is unavailable. Reference F220 to F320 at 60 Hz.
const SERAPHISM_REVEAL_SEC: f64 = 100.0 / 60.0;
const APPEAR_SEC: f64 = 0.5;
const DISMISS_SEC: f64 = 0.5;
const UNION_RANGE: f32 = 30.0;
const UNION_COST: u8 = 10;
const VFX_EVENT_LIMIT: usize = 64;

pub(super) type PartySink<'a> = dyn FnMut(PartyHealRequest) + 'a;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FairyForm {
    #[default]
    Eos,
    Selene,
}

impl FairyForm {
    fn model(self) -> CompanionModel {
        match self {
            Self::Eos => CompanionModel::Eos,
            Self::Selene => CompanionModel::Selene,
        }
    }

    pub fn summon_action(self) -> u32 {
        match self {
            Self::Eos => 17215,
            Self::Selene => 17216,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Lifecycle {
    #[default]
    Unsummoned,
    Active(FairyForm),
    Seraph {
        until: f64,
        return_form: FairyForm,
        consolation_charges: u8,
    },
    Dissipated {
        until: f64,
        return_form: FairyForm,
    },
}

pub(super) struct FairyFrame {
    pub clock: f64,
    pub now: Instant,
    pub origin: Vec3,
    pub forward: Vec3,
    pub preset: ScholarPreset,
    pub members: [Option<PartyMemberSnapshot>; PARTY_SIZE],
    pub selected: Option<PartyTarget>,
}

impl FairyFrame {
    fn member(&self, target: PartyTarget) -> Option<PartyMemberSnapshot> {
        self.members
            .iter()
            .flatten()
            .copied()
            .find(|m| m.target == target && m.is_alive())
    }

    fn nearby(&self, origin: Vec3, range: f32) -> [Option<PartyMemberSnapshot>; PARTY_SIZE] {
        self.members.map(|m| {
            m.filter(|m| m.is_alive() && origin.distance_squared(m.position) <= range * range)
        })
    }
}

#[derive(Clone, Copy)]
struct Union {
    link: CompanionVfxLink,
    next_tick: f64,
}

#[derive(Default)]
pub(super) struct Fairy {
    pub lifecycle: Lifecycle,
    pub seraphism_until: f64,
    reveal_cue: Option<bool>,
    motion: Motion,
    order_queue: VecDeque<u32>,
    busy_until: f64,
    next_auto: f64,
    cast_target: Option<PartyTarget>,
    dismiss_until: f64,
    union: Option<Union>,
    effects: Effects,
    events: VecDeque<CompanionVfxEvent>,
}

impl Fairy {
    pub(super) fn timed_attire_visible(&self, clock: f64) -> bool {
        let remaining = self.seraphism_until - clock;
        remaining > 0.0 && self.reveal_cue.unwrap_or(remaining <= SERAPHISM_SEC - SERAPHISM_REVEAL_SEC)
    }

    pub(super) fn sync_reveal(&mut self, clock: f64, peak: Option<bool>) {
        // Latch the reveal across interrupted clips and AVFX cleanup. An unresponsive
        // clip cannot hide the outfit beyond the 600 ms animation startup allowance.
        if self.reveal_cue != Some(true) && self.seraphism_until > clock {
            let elapsed = SERAPHISM_SEC - (self.seraphism_until - clock);
            self.reveal_cue = Some(peak.unwrap_or(elapsed >= SERAPHISM_REVEAL_SEC)
                || elapsed >= SERAPHISM_REVEAL_SEC + 0.60);
        }
    }

    pub fn is_present(&self) -> bool {
        matches!(
            self.lifecycle,
            Lifecycle::Active(_) | Lifecycle::Seraph { .. }
        )
    }

    pub fn charges(&self) -> u8 {
        match self.lifecycle {
            Lifecycle::Seraph {
                consolation_charges,
                ..
            } => consolation_charges,
            _ => 0,
        }
    }

    pub fn render(&self) -> Option<CompanionRenderState> {
        self.motion.render
    }

    pub fn link(&self) -> Option<CompanionVfxLink> {
        self.union.map(|union| union.link)
    }

    pub fn take_events(&mut self) -> Vec<CompanionVfxEvent> {
        self.events.drain(..).collect()
    }

    fn publish(&mut self, event: CompanionVfxEvent) {
        if self.events.len() == VFX_EVENT_LIMIT {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub fn permits(&self, id: u32, gauge: u8, clock: f64) -> bool {
        let active = matches!(self.lifecycle, Lifecycle::Active(_));
        let seraphism = self.seraphism_until > clock;
        match id {
            17215 | 17216 => matches!(self.lifecycle, Lifecycle::Unsummoned),
            7437 => active && self.union.is_none() && gauge >= UNION_COST,
            7869 => self.union.is_some(),
            16543 | 16545 => active,
            3587 => active && !seraphism,
            16537 | 16538 | 37014 => self.is_present(),
            16546 => self.charges() > 0,
            37015 | 37016 | 37037 => seraphism,
            _ => true,
        }
    }

    pub fn set_appearance(&mut self, form: FairyForm) {
        match &mut self.lifecycle {
            Lifecycle::Active(current) if *current != form => {
                *current = form;
                self.motion.change_appearance(form.model());
            }
            Lifecycle::Seraph { return_form, .. } | Lifecycle::Dissipated { return_form, .. } => {
                *return_form = form;
            }
            _ => {}
        }
    }

    fn appear(&mut self, model: CompanionModel, frame: &FairyFrame) {
        self.motion.replace_form(model, frame.origin, frame.forward);
        self.busy_until = frame.clock + APPEAR_SEC;
        self.next_auto = frame.clock;
        self.cast_target = None;
    }

    fn player_media(
        &mut self,
        action: u32,
        frame: &FairyFrame,
        target: Option<CompanionVfxAnchor>,
    ) {
        let mut targets = [None; PARTY_SIZE];
        targets[0] = target;
        self.publish(media::player_media(action).event(
            action,
            CompanionVfxAnchor::Player {
                position: frame.origin,
            },
            targets,
        ));
    }

    fn summon(&mut self, form: FairyForm, frame: &FairyFrame, effect: bool) {
        self.lifecycle = Lifecycle::Active(form);
        self.appear(form.model(), frame);
        if effect {
            self.player_media(
                form.summon_action(),
                frame,
                self.render().map(CompanionVfxAnchor::Companion),
            );
        }
    }

    fn end_link(&mut self) {
        if let Some(Union { link, .. }) = self.union.take() {
            self.publish(CompanionVfxEvent::LinkEnded {
                link,
                exit_timeline: 1,
            });
        }
    }

    fn end_seraphism(&mut self) {
        if self.seraphism_until > 0.0 {
            self.seraphism_until = 0.0;
            self.reveal_cue = None;
            self.publish(CompanionVfxEvent::PlayerLoopEnded {
                avfx_path: media::SERAPHISM_LOOP,
                exit_timeline: 1,
                release_avfx_path: media::SERAPHISM_OFF,
            });
        }
    }

    pub fn clear(&mut self) {
        // Preserve queued release edges for consumers to stop their effects after a switch.
        self.events.retain(|event| {
            matches!(
                event,
                CompanionVfxEvent::LinkEnded { .. } | CompanionVfxEvent::PlayerLoopEnded { .. }
            )
        });
        self.end_link();
        self.end_seraphism();
        let events = std::mem::take(&mut self.events);
        *self = Self {
            events,
            ..Self::default()
        };
    }

    pub fn union_target(&self, frame: &FairyFrame) -> Option<PartyMemberSnapshot> {
        let source = self.render()?;
        let members = frame.nearby(source.position, UNION_RANGE).map(|member| {
            member
                .filter(|m| frame.origin.distance_squared(m.position) <= UNION_RANGE * UNION_RANGE)
        });
        if let Some(member) = frame.selected.and_then(|id| frame.member(id)) {
            return members
                .into_iter()
                .flatten()
                .find(|m| m.target == member.target);
        }
        party::choose_heal_target(&members, None)
    }

    fn start_union(&mut self, frame: &FairyFrame, member: PartyMemberSnapshot) {
        let mut targets = [None; PARTY_SIZE];
        targets[0] = Some(member);
        self.start_pet_cast(frame, 7438, targets, Some(member.target));
        let Some(source) = self.render() else { return };
        let link = CompanionVfxLink {
            avfx_path: media::UNION_AVFX,
            source,
            target: member.target,
            target_position: member.position,
            source_bpid: 30,
            target_bpid: 30,
        };
        self.union = Some(Union {
            link,
            next_tick: frame.clock + PET_TICK,
        });
        self.publish(CompanionVfxEvent::LinkStarted(link));
    }

    pub fn release(
        &mut self,
        id: u32,
        form: FairyForm,
        frame: &FairyFrame,
        union_target: Option<PartyMemberSnapshot>,
        sink: &mut PartySink<'_>,
    ) {
        match id {
            17215 | 17216 => self.summon(form, frame, true),
            16545 => {
                let Lifecycle::Active(return_form) = self.lifecycle else {
                    return;
                };
                self.end_link();
                // Fairy-only orders cannot be executed by the replacement Seraph.
                self.order_queue.retain(|id| *id != 16543);
                self.lifecycle = Lifecycle::Seraph {
                    until: frame.clock + SERAPH_SEC,
                    return_form,
                    consolation_charges: 2,
                };
                self.appear(CompanionModel::Seraph, frame);
                self.player_media(id, frame, self.render().map(CompanionVfxAnchor::Companion));
            }
            3587 => {
                let Lifecycle::Active(return_form) = self.lifecycle else {
                    return;
                };
                self.end_link();
                self.order_queue.clear();
                self.lifecycle = Lifecycle::Dissipated {
                    until: frame.clock + DISSIPATE_SEC,
                    return_form,
                };
                self.motion.dismiss();
                self.dismiss_until = frame.clock + DISMISS_SEC;
                self.player_media(
                    id,
                    frame,
                    self.render().map(CompanionVfxAnchor::FrozenCompanion),
                );
            }
            37014 => {
                self.seraphism_until = frame.clock + SERAPHISM_SEC;
                self.reveal_cue = None;
                self.player_media(id, frame, None);
                self.publish(CompanionVfxEvent::PlayerLoopStarted {
                    avfx_path: media::SERAPHISM_LOOP,
                    duration_sec: SERAPHISM_SEC as f32,
                });
                for member in frame
                    .members
                    .iter()
                    .flatten()
                    .copied()
                    .filter(|m| m.is_alive())
                {
                    self.effects
                        .resolve(frame, id, status::SERAPHIC_LIGHT.label_cn, member, sink);
                }
            }
            7437 => {
                if let Some(target) = union_target {
                    self.start_union(frame, target);
                }
            }
            id if id == slots::NO_MOTION_RELEASE.0 => self.end_link(),
            16537 | 16538 | 16543 | 16546 => {
                if let Lifecycle::Seraph {
                    consolation_charges,
                    ..
                } = &mut self.lifecycle
                {
                    if id == 16546 {
                        *consolation_charges -= 1;
                    }
                }
                self.order_queue.push_back(id);
            }
            _ => {}
        }
    }

    pub fn owns_player_media(id: u32) -> bool {
        matches!(id, 17215 | 17216 | 16545 | 3587 | 37014) || id == slots::NO_MOTION_RELEASE.0
    }

    pub fn handles_action(id: u32) -> bool {
        Self::owns_player_media(id) || matches!(id, 7437 | 16537 | 16538 | 16543 | 16546)
    }

    pub fn buffs(
        &self,
        target: PartyTarget,
        clock: f64,
    ) -> impl Iterator<Item = StatusSnapshot> + '_ {
        self.effects.buffs(target, clock).chain(
            self.union
                .filter(|u| u.link.target == target)
                .map(|_| status::UNION.with_remaining(f32::INFINITY)),
        )
    }

    fn start_pet_cast(
        &mut self,
        frame: &FairyFrame,
        id: u32,
        targets: [Option<PartyMemberSnapshot>; PARTY_SIZE],
        aim: Option<PartyTarget>,
    ) {
        let skill = media::pet_skill_for(id);
        self.motion.animate(skill.animation);
        self.busy_until = frame.clock + f64::from(skill.animation.duration_sec);
        self.cast_target = aim;
        let anchors = targets.map(|m| {
            m.map(|m| CompanionVfxAnchor::Party {
                target: m.target,
                position: m.position,
            })
        });
        if let Some(source) = self.render() {
            self.publish(
                skill
                    .media
                    .event(id, CompanionVfxAnchor::Companion(source), anchors),
            );
        }
    }

    fn pet_cast(
        &mut self,
        frame: &FairyFrame,
        id: u32,
        single: Option<PartyMemberSnapshot>,
        sink: &mut PartySink<'_>,
    ) {
        let Some(source) = self.render() else { return };
        let skill = media::pet_skill_for(id);
        let targets = if let Some(member) = single {
            let mut targets = [None; PARTY_SIZE];
            targets[0] = Some(member);
            targets
        } else {
            frame.nearby(source.position, skill.range)
        };
        self.start_pet_cast(frame, id, targets, single.map(|m| m.target));
        for member in targets.into_iter().flatten() {
            self.effects.resolve(frame, id, skill.label, member, sink);
        }
    }

    fn tick_link(&mut self, frame: &FairyFrame, gauge: &mut u8, sink: &mut PartySink<'_>) {
        let Some(mut union) = self.union else { return };
        let Some((source, target)) =
            self.render()
                .zip(frame.member(union.link.target))
                .filter(|(source, target)| {
                    source.position.distance_squared(target.position) <= UNION_RANGE * UNION_RANGE
                })
        else {
            self.end_link();
            return;
        };
        union.link.source = source;
        union.link.target_position = target.position;
        while union.next_tick <= frame.clock && *gauge >= UNION_COST {
            *gauge -= UNION_COST;
            union.next_tick += PET_TICK;
            effects::heal(frame, target, "异想的融光", 300, false, sink);
        }
        self.union = Some(union);
        if *gauge < UNION_COST {
            self.end_link();
        }
    }

    fn tick_orders(&mut self, frame: &FairyFrame, sink: &mut PartySink<'_>) {
        if !self.is_present() || frame.clock < self.busy_until {
            return;
        }
        let seraph = matches!(self.lifecycle, Lifecycle::Seraph { .. });
        if let Some(command) = self.order_queue.pop_front() {
            self.end_link();
            let id = match (command, seraph) {
                (16537, false) => 803,
                (16537, true) => 16550,
                (16538, false) => 805,
                (16538, true) => 16551,
                (16543, false) => 16544,
                (16546, true) => 16547,
                _ => unreachable!("queued order must match active companion form"),
            };
            self.pet_cast(frame, id, None, sink);
            return;
        }
        if self.union.is_some() || frame.clock < self.next_auto {
            return;
        }
        let id = match self.lifecycle {
            Lifecycle::Active(FairyForm::Eos) => 802,
            Lifecycle::Active(FairyForm::Selene) => 806,
            Lifecycle::Seraph { .. } => 16548,
            _ => return,
        };
        let Some(source) = self.render() else { return };
        let mut nearby = frame.nearby(source.position, media::pet_skill_for(id).range);
        nearby
            .iter_mut()
            .for_each(|m| *m = m.filter(|m| party::hp_below(*m, 99)));
        if let Some(member) = party::choose_heal_target_below(&nearby, None, 99) {
            self.pet_cast(frame, id, Some(member), sink);
            self.next_auto = frame.clock + PET_TICK;
        }
    }

    pub fn tick(&mut self, frame: &FairyFrame, dt: f32, gauge: &mut u8, sink: &mut PartySink<'_>) {
        self.effects.tick(frame, sink);
        if self.seraphism_until > 0.0 && frame.clock >= self.seraphism_until {
            self.end_seraphism();
        }
        let mut advance_pose = true;
        match self.lifecycle {
            Lifecycle::Seraph {
                until, return_form, ..
            } if frame.clock >= until => {
                self.order_queue.retain(|id| *id != 16546);
                self.summon(return_form, frame, false);
                advance_pose = false;
            }
            Lifecycle::Dissipated { until, return_form } if frame.clock >= until => {
                self.summon(return_form, frame, true);
                advance_pose = false;
            }
            Lifecycle::Dissipated { .. } if frame.clock >= self.dismiss_until => {
                self.motion.render = None;
            }
            _ => {}
        }
        if let Some(render) = self.render() {
            if frame.clock >= self.busy_until
                && matches!(render.animation.phase, Phase::Summoning | Phase::Casting)
            {
                self.motion
                    .animate(media::resident_clip(render.model, Phase::Idle));
                self.cast_target = None;
            }
            let aim_target = self.link().map(|link| link.target).or(self.cast_target);
            let aim = aim_target
                .and_then(|id| frame.member(id))
                .map(|m| m.position)
                .or_else(|| {
                    (self.is_present()
                        && frame.clock < self.busy_until
                        && render.animation.phase == Phase::Casting)
                        .then_some(frame.origin)
                });
            if advance_pose {
                self.motion
                    .update(dt, frame.clock as f32, frame.origin, frame.forward, aim);
            }
        }
        // A command beginning on the current frame interrupts ticks due on that same frame.
        self.tick_orders(frame, sink);
        self.tick_link(frame, gauge, sink);
    }
}

#[cfg(test)]
mod tests;
