//! CN SqPack Action metadata and W09a-recovered release slots.
//!
//! The checked source projection is tests/data/W09b-red-mage-source.tsv.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActionData {
    pub id: u32,
    pub name: &'static str,
    pub icon: u32,
    pub category: u8,
    pub level: u8,
    pub cast_100ms: u16,
    pub recast_100ms: u16,
    pub cost_type: u8,
    pub cost: u16,
    pub cooldown: u8,
    pub charges: u8,
    pub range: i8,
    pub area: u8,
    pub cast_type: u8,
    pub width: u8,
    pub release_slots: &'static [i32],
}

impl ActionData {
    pub fn cast_secs(self) -> f32 {
        f32::from(self.cast_100ms) * 0.1
    }

    pub fn recast_secs(self) -> f32 {
        f32::from(self.recast_100ms) * 0.1
    }

    pub const fn mp_cost(self) -> u32 {
        if self.cost_type == 3 {
            self.cost as u32 * 100
        } else {
            0
        }
    }

    pub const fn is_ability(self) -> bool {
        self.category == 4
    }
}

macro_rules! actions {
    ($(
        $id:literal, $name:literal, $icon:literal, $category:literal, $level:literal,
        $cast:literal, $recast:literal, $cost_type:literal, $cost:literal, $cooldown:literal,
        $charges:literal, $range:literal, $area:literal, $cast_type:literal, $width:literal,
        [$($slot:literal),*];
    )*) => {
        pub(crate) const ALL: &[ActionData] = &[$(ActionData {
            id: $id, name: $name, icon: $icon, category: $category, level: $level,
            cast_100ms: $cast, recast_100ms: $recast, cost_type: $cost_type, cost: $cost,
            cooldown: $cooldown, charges: $charges, range: $range, area: $area,
            cast_type: $cast_type, width: $width, release_slots: &[$($slot),*],
        }),*];
    };
}

