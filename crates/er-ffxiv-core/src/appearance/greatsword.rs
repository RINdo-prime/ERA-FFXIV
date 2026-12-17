//! Keep the installed Model 0 on the same hand anchor across both right-hand stances.
use eldenring::cs::{SoloParamRepository, WepAbsorpPosParam};
use eldenring::fd4::ParamFile;
use eldenring::param::WEP_ABSORP_POS_PARAM_ST;
use fromsoftware_shared::FromStatic;
use parking_lot::Mutex;

use crate::weapon_detect::{read_active_weapon_absorp_param_id, safe_solo_param_file_mut};

struct Snapshot {
    table: usize,
    row: u32,
    both: i16,
}

static SAVED: Mutex<Option<Snapshot>> = Mutex::new(None);

/// Some(true) indicates a write, Some(false) an already installed override.
pub(super) fn install() -> Option<bool> {
    unsafe {
        let row_id = read_active_weapon_absorp_param_id()?;
        let mut saved = SAVED.lock();
        let repo = SoloParamRepository::instance_mut().ok()?;
        let table = safe_solo_param_file_mut::<WepAbsorpPosParam>(repo)?;
        let identity = std::ptr::from_mut::<ParamFile>(table) as usize;
        if let Some(original) = saved.as_ref() {
            if original.table == identity {
                return (original.row == row_id).then_some(false);
            }
            *saved = None;
        }
        let row = table.get_row_by_id_mut::<WEP_ABSORP_POS_PARAM_ST>(row_id)?;
        if row.right_0() != 20 || row.both_0() != 24 {
            return None;
        }
        *saved = Some(Snapshot { table: identity, row: row_id, both: row.both_0() });
        row.set_both_0(20);
        Some(true)
    }
}

pub(super) fn restore() -> bool {
    let mut saved = SAVED.lock();
    let Some(original) = saved.as_ref() else { return false };
    unsafe {
        let Ok(repo) = SoloParamRepository::instance_mut() else { return false };
        let Some(table) = safe_solo_param_file_mut::<WepAbsorpPosParam>(repo) else { return false };
        if std::ptr::from_mut::<ParamFile>(table) as usize == original.table {
            let Some(row) = table.get_row_by_id_mut::<WEP_ABSORP_POS_PARAM_ST>(original.row) else { return false };
            if row.both_0() == 20 {
                row.set_both_0(original.both);
            }
        }
    }
    *saved = None;
    true
}
