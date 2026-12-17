use std::time::{Duration, Instant};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShieldSnapshot {
    pub base_shield: i32,
    pub catalyze_shield: i32,
    pub total_shield: i32,
    pub max_hp: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldKind {
    BlackestNight,
    Galvanize,
    Catalyze,
    Seraphic,
}

#[derive(Debug, Clone, Copy)]
struct Layer {
    hp: i32,
    expires: Instant,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ShieldPool {
    blackest_night: Option<Layer>,
    base: Option<Layer>,
    catalyze: Option<Layer>,
    seraphic: Option<Layer>,
}

impl ShieldPool {
    fn layer_mut(&mut self, kind: ShieldKind) -> &mut Option<Layer> {
        match kind {
            ShieldKind::BlackestNight => &mut self.blackest_night,
            ShieldKind::Galvanize => &mut self.base,
            ShieldKind::Catalyze => &mut self.catalyze,
            ShieldKind::Seraphic => &mut self.seraphic,
        }
    }

    pub fn grant(&mut self, kind: ShieldKind, hp: i32, duration: Duration, now: Instant) {
        self.grant_until(kind, hp, now + duration, now);
    }

    pub fn grant_until(&mut self, kind: ShieldKind, hp: i32, expires: Instant, now: Instant) {
        let layer = self.layer_mut(kind);
        if hp > 0 && expires > now && layer.is_none_or(|old| old.expires <= now || hp >= old.hp) {
            *layer = Some(Layer { hp, expires });
        }
    }

    pub fn galvanize(&self, now: Instant) -> Option<(i32, Instant)> {
        self.base
            .filter(|l| l.expires > now)
            .map(|l| (l.hp, l.expires))
    }

    pub fn remaining_secs(&self, kind: ShieldKind, now: Instant) -> f32 {
        let layer = match kind {
            ShieldKind::BlackestNight => self.blackest_night,
            ShieldKind::Galvanize => self.base,
            ShieldKind::Catalyze => self.catalyze,
            ShieldKind::Seraphic => self.seraphic,
        };
        layer.map_or(0.0, |l| {
            l.expires.saturating_duration_since(now).as_secs_f32()
        })
    }

    pub fn snapshot(&self, max_hp: i32, now: Instant) -> ShieldSnapshot {
        let hp = |layer: Option<Layer>| layer.filter(|l| l.expires > now).map_or(0, |l| l.hp);
        let base_shield = hp(self.base);
        let catalyze_shield = hp(self.catalyze);
        ShieldSnapshot {
            base_shield,
            catalyze_shield,
            total_shield: base_shield
                .saturating_add(catalyze_shield)
                .saturating_add(hp(self.seraphic))
                .saturating_add(hp(self.blackest_night)),
            max_hp,
        }
    }

    pub fn absorb(&mut self, damage: i32, now: Instant) -> i32 {
        self.absorb_hit(damage, now).0
    }

    fn absorb_hit(&mut self, damage: i32, now: Instant) -> (i32, bool) {
        let mut remaining = damage.max(0);
        let broke_blackest_night = self
            .blackest_night
            .is_some_and(|layer| now < layer.expires && remaining >= layer.hp);
        for layer in [
            &mut self.blackest_night,
            &mut self.base,
            &mut self.catalyze,
            &mut self.seraphic,
        ] {
            if let Some(shield) = layer.as_mut().filter(|l| l.expires > now) {
                let spent = remaining.min(shield.hp);
                shield.hp -= spent;
                remaining -= spent;
            }
            if layer.is_some_and(|l| l.hp == 0 || l.expires <= now) {
                *layer = None;
            }
        }
        (damage.max(0) - remaining, broke_blackest_night)
    }
}

/// Stack-local snapshot of the HP and shield that a single native hit can spend.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShieldHit {
    hp: i32,
    capacity: i64,
    ratio: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShieldSettlement {
    pub hp: i32,
    pub hp_damage: i32,
    pub absorbed: i32,
    pub broke_blackest_night: bool,
}

impl ShieldHit {
    pub fn new(hp: i32, shield: i32) -> Self {
        let capacity = i64::from(hp.max(0)) + i64::from(shield.max(0));
        let ratio = if hp > 0 && shield > 0 {
            (hp as f32 / capacity as f32).clamp(0.05, 1.0)
        } else {
            1.0
        };
        Self {
            hp,
            capacity,
            ratio,
        }
    }

    pub fn ratio(self) -> f32 {
        self.ratio
    }

    /// Use the integer threshold implied by the inverse rounding rule. At the 0.05 floor this
    /// can exceed actual HP. Give the native call this threshold so it makes the death decision.
    pub fn native_hp(self) -> i32 {
        ((self.capacity as f64 - 0.5) * f64::from(self.ratio)).ceil() as i32
    }

    pub fn settle(
        self,
        final_damage: i32,
        pool: &mut ShieldPool,
        now: Instant,
    ) -> ShieldSettlement {
        let raw = (f64::from(final_damage.max(0)) / f64::from(self.ratio)).round() as i64;
        self.settle_mitigated(raw, pool, now)
    }

    /// Settle damage already expressed in real HP after mitigation.
    pub fn settle_mitigated(
        self,
        damage: i64,
        pool: &mut ShieldPool,
        now: Instant,
    ) -> ShieldSettlement {
        let raw = damage.max(0);
        let (absorbed, broke_blackest_night) =
            pool.absorb_hit(raw.min(i64::from(i32::MAX)) as i32, now);
        let hp_damage = if raw >= self.capacity {
            *pool = ShieldPool::default();
            self.hp.max(0)
        } else {
            (raw - i64::from(absorbed)).clamp(0, i64::from(self.hp.max(0))) as i32
        };
        ShieldSettlement {
            hp: self.hp.max(0) - hp_damage,
            hp_damage,
            absorbed,
            broke_blackest_night,
        }
    }
}

#[cfg(test)]
mod tests;