// Action, name, icon, category, level, cast, recast, cost type/value, cooldown,
// charges, range, area, cast shape/width and reviewed W09a clip variants.
actions! {
    203, "苍穹破碎", 103, 9, 0, 20, 0, 11, 0, 0, 0, 25, 8, 2, 0, [702005];
    204, "星体风暴", 103, 9, 0, 30, 0, 11, 0, 0, 0, 25, 10, 2, 0, [702006];
    7503, "摇荡", 3202, 2, 2, 20, 25, 3, 2, 58, 0, 25, 0, 1, 0, [702007];
    7504, "回刺", 3201, 3, 1, 0, 25, 0, 0, 58, 0, -1, 0, 1, 0, [702008];
    7505, "赤闪雷", 3203, 2, 4, 50, 25, 3, 3, 58, 0, 25, 0, 1, 0, [702009];
    7506, "短兵相接", 3204, 4, 6, 0, 350, 0, 0, 11, 2, 25, 0, 1, 0, [702010];
    7507, "赤疾风", 3205, 2, 10, 50, 25, 3, 3, 58, 0, 25, 0, 1, 0, [702009];
    7509, "散碎", 3207, 2, 15, 50, 25, 3, 4, 58, 0, 25, 5, 2, 0, [702011];
    7510, "赤火炎", 3208, 2, 26, 20, 25, 3, 2, 58, 0, 25, 0, 1, 0, [702012];
    7511, "赤飞石", 3209, 2, 30, 20, 25, 3, 2, 58, 0, 25, 0, 1, 0, [702012];
    7512, "交击斩", 3210, 3, 35, 0, 25, 0, 0, 58, 0, -1, 0, 1, 0, [702013];
    7513, "划圆斩", 3215, 3, 52, 0, 25, 0, 0, 58, 0, 8, 8, 3, 0, [702014];
    7514, "赤治疗", 3216, 2, 54, 20, 25, 3, 5, 58, 0, 30, 0, 1, 0, [702015];
    7515, "移转", 3211, 4, 40, 0, 350, 0, 0, 10, 2, 5, 0, 1, 0, [702016];
    7516, "连攻", 3213, 3, 50, 0, 25, 0, 0, 58, 0, -1, 0, 1, 0, [702017];
    7517, "飞刺", 3212, 4, 45, 0, 250, 0, 0, 5, 0, 25, 0, 1, 0, [702018];
    7518, "促进", 3214, 4, 50, 0, 550, 0, 0, 20, 1, 0, 0, 1, 0, [702019];
    7519, "六分反击", 3217, 4, 56, 0, 450, 0, 0, 8, 0, 25, 6, 2, 0, [702020];
    7520, "鼓励", 3218, 4, 58, 0, 1200, 0, 0, 21, 0, 0, 30, 2, 0, [702021];
    7521, "魔元化", 3219, 4, 60, 0, 1100, 0, 0, 22, 0, 0, 0, 1, 0, [702022];
    7523, "赤复活", 3221, 2, 64, 100, 25, 3, 24, 58, 0, 30, 0, 1, 0, [702015];
    7524, "震荡", 3220, 2, 62, 20, 25, 3, 2, 58, 0, 25, 0, 1, 0, [702007];
    7525, "赤核爆", 3223, 2, 68, 0, 25, 78, 4, 58, 0, 25, 5, 2, 0, [702023];
    7526, "赤神圣", 3224, 2, 70, 0, 25, 78, 4, 58, 0, 25, 5, 2, 0, [702024];
    7527, "魔回刺", 3225, 3, 1, 0, 15, 43, 20, 58, 0, -1, 0, 1, 0, [702025];
    7528, "魔交击斩", 3226, 3, 35, 0, 15, 43, 15, 58, 0, -1, 0, 1, 0, [702026];
    7529, "魔连攻", 3227, 3, 50, 0, 22, 43, 15, 58, 0, -1, 0, 1, 0, [702027];
    7530, "魔划圆斩·一段", 3228, 3, 52, 0, 15, 43, 20, 58, 0, 8, 8, 3, 0, [702028];
    7559, "沉稳咏唱", 869, 4, 44, 0, 1200, 0, 0, 49, 0, 0, 0, 1, 0, [702029, 702053, 702054, 702055];
    7560, "昏乱", 861, 4, 8, 0, 900, 0, 0, 47, 0, 25, 0, 1, 0, [702030, 702056, 702057, 702058];
    7561, "即刻咏唱", 866, 4, 18, 0, 600, 0, 0, 44, 0, 0, 0, 1, 0, [702031, 702059, 702060, 702061];
    7562, "醒梦", 865, 4, 14, 0, 600, 0, 0, 45, 0, 0, 0, 1, 0, [702032, 702062, 702063, 702064];
    7862, "赤红灾变", 103, 9, 0, 45, 0, 11, 0, 0, 0, 25, 15, 2, 0, [702034];
    16524, "赤震雷", 3229, 2, 18, 20, 25, 3, 4, 58, 0, 25, 5, 2, 0, [702011];
    16525, "赤烈风", 3230, 2, 22, 20, 25, 3, 4, 58, 0, 25, 5, 2, 0, [702011];
    16526, "冲击", 3222, 2, 66, 50, 25, 3, 4, 58, 0, 25, 5, 2, 0, [702035];
    16527, "交剑", 3231, 4, 40, 0, 350, 0, 0, 10, 2, -1, 0, 1, 0, [702036];
    16528, "魔续斩", 3232, 3, 76, 0, 25, 43, 5, 58, 0, 25, 0, 1, 0, [702037];
    16529, "续斩", 3233, 3, 76, 0, 25, 0, 0, 58, 0, -1, 0, 1, 0, [702038];
    16530, "焦热", 3234, 2, 80, 0, 25, 3, 4, 58, 0, 25, 5, 2, 0, [702039];
    25855, "赤暴雷", 3235, 2, 82, 50, 25, 3, 3, 58, 0, 25, 0, 1, 0, [702040];
    25856, "赤暴风", 3236, 2, 82, 50, 25, 3, 3, 58, 0, 25, 0, 1, 0, [702040];
    25857, "抗死", 3237, 4, 86, 0, 1200, 0, 0, 19, 0, 0, 30, 2, 0, [702041];
    25858, "决断", 3238, 2, 90, 0, 25, 3, 4, 58, 0, 25, 25, 4, 4, [702042];
    25880, "催眠", 871, 2, 10, 25, 25, 3, 8, 58, 0, 30, 5, 2, 0, [702012];
    37002, "魔划圆斩·二段", 3239, 3, 52, 0, 15, 43, 15, 58, 0, 8, 8, 3, 0, [702045];
    37003, "魔划圆斩·三段", 3240, 3, 52, 0, 15, 43, 15, 58, 0, 8, 8, 3, 0, [702046];
    37004, "激荡", 3241, 2, 84, 20, 25, 3, 2, 58, 0, 25, 0, 1, 0, [702047];
    37005, "荆棘环绕", 3242, 4, 92, 0, 10, 10, 3876, 1, 0, 25, 5, 2, 0, [702048];
    37006, "显贵冲击", 3243, 2, 96, 0, 25, 3, 4, 58, 0, 25, 5, 2, 0, [702035];
    37007, "光芒四射", 3244, 4, 100, 0, 10, 10, 3878, 2, 0, 25, 5, 2, 0, [702049];
    45960, "魔回刺", 3225, 3, 1, 0, 15, 43, 20, 58, 0, 25, 0, 1, 0, [702050];
    45961, "魔交击斩", 3226, 3, 35, 0, 15, 43, 15, 58, 0, 25, 0, 1, 0, [702051];
    45962, "魔连攻", 3227, 3, 50, 0, 22, 43, 15, 58, 0, 25, 0, 1, 0, [702052];
}

pub(crate) fn action(id: u32) -> Option<&'static ActionData> {
    ALL.binary_search_by_key(&id, |entry| entry.id)
        .ok()
        .map(|index| &ALL[index])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_every_audited_cn_action_and_slot_variant() {
        let source = include_str!("../../../tests/data/W09b-red-mage-source.tsv");
        let rows: Vec<_> = source.lines().skip(1).collect();
        assert_eq!(rows.len(), 54);
        assert_eq!(ALL.len(), rows.len());
        for (row, data) in rows.into_iter().zip(ALL) {
            let fields: Vec<_> = row.split('\t').collect();
            assert_eq!(fields[0].parse::<u32>().unwrap(), data.id);
            assert_eq!(fields[1], data.name);
            assert_eq!(fields[16].parse::<u16>().unwrap(), data.cast_100ms);
            assert_eq!(fields[17].parse::<u16>().unwrap(), data.recast_100ms);
            let slots: Vec<_> = fields[23].split(',').map(|slot| {
                slot.strip_prefix("a000_").unwrap().parse::<i32>().unwrap()
            }).collect();
            assert_eq!(slots, data.release_slots);
        }
    }
}
