//! Costume routes and player-private renderer visibility masks.

use crate::plugin::JobId;

pub(super) const PART_COUNT: usize = 5;
pub(super) type HideMask = [u32; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(super) enum Part {
    Weapon,
    Head,
    Body,
    Hands,
    Legs,
}

impl Part {
    pub(super) const ALL: [Self; PART_COUNT] = [
        Self::Weapon,
        Self::Head,
        Self::Body,
        Self::Hands,
        Self::Legs,
    ];

    pub(super) const fn resource_slot(self) -> usize {
        match self {
            Self::Weapon => 7,
            _ => self as usize,
        }
    }

    pub(super) const fn destinations(self) -> &'static [usize] {
        match self {
            Self::Weapon => &[11, 12, 13, 14],
            Self::Head => &[2],
            Self::Body => &[3],
            Self::Hands => &[4],
            Self::Legs => &[5],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProjectionScope {
    Weapon,
    Outfit,
    Armor,
}

impl ProjectionScope {
    pub(super) const fn for_body_type(gender: u8) -> Self {
        // The 1.16 native parts filename builder selects M_ for nonzero gender.
        if gender != 0 {
            Self::Outfit
        } else {
            Self::Weapon
        }
    }

    pub(super) const fn for_job_and_body_type(job: JobId, gender: u8) -> Self {
        // Scholar's codex and the timed armor layer have independent lifetimes.
        if matches!(job, JobId::Scholar | JobId::DarkKnight) {
            Self::Weapon
        } else {
            Self::for_body_type(gender)
        }
    }

    pub(super) fn parts(self) -> &'static [Part] {
        match self {
            Self::Weapon => &Part::ALL[..1],
            Self::Outfit => &Part::ALL,
            Self::Armor => &Part::ALL[1..],
        }
    }
}

pub(super) fn asset_path(job: JobId, part: Part) -> &'static str {
    let paths = match job {
        JobId::Samurai => [
            "parts:/wp_a_9550.partsbnd",
            "parts:/hd_m_9360.partsbnd",
            "parts:/bd_m_9360.partsbnd",
            "parts:/am_m_9360.partsbnd",
            "parts:/lg_m_9360.partsbnd",
        ],
        JobId::RedMage => [
            "parts:/wp_a_9250.partsbnd",
            "parts:/hd_m_9378.partsbnd",
            "parts:/bd_m_9378.partsbnd",
            "parts:/am_m_9378.partsbnd",
            "parts:/lg_m_9378.partsbnd",
        ],
        JobId::Scholar => [
            "parts:/wp_a_9330.partsbnd",
            "",
            "",
            "",
            "",
        ],
        JobId::DarkKnight => ["parts:/wp_a_9450.partsbnd", "", "", "", ""],
        JobId::VanillaFallback => {
            unreachable!("job has no active native part projection")
        }
    };
    let path = paths[part as usize];
    debug_assert!(!path.is_empty(), "job {job:?} has no projected asset for {part:?}");
    path
}

const fn hide_groups(groups: &[usize]) -> HideMask {
    let mut mask = [0; 4];
    let mut index = 0;
    while index < groups.len() {
        let group = groups[index];
        mask[3 - group / 32] |= 1 << (group % 32);
        index += 1;
    }
    mask
}

// The hair and face are part of both hats, with the stock #04 neck completing the seam.
// The other masks use the verified 1360 donor visibility groups for neck/limb joins.
const HEAD_MASK: HideMask = hide_groups(&[
    0, 1, 2, 3, 17, 23, 32, 33, 34, 37, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 75, 76, 78, 79, 80,
    95,
]);
const BODY_MASK: HideMask = [0, 0x0000_225c, 0x0bb5_ee00, 0x0038_03e0];
const HAND_MASK: HideMask = [0x0000_0500, 0, 0, 0xb504_2800];
const LEG_MASK: HideMask = [0x0000_3a00, 0x0000_0100, 0, 0x0009_d000];

pub(super) fn seraphism_mask(part: Part) -> HideMask {
    match part {
        // The bundled WoL face and torso skin replace the native neck too.
        Part::Head => {
            let mut mask = HEAD_MASK;
            mask[3] |= hide_groups(&[4])[3];
            mask
        }
        Part::Body => hide_groups(&[5, 6, 7, 8, 9, 10]),
        Part::Hands => HAND_MASK,
        // The robe includes its shoes, so hide native legs and feet.
        Part::Legs => hide_groups(&[12, 14, 15, 16, 17, 18]),
        Part::Weapon => unreachable!("Seraphism never replaces a weapon"),
    }
}

pub(super) fn education_mask(part: Part) -> HideMask {
    match part {
        Part::Head => seraphism_mask(part),
        Part::Body => std::array::from_fn(|word| BODY_MASK[word] | hide_groups(&[10])[word]),
        Part::Hands => HAND_MASK,
        Part::Legs => std::array::from_fn(|word| LEG_MASK[word] | seraphism_mask(part)[word]),
        Part::Weapon => unreachable!("Education never replaces a weapon"),
    }
}

pub(super) fn chaos_parts(show_helmet: bool) -> &'static [Part] {
    if show_helmet {
        &Part::ALL[1..]
    } else {
        &Part::ALL[2..]
    }
}

