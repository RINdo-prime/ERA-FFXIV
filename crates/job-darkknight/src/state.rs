use er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot;
use er_ffxiv_core::combat::tank::{DarkKnightPreset, TankHitReward};
use std::time::Duration;

use super::actions::{action, Action, Effect};

pub const MAX_MP: u32 = 10_000;
const GCD_MS: u64 = 2_500;
const COMBO_MS: u64 = 30_000;

pub(crate) fn level_for_build(build: &PlayerBuildSnapshot) -> u8 {
    match build.resolved_unlock_rl() {
        Some(u32::MAX) | None => 100,
        Some(rl) => rl.clamp(1, 100) as u8,
    }
}

/// Progression-normalized kit-density multiplier (`1.493` at Lv.1 -> `0.364` at Lv.100).
///
/// Mirrors `SamuraiUnlockCaps::kit_balance_mult()` (`W07c`) and `RdmUnlockCaps::kit_balance_mult()` (`W09c`):
/// FFXIV Dark Knight's 30s rotation raw PPS scales ~4.2x from Lv.1 (`120 PPS`) to Lv.100 (`~505 PPS`
/// with full 7.0 burst + Living Shadow Fray 8-combo), whereas Elden Ring Greatsword moveset MV/s is
/// constant while weapon AR scales. Normalizing by unlocked offensive kit density keeps Solo inside
/// `1.05–1.20x` and MainTank (`0.80x`) inside `0.85–0.95x` of same-gear vanilla Greatsword 30s DPS.
pub(crate) fn kit_balance_mult(level: u8) -> f32 {
    let mut density = 0.670f32;
    if level >= 2 {
        density += 0.090; // Syphon Strike (380 combo)
    }
    if level >= 26 {
        density += 0.105; // Souleater (480 combo)
    }
    if level >= 30 {
        density += 0.165; // Flood of Darkness + Darkside 1.10x
    }
    if level >= 35 {
        density += 0.025; // Blood Weapon MP acceleration
    }
    if level >= 40 {
        density += 0.210; // Edge of Darkness (300 MP dump)
    }
    if level >= 52 {
        density += 0.095; // Salted Earth + Abyssal Drain
    }
    if level >= 60 {
        density += 0.065; // Carve and Spit (540)
    }
    if level >= 62 {
        density += 0.085; // Bloodspiller (600)
    }
    if level >= 68 {
        density += 0.080; // Delirium (3 free Bloodspillers)
    }
    if level >= 74 {
        density += 0.165; // Edge of Shadow (460)
    }
    if level >= 80 {
        density += 0.340; // Living Shadow (Fray 6-step)
    }
    if level >= 86 {
        density += 0.100; // Salt and Darkness (500)
    }
    if level >= 90 {
        density += 0.265; // Shadowbringer x2 + Fray Shadowbringer
    }
    if level >= 96 {
        density += 0.070; // Scarlet Delirium / Comeuppance / Torcleaver
    }
    if level >= 100 {
        density += 0.250; // Disesteem (1000) + Fray Disesteem (620)
    }
    (1.0 / density).clamp(0.34, 1.55)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Combo {
    #[default]
    None,
    Blade,
    Syphon,
    Unleash,
}

#[derive(Debug, Clone, Copy, Default)]
struct ChargePool {
    remaining_at: u64,
}

impl ChargePool {
    fn available(self, now: u64, recast: u64, max: u8) -> u8 {
        let missing = self
            .remaining_at
            .saturating_sub(now)
            .div_ceil(recast)
            .min(u64::from(max));
        max - missing as u8
    }

    fn next_in(self, now: u64, recast: u64) -> u64 {
        let remaining = self.remaining_at.saturating_sub(now);
        if remaining == 0 {
            0
        } else {
            (remaining - 1) % recast + 1
        }
    }

    fn spend(&mut self, now: u64, recast: u64) {
        self.remaining_at = self.remaining_at.max(now) + recast;
    }

    fn reduce(&mut self, now: u64, ms: u64) {
        self.remaining_at = self.remaining_at.saturating_sub(ms).max(now);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Availability {
    pub remaining_ms: u64,
    pub charges: u8,
    pub max_charges: u8,
    pub mp_cost: u32,
    pub blood_cost: u8,
    pub locked: bool,
    pub gated: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Prepared {
    pub action: &'static Action,
    pub combo: bool,
    pub mp_cost: u32,
    pub blood_cost: u8,
    pub damage_mult: f32,
}

pub(super) struct State {
    elapsed: Duration,
    pub level: u8,
    pub mp: u32,
    pub blood: u8,
    pub grit: bool,
    pub plunge: bool,
    pub preset: DarkKnightPreset,
    gcd_until: u64,
    cooldowns: [u64; 46],
    dash: ChargePool,
    oblation: ChargePool,
    shadowbringer: ChargePool,
    combo: Combo,
    combo_until: u64,
    darkside_until: u64,
    delirium_until: u64,
    delirium_stacks: u8,
    scarlet_step: u8,
    blood_weapon_stacks: u8,
    shadow_until: u64,
    disesteem_until: u64,
    field_until: u64,
    field_detonated: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            elapsed: Duration::ZERO,
            level: 100,
            mp: MAX_MP,
            blood: 0,
            grit: false,
            plunge: false,
            preset: DarkKnightPreset::Solo,
            gcd_until: 0,
            cooldowns: [0; 46],
            dash: ChargePool::default(),
            oblation: ChargePool::default(),
            shadowbringer: ChargePool::default(),
            combo: Combo::None,
            combo_until: 0,
            darkside_until: 0,
            delirium_until: 0,
            delirium_stacks: 0,
            scarlet_step: 0,
            blood_weapon_stacks: 0,
            shadow_until: 0,
            disesteem_until: 0,
            field_until: 0,
            field_detonated: false,
        }
    }
}

impl State {
    fn now(&self) -> u64 {
        self.elapsed.as_millis() as u64
    }

    pub fn advance(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let old_ticks = self.now() / 3_000;
        self.elapsed += Duration::from_secs_f32(dt);
        let ticks = (self.now() / 3_000 - old_ticks).min(50) as u32;
        self.gain_mp(ticks * 200);
    }

    pub fn clear_transient(&mut self) {
        self.blood = 0;
        self.grit = false;
        self.combo = Combo::None;
        self.combo_until = 0;
        self.darkside_until = 0;
        self.delirium_until = 0;
        self.delirium_stacks = 0;
        self.scarlet_step = 0;
        self.blood_weapon_stacks = 0;
        self.shadow_until = 0;
        self.disesteem_until = 0;
        self.field_until = 0;
        self.field_detonated = false;
    }

    pub fn clear_all_recasts(&mut self) {
        self.elapsed = Duration::ZERO;
        self.mp = MAX_MP;
        self.gcd_until = 0;
        self.cooldowns = [0; 46];
        self.dash = ChargePool::default();
        self.oblation = ChargePool::default();
        self.shadowbringer = ChargePool::default();
    }

    pub fn gain_mp(&mut self, amount: u32) {
        self.mp = self.mp.saturating_add(amount).min(MAX_MP);
    }

    fn gain_blood(&mut self, amount: u8) {
        self.blood = self.blood.saturating_add(amount).min(100);
    }

    fn remaining(&self, deadline: u64) -> u32 {
        deadline.saturating_sub(self.now()).min(u64::from(u32::MAX)) as u32
    }

    pub fn gcd_remaining(&self) -> u32 {
        self.remaining(self.gcd_until)
    }
    pub fn darkside_remaining(&self) -> u32 {
        self.remaining(self.darkside_until)
    }
    pub fn shadow_remaining(&self) -> u32 {
        self.remaining(self.shadow_until)
    }
    pub fn disesteem_remaining(&self) -> u32 {
        self.remaining(self.disesteem_until)
    }
    pub fn field_remaining(&self) -> u32 {
        self.remaining(self.field_until)
    }

    pub fn delirium(&self) -> (u8, u32) {
        let ms = self.remaining(self.delirium_until);
        if ms > 0 && self.level >= 68 {
            (self.delirium_stacks, ms)
        } else {
            (0, 0)
        }
    }

    pub fn blood_weapon(&self) -> (u8, u32) {
        let ms = self.remaining(self.delirium_until);
        if ms > 0 {
            (self.blood_weapon_stacks, ms)
        } else {
            (0, 0)
        }
    }

    pub fn resolve(&self, id: u32) -> Option<&'static Action> {
        let delirium = self.level >= 96 && self.delirium().0 > 0;
        let effective = match id {
            16466 | 16469 => {
                if self.level >= 74 {
                    16469
                } else {
                    16466
                }
            }
            16467 | 16470 => {
                if self.level >= 74 {
                    16470
                } else {
                    16467
                }
            }
            3625 | 7390 => {
                if self.level >= 68 {
                    7390
                } else {
                    3625
                }
            }
            3636 | 36927 => {
                if self.level >= 92 {
                    36927
                } else {
                    3636
                }
            }
            3629 | 32067 => {
                if self.grit {
                    32067
                } else {
                    3629
                }
            }
            36926 | 3640 => {
                if self.plunge {
                    3640
                } else {
                    36926
                }
            }
            7392 | 36928..=36930 => {
                if delirium {
                    36928 + u32::from(self.scarlet_step)
                } else {
                    7392
                }
            }
            7391 | 36931 => {
                if delirium {
                    36931
                } else {
                    7391
                }
            }
            3639 if self.level >= 86 && self.field_remaining() > 0 && !self.field_detonated => {
                25755
            }
            25756 => 25755,
            _ => id,
        };
        action(effective)
    }

    pub fn combo_for(&self, action: &Action) -> bool {
        let wanted = match action.effect {
            Effect::Syphon => Combo::Blade,
            Effect::Souleater => Combo::Syphon,
            Effect::Stalwart => Combo::Unleash,
            _ => return false,
        };
        self.now() < self.combo_until && self.combo == wanted
    }

    fn cooldown_group(action: &Action) -> usize {
        match action.effect {
            Effect::Darkside => 1,
            Effect::Delirium => 9,
            Effect::Carve | Effect::Drain => 18,
            Effect::Wall | Effect::Vigil => 28,
            Effect::Grit | Effect::ReleaseGrit => 27,
            _ => match action.anim_id {
                0 => 44,
                slot => (slot - 704001) as usize,
            },
        }
    }

    fn charge_pool(&self, effect: Effect) -> Option<ChargePool> {
        match effect {
            Effect::Dash => Some(self.dash),
            Effect::Oblation => Some(self.oblation),
            Effect::Shadowbringer => Some(self.shadowbringer),
            _ => None,
        }
    }

    pub fn availability(&self, action: &Action, dark_arts: bool) -> Availability {
        use Effect::*;
        let now = self.now();
        let stacks = self.delirium().0;
        let mut result = Availability {
            remaining_ms: if action.gcd {
                u64::from(self.gcd_remaining())
            } else {
                self.cooldowns[Self::cooldown_group(action)].saturating_sub(now)
            },
            mp_cost: match action.effect {
                Tbn => 3_000,
                Darkside if !dark_arts => 3_000,
                _ => 0,
            },
            blood_cost: if action.effect == Blood && stacks == 0 {
                50
            } else {
                0
            },
            locked: action.level > self.level,
            gated: match action.effect {
                Shadowbringer => self.darkside_remaining() == 0,
                Disesteem => self.disesteem_remaining() == 0,
                Detonate => self.field_remaining() == 0 || self.field_detonated,
                DeliriumHit => stacks == 0,
                _ => false,
            },
            ..Availability::default()
        };
        if let Some(pool) = self.charge_pool(action.effect) {
            result.max_charges = 2;
            result.charges = pool.available(now, u64::from(action.recast_ms), result.max_charges);
            result.remaining_ms = pool.next_in(now, u64::from(action.recast_ms));
        }
        result
    }

    pub fn fray_damage_mult(&self) -> f32 {
        (if self.darkside_remaining() > 0 {
            1.10
        } else {
            1.0
        }) * kit_balance_mult(self.level)
            * self.preset.damage_multiplier()
    }

    pub fn prepare(&self, action: &'static Action, dark_arts: bool) -> Option<Prepared> {
        let a = self.availability(action, dark_arts);
        if a.locked
            || a.gated
            || self.mp < a.mp_cost
            || self.blood < a.blood_cost
            || (a.max_charges > 0 && a.charges == 0)
            || (a.max_charges == 0 && a.remaining_ms > 0)
        {
            return None;
        }
        Some(Prepared {
            action,
            combo: self.combo_for(action),
            mp_cost: a.mp_cost,
            blood_cost: a.blood_cost,
            damage_mult: self.fray_damage_mult(),
        })
    }

    pub fn commit(&mut self, prepared: Prepared, dark_arts_spent: bool) {
        use Effect::*;
        let skill = prepared.action;
        let effect = skill.effect;
        let now = self.now();
        self.mp -= if effect == Darkside && dark_arts_spent {
            0
        } else {
            prepared.mp_cost
        };
        self.blood -= prepared.blood_cost;
        match effect {
            Dash => self.dash.spend(now, u64::from(skill.recast_ms)),
            Oblation => self.oblation.spend(now, u64::from(skill.recast_ms)),
            Shadowbringer => self.shadowbringer.spend(now, u64::from(skill.recast_ms)),
            _ if skill.gcd => self.gcd_until = now + GCD_MS,
            _ => self.cooldowns[Self::cooldown_group(skill)] = now + u64::from(skill.recast_ms),
        }
        match effect {
            Blade => {
                self.combo = Combo::Blade;
                self.combo_until = now + COMBO_MS;
            }
            Syphon if prepared.combo => {
                self.gain_mp(600);
                self.combo = Combo::Syphon;
                self.combo_until = now + COMBO_MS;
            }
            Unleash => {
                self.combo = Combo::Unleash;
                self.combo_until = now + COMBO_MS;
            }
            Souleater | Stalwart => {
                if prepared.combo {
                    self.gain_blood(20);
                    if effect == Stalwart {
                        self.gain_mp(600);
                    }
                }
                self.combo = Combo::None;
            }
            Syphon => self.combo = Combo::None,
            Delirium => {
                self.delirium_until = now + 15_000;
                self.delirium_stacks = 3;
                self.blood_weapon_stacks = 3;
                self.scarlet_step = 0;
            }
            Blood | DeliriumHit if self.delirium().0 > 0 => {
                self.delirium_stacks -= 1;
                if matches!(skill.hit.action_id, 36928..=36930) {
                    self.scarlet_step = (self.scarlet_step + 1) % 3;
                }
            }
            Darkside => {
                self.darkside_until =
                    now + u64::from((self.darkside_remaining() + 30_000).min(60_000))
            }
            Field => {
                self.field_until = now + 15_000;
                self.field_detonated = false;
            }
            Detonate => self.field_detonated = true,
            Grit | ReleaseGrit => self.grit = effect == Grit,
            Summon => {
                self.shadow_until = now + 20_000;
                if self.level >= 100 {
                    self.disesteem_until = now + 30_000;
                }
            }
            Disesteem => self.disesteem_until = 0,
            _ => {}
        }
    }

    pub fn hit_reward(&self, prepared: Prepared) -> Option<TankHitReward> {
        use Effect::*;
        let mut reward = TankHitReward::default();
        let action = prepared.action;
        match action.effect {
            Unmend => {
                reward.enmity_multiplier = self.preset.enmity_multiplier();
                if self.level >= 84 {
                    reward.dash_reduction_ms = 5_000;
                }
            }
            Souleater if prepared.combo => reward.heal_fraction = 0.05,
            Carve | Drain => {
                reward.mp = 600;
                reward.heal_fraction = 500.0 / 6000.0;
            }
            DeliriumHit => reward.mp = 200,
            Blood if prepared.blood_cost == 0 => reward.mp = 200,
            _ => {}
        }
        if action.gcd && self.blood_weapon().0 > 0 {
            reward.blood_weapon = true;
            reward.mp += 600;
            if self.level >= 62 {
                reward.blood = 10;
            }
        }
        (reward.mp > 0
            || reward.blood > 0
            || reward.enmity_multiplier > 0.0
            || reward.heal_fraction > 0.0)
            .then_some(reward)
    }

    pub fn confirm_hit(&mut self, reward: TankHitReward) {
        if reward.blood_weapon && self.blood_weapon().0 > 0 {
            self.blood_weapon_stacks -= 1;
        }
        self.gain_mp(reward.mp);
        self.gain_blood(reward.blood);
        self.dash
            .reduce(self.now(), u64::from(reward.dash_reduction_ms));
    }
}
