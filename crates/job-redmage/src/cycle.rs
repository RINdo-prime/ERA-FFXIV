//! Balance Gauge, spell replacements, and enchanted combo progression.
//!
//! CN ActionTransient, Trait 195/216/482–485/620–622/652 and ReplaceAction[15].

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Finisher {
    #[default]
    None,
    Scorch,
    Resolution,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct Cycle {
    combo_action: u32,
    combo_remaining: f32,
    stacks: u8,
    finisher: Finisher,
    pub verstone_ready: f32,
    pub acceleration: f32,
    pub grand_impact_ready: f32,
    pub embolden: f32,
    pub thorn_ready: f32,
    pub magicked_swordplay: u8,
    pub swordplay_remaining: f32,
    pub prefulgence_ready: f32,
    pub swiftcast: f32,
    pub lucid_dreaming: f32,
    pub surecast: f32,
    pub magick_barrier: f32,
}

impl Cycle {
    pub fn advance(&mut self, dt: f32) {
        for duration in [
            &mut self.combo_remaining,
            &mut self.verstone_ready,
            &mut self.acceleration,
            &mut self.grand_impact_ready,
            &mut self.embolden,
            &mut self.thorn_ready,
            &mut self.swordplay_remaining,
            &mut self.prefulgence_ready,
            &mut self.swiftcast,
            &mut self.lucid_dreaming,
            &mut self.surecast,
            &mut self.magick_barrier,
        ] {
            *duration = (*duration - dt).max(0.0);
        }
        if self.combo_remaining == 0.0 {
            self.combo_action = 0;
            self.finisher = Finisher::None;
        }
        if self.swordplay_remaining == 0.0 {
            self.magicked_swordplay = 0;
        }
    }

    pub fn stacks(&self) -> u8 {
        self.stacks
    }

    /// Resolve a stable hotbar binding against the current state. Enhanced
    /// melee variants during Manafication have their own native range and clips.
    pub fn resolve(&self, slot: u32, level: u32, black: u8, white: u8) -> u32 {
        let mana = black.min(white);
        let free = self.magicked_swordplay > 0;
        match slot {
            7503 | 7509 if self.finisher == Finisher::Resolution => 25858,
            7503 | 7509 if self.finisher == Finisher::Scorch => 16530,
            7503 | 7509 if self.grand_impact_ready > 0.0 => 37006,
            7503 if level >= 84 => 37004,
            7503 if level >= 62 => 7524,
            7509 if level >= 66 => 16526,
            7505 | 16524 if self.stacks == 3 && level >= 68 => 7525,
            7507 | 16525 if self.stacks == 3 && level >= 70 => 7526,
            7505 if level >= 82 => 25855,
            7507 if level >= 82 => 25856,
            7504 if free => 45960,
            7504 if mana >= 20 => 7527,
            7512 if free => 45961,
            7512 if mana >= 15 => 7528,
            7516 if free => 45962,
            7516 if mana >= 15 => 7529,
            7513 if self.combo_action == 37002 && (free || mana >= 15) => 37003,
            7513 if self.combo_action == 7530 && (free || mana >= 15) => 37002,
            7513 if free || mana >= 20 => 7530,
            16529 if mana >= 5 => 16528,
            7521 if self.prefulgence_ready > 0.0 => 37007,
            _ => slot,
        }
    }

    pub fn prerequisite(&self, id: u32, verfire_ready: bool, in_combat: bool) -> bool {
        match id {
            7510 => verfire_ready,
            7511 => self.verstone_ready > 0.0,
            7521 => in_combat,
            37005 => self.thorn_ready > 0.0,
            _ => true,
        }
    }

    pub fn in_combo(&self, id: u32) -> bool {
        match id {
            7512 | 7528 | 45961 => matches!(self.combo_action, 7504 | 7527 | 45960),
            7516 => matches!(self.combo_action, 7512 | 7528 | 45961),
            7529 | 45962 => matches!(self.combo_action, 7528 | 45961),
            37002 => self.combo_action == 7530,
            37003 => self.combo_action == 37002,
            _ => false,
        }
    }

    pub fn acceleration_applies(&self, id: u32) -> bool {
        self.acceleration > 0.0 && matches!(id, 7505 | 7507 | 7509 | 16526 | 25855 | 25856)
    }

    pub fn mana_cost(&mut self, id: u32, cost: u8) -> u8 {
        if grants_stack(id) && self.magicked_swordplay > 0 {
            self.magicked_swordplay -= 1;
            0
        } else {
            cost
        }
    }

    pub fn on_action(&mut self, id: u32, level: u32, ability: bool, combo: bool) {
        if !ability {
            self.combo_action = if matches!(id, 7504 | 7527 | 45960 | 7530) || combo {
                id
            } else {
                0
            };
            self.combo_remaining = 30.0;
            self.finisher = Finisher::None;
        }
        match id {
            7511 => self.verstone_ready = 0.0,
            7518 => {
                self.acceleration = 20.0;
                if level >= 96 {
                    self.grand_impact_ready = 30.0;
                }
            }
            7520 => {
                self.embolden = 20.0;
                if level >= 92 {
                    self.thorn_ready = 30.0;
                }
            }
            7521 => {
                self.combo_action = 0;
                self.finisher = Finisher::None;
                self.magicked_swordplay = 3;
                self.swordplay_remaining = 30.0;
                if level >= 100 {
                    self.prefulgence_ready = 30.0;
                }
            }
            7525 | 7526 => self.stacks = 0,
            7561 => self.swiftcast = 10.0,
            7562 => self.lucid_dreaming = 21.0,
            7559 => self.surecast = 6.0,
            25857 => self.magick_barrier = 10.0,
            37005 => self.thorn_ready = 0.0,
            37006 => self.grand_impact_ready = 0.0,
            37007 => self.prefulgence_ready = 0.0,
            _ => {}
        }
        if !ability && !grants_stack(id) {
            self.stacks = 0;
        }
    }

    /// Trait 482 awards one stack for the weaponskill, regardless of target count.
    /// The caller deduplicates by cast ID before reporting a combat hit.
    pub fn confirm_hit(&mut self, id: u32, level: u32) {
        if level >= 68 && grants_stack(id) {
            self.stacks = (self.stacks + 1).min(3);
        }
        match id {
            7525 | 7526 if level >= 80 => self.finisher = Finisher::Scorch,
            16530 if level >= 90 => self.finisher = Finisher::Resolution,
            _ => return,
        }
        self.combo_remaining = 30.0;
    }
}

pub(crate) fn grants_stack(id: u32) -> bool {
    matches!(id, 7527..=7530 | 37002 | 37003 | 45960..=45962)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enhanced_melee_hits_unlock_the_finisher_and_both_element_slots() {
        let mut cycle = Cycle::default();
        for (slot, id, mana) in [(7504, 7527, 50), (7512, 7528, 30), (7516, 7529, 15)] {
            assert_eq!(cycle.resolve(slot, 100, mana, mana), id);
            let combo = cycle.in_combo(id);
            assert_eq!(combo, slot != 7504);
            let before = cycle.stacks();
            cycle.on_action(id, 100, false, combo);
            assert_eq!(cycle.stacks(), before);
            cycle.confirm_hit(id, 100);
        }
        assert_eq!(cycle.resolve(7505, 100, 0, 0), 7525);
        assert_eq!(cycle.resolve(16525, 100, 0, 0), 7526);
        cycle.on_action(7525, 100, false, false);
        cycle.confirm_hit(7525, 100);
        assert_eq!(cycle.resolve(7509, 100, 0, 0), 16530);
        cycle.on_action(16530, 100, false, false);
        cycle.confirm_hit(16530, 100);
        assert_eq!(cycle.resolve(7503, 100, 0, 0), 25858);
        cycle.on_action(25858, 100, false, false);
        assert_eq!(cycle.resolve(7503, 100, 0, 0), 37004);
        assert_eq!(cycle.stacks(), 0);
    }

    #[test]
    fn manafication_uses_three_free_ranged_variants_and_expires() {
        let mut cycle = Cycle::default();
        cycle.on_action(7521, 100, true, false);
        assert_eq!(cycle.resolve(7521, 100, 0, 0), 37007);
        for (slot, id) in [(7504, 45960), (7512, 45961), (7516, 45962)] {
            assert_eq!(cycle.resolve(slot, 100, 0, 0), id);
            assert_eq!(cycle.mana_cost(id, 20), 0);
        }
        assert_eq!(cycle.resolve(7504, 100, 0, 0), 7504);
        cycle.advance(30.0);
        assert_eq!(cycle.resolve(7521, 100, 0, 0), 7521);
    }
}