pub(super) fn chaos_asset_path(male: bool, part: Part) -> String {
    let sex = if male { "m" } else { "f" };
    let prefix = match part {
        Part::Head => "hd",
        Part::Body => "bd",
        Part::Hands => "am",
        Part::Legs => "lg",
        Part::Weapon => unreachable!("Chaos armor does not own the weapon slot"),
    };
    format!("parts:/{prefix}_{sex}_9370.partsbnd")
}

/// Chaos AF2 (e0264) masks: closed Burgeonet hides face/hair inside the visor while preserving `#04`
/// native neck; disabling the helmet skips `Part::Head` entirely so the player's sculpted face/hair stay native.
pub(super) fn chaos_mask(part: Part) -> HideMask {
    match part {
        Part::Head => HEAD_MASK,
        Part::Body => std::array::from_fn(|word| BODY_MASK[word] | hide_groups(&[10])[word]),
        Part::Hands => HAND_MASK,
        Part::Legs => std::array::from_fn(|word| LEG_MASK[word] | seraphism_mask(part)[word]),
        Part::Weapon => unreachable!("Chaos armor never replaces a weapon"),
    }
}

pub(super) fn projected_mask(part: Part, baseline: HideMask) -> HideMask {
    match part {
        Part::Weapon => baseline,
        Part::Head => HEAD_MASK,
        Part::Body => BODY_MASK,
        Part::Hands => HAND_MASK,
        Part::Legs => LEG_MASK,
    }
}

