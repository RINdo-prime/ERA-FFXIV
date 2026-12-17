use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};

use eldenring::cs::{EquipParamWeapon, SoloParamRepository};
use eldenring::fd4::ParamFile;
use eldenring::param::EQUIP_PARAM_WEAPON_ST;
use fromsoftware_shared::FromStatic;
use parking_lot::Mutex;

use crate::weapon_detect::{safe_solo_param_file_mut, WEP_TYPE_SEAL};
use crate::{appearance, logging};

type SfxIds = [i32; 4];
const MUTED: SfxIds = [-1; 4];

static SCHOLAR_ACTIVE: AtomicBool = AtomicBool::new(false);
static OVERRIDE: Mutex<SealSfxOverride> = Mutex::new(SealSfxOverride {
    table: 0,
    suppressed: false,
    saved: Vec::new(),
});

#[derive(Default)]
struct SealSfxOverride {
    table: usize,
    suppressed: bool,
    saved: Vec<(u32, SfxIds)>,
}

impl SealSfxOverride {
    fn suppress<'a>(&mut self, rows: impl Iterator<Item = (u32, &'a mut EQUIP_PARAM_WEAPON_ST)>) {
        if self.suppressed {
            return;
        }
        for (id, row) in rows.filter(|(_, row)| row.wep_type() == WEP_TYPE_SEAL) {
            let current = [
                row.resident_sfx_id_1(),
                row.resident_sfx_id_2(),
                row.resident_sfx_id_3(),
                row.resident_sfx_id_4(),
            ];
            // Record the original before writing, including on a retry after partial progress.
            if !self.saved.iter().any(|(saved_id, _)| *saved_id == id) {
                self.saved.push((id, current));
            }
            if current != MUTED {
                write_sfx(row, MUTED);
            }
        }
        self.suppressed = true;
    }

    fn restore(&mut self, mut restore_row: impl FnMut(u32, SfxIds) -> bool) {
        self.suppressed = false;
        self.saved.retain(|&(id, ids)| !restore_row(id, ids));
    }
}

fn write_sfx(row: &mut EQUIP_PARAM_WEAPON_ST, [one, two, three, four]: SfxIds) {
    row.set_resident_sfx_id_1(one);
    row.set_resident_sfx_id_2(two);
    row.set_resident_sfx_id_3(three);
    row.set_resident_sfx_id_4(four);
}

pub(crate) fn set_scholar_seal_sfx_active(active: bool) {
    SCHOLAR_ACTIVE.store(active, Ordering::Release);
}

pub(super) fn scholar_active() -> bool {
    SCHOLAR_ACTIVE.load(Ordering::Acquire)
}

// Runtime callers use the single-threaded character and title-menu tasks.
fn sync(active: bool) -> Option<usize> {
    panic::catch_unwind(AssertUnwindSafe(|| {
        let mut state = OVERRIDE.lock();
        if !active && !state.suppressed && state.saved.is_empty() {
            return None;
        }
        let repo = unsafe { SoloParamRepository::instance_mut().ok()? };
        let table = unsafe { safe_solo_param_file_mut::<EquipParamWeapon>(repo)? };
        let identity = std::ptr::from_mut::<ParamFile>(table) as usize;
        if state.table != identity {
            // A newly loaded table already carries its own original values.
            *state = SealSfxOverride {
                table: identity,
                ..Default::default()
            };
        }
        if active {
            if state.suppressed {
                return None;
            }
            state.suppress(unsafe { table.rows_mut::<EQUIP_PARAM_WEAPON_ST>() });
            Some(state.saved.len())
        } else {
            let before = state.saved.len();
            state.restore(|id, original| {
                let Some(row) = (unsafe { table.get_row_by_id_mut::<EQUIP_PARAM_WEAPON_ST>(id) })
                else {
                    return false;
                };
                write_sfx(row, original);
                true
            });
            Some(before - state.saved.len())
        }
    }))
    .ok()
    .flatten()
}

pub(super) fn sync_in_simulation(active: bool) {
    if let Some(rows) = sync(active).filter(|&rows| rows != 0) {
        let refreshed = appearance::refresh_weapon_attach();
        logging::log_info(&format!(
            "Scholar seal resident SFX: active={active} rows={rows} refreshed={refreshed}"
        ));
    }
}

/// Restore the active in-memory override on explicit DLL unload.
pub fn restore_scholar_seal_sfx_on_detach() {
    let _ = sync(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(wep_type: u16, ids: SfxIds) -> EQUIP_PARAM_WEAPON_ST {
        // PARAM data is a C-layout record of integers/floats and byte arrays.
        let mut row: EQUIP_PARAM_WEAPON_ST = unsafe { std::mem::zeroed() };
        row.set_wep_type(wep_type);
        write_sfx(&mut row, ids);
        row
    }

    fn sfx(row: &EQUIP_PARAM_WEAPON_ST) -> SfxIds {
        [
            row.resident_sfx_id_1(),
            row.resident_sfx_id_2(),
            row.resident_sfx_id_3(),
            row.resident_sfx_id_4(),
        ]
    }

    #[test]
    fn all_seal_rows_are_muted_once_and_restored_with_all_four_original_fields() {
        let originals = [
            [490000, -1, 5, 7],
            [490000, -1, -1, -1],
            [490080, 8, 9, 10],
            [11, 12, 13, 14],
            MUTED,
        ];
        let mut rows = [
            (34000000, fixture(WEP_TYPE_SEAL, originals[0])),
            (34000025, fixture(WEP_TYPE_SEAL, originals[1])),
            (34070010, fixture(WEP_TYPE_SEAL, originals[2])),
            (9000000, fixture(13, originals[3])),
            (34100010, fixture(WEP_TYPE_SEAL, originals[4])),
        ];
        let mut state = SealSfxOverride::default();
        for _ in 0..2 {
            state.suppress(rows.iter_mut().map(|(id, row)| (*id, row)));
            assert_eq!(state.saved.len(), 4);
            assert_eq!(
                rows.each_ref().map(|(_, row)| sfx(row)),
                [MUTED, MUTED, MUTED, originals[3], MUTED]
            );
        }
        // A temporarily unavailable upgrade row must still be restored on the next attempt.
        state.restore(|id, ids| {
            let row = rows
                .iter_mut()
                .find(|(key, _)| *key == id && id != 34000025);
            row.is_some_and(|(_, row)| {
                write_sfx(row, ids);
                true
            })
        });
        assert_eq!(state.saved, [(34000025, originals[1])]);
        state.restore(|id, ids| {
            let row = rows.iter_mut().find(|(key, _)| *key == id).unwrap();
            write_sfx(&mut row.1, ids);
            true
        });
        assert!(state.saved.is_empty());
        assert_eq!(rows.each_ref().map(|(_, row)| sfx(row)), originals);
    }
}