pub(super) fn all_parts_ready(scope: ProjectionScope, ready: [bool; PART_COUNT]) -> bool {
    scope.parts().iter().all(|&part| ready[part as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seraphism_hides_native_skin_covered_by_each_replacement() {
        assert_eq!(
            seraphism_mask(Part::Head),
            std::array::from_fn(|word| HEAD_MASK[word] | hide_groups(&[4])[word])
        );
        assert_eq!(
            seraphism_mask(Part::Body),
            hide_groups(&[5, 6, 7, 8, 9, 10])
        );
        assert_eq!(seraphism_mask(Part::Hands), HAND_MASK);
        assert_eq!(
            seraphism_mask(Part::Legs),
            hide_groups(&[12, 14, 15, 16, 17, 18])
        );
    }

    #[test]
    fn native_male_body_loads_each_jobs_full_outfit() {
        let scope = ProjectionScope::for_body_type(1);
        assert_eq!(scope, ProjectionScope::Outfit);
        for (job, expected) in [
            (
                JobId::Samurai,
                [
                    "parts:/wp_a_9550.partsbnd",
                    "parts:/hd_m_9360.partsbnd",
                    "parts:/bd_m_9360.partsbnd",
                    "parts:/am_m_9360.partsbnd",
                    "parts:/lg_m_9360.partsbnd",
                ],
            ),
            (
                JobId::RedMage,
                [
                    "parts:/wp_a_9250.partsbnd",
                    "parts:/hd_m_9378.partsbnd",
                    "parts:/bd_m_9378.partsbnd",
                    "parts:/am_m_9378.partsbnd",
                    "parts:/lg_m_9378.partsbnd",
                ],
            ),
        ] {
            assert!(scope
                .parts()
                .iter()
                .map(|&part| asset_path(job, part))
                .eq(expected));
        }
        assert_eq!(ProjectionScope::for_body_type(0), ProjectionScope::Weapon);
        assert_eq!(ProjectionScope::for_body_type(2), ProjectionScope::Outfit);
        assert_eq!(
            ProjectionScope::for_body_type(u8::MAX),
            ProjectionScope::Outfit
        );
        for gender in [0u8, 1, 2, u8::MAX] {
            let sch_scope = ProjectionScope::for_job_and_body_type(JobId::Scholar, gender);
            assert_eq!(sch_scope, ProjectionScope::Weapon);
            assert_eq!(sch_scope.parts(), &[Part::Weapon]);
            assert_eq!(
                asset_path(JobId::Scholar, Part::Weapon),
                "parts:/wp_a_9330.partsbnd"
            );
        }
    }

    #[test]
    fn outfit_waits_for_each_native_part_before_installing() {
        assert!(all_parts_ready(ProjectionScope::Outfit, [true; PART_COUNT]));
        for absent in 0..PART_COUNT {
            let mut ready = [true; PART_COUNT];
            ready[absent] = false;
            assert!(!all_parts_ready(ProjectionScope::Outfit, ready));
        }
        assert!(all_parts_ready(
            ProjectionScope::for_body_type(0),
            [true, false, false, false, false],
        ));
    }

    #[test]
    fn outfit_head_hides_native_face_and_hair_but_preserves_neck() {
        let mut worn = [0; 4];
        for &part in ProjectionScope::Outfit.parts() {
            let mask = projected_mask(part, [0; 4]);
            for (combined, word) in worn.iter_mut().zip(mask) {
                *combined |= word;
            }
        }
        for face_group in [0, 1, 2, 3, 17, 32, 33, 37, 60, 95] {
            let required = hide_groups(&[face_group]);
            assert!(worn
                .into_iter()
                .zip(required)
                .all(|(have, bit)| have & bit == bit));
        }
        assert_eq!(worn[3] & (1 << 4), 0);
    }

    #[test]
    fn chaos_paths_and_helmet_toggle_preserve_native_neck_and_face_when_hidden() {
        for (male, sex) in [(true, "m"), (false, "f")] {
            assert_eq!(chaos_asset_path(male, Part::Head), format!("parts:/hd_{sex}_9370.partsbnd"));
            assert_eq!(chaos_asset_path(male, Part::Body), format!("parts:/bd_{sex}_9370.partsbnd"));
            assert_eq!(chaos_asset_path(male, Part::Hands), format!("parts:/am_{sex}_9370.partsbnd"));
            assert_eq!(chaos_asset_path(male, Part::Legs), format!("parts:/lg_{sex}_9370.partsbnd"));
        }
        assert_eq!(chaos_parts(true), &[Part::Head, Part::Body, Part::Hands, Part::Legs]);
        assert_eq!(chaos_parts(false), &[Part::Body, Part::Hands, Part::Legs]);
        // Both helmet-on and helmet-off keep native #04 neck visible.
        assert_eq!(chaos_mask(Part::Head)[3] & (1 << 4), 0);
        assert_eq!(chaos_mask(Part::Body)[3] & (1 << 4), 0);
        // Helmet-off never hides native face/head groups 0..=3.
        let mut hidden_only = [0u32; 4];
        for &part in chaos_parts(false) {
            let mask = chaos_mask(part);
            for (dst, word) in hidden_only.iter_mut().zip(mask) {
                *dst |= word;
            }
        }
        assert_eq!(hidden_only[3] & 0b1111, 0);
    }
}
