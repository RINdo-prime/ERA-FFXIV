//! Runtime read-only parser for authentic FFXIV `.uld` UI Layout Definitions (`W06a-R1` Gate b).
//!
//! Zero external crates, 100% bounds-checked: extracts `ashd` texture asset paths and `tphd`
//! sprite part rectangles directly from the user's local FFXIV SqPack (NEVER bundled or committed).

/// Texture asset entry declared in a `.uld` file's `ashd` chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UldAsset {
    pub id: u32,
    pub path: String,
}

/// Single sprite crop rectangle inside a `.uld` `tphd` part list (SD 1x pixel coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UldPart {
    pub tex_id: u32,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl UldPart {
    /// Convert SD `.uld` coordinates into `_hr1.tex` HD (2x) crop rectangle `(x, y, w, h)`.
    #[inline]
    pub const fn hr1_rect(self) -> (u32, u32, u32, u32) {
        (
            (self.x as u32) * 2,
            (self.y as u32) * 2,
            (self.w as u32) * 2,
            (self.h as u32) * 2,
        )
    }
}

/// Indexed list of sprite parts declared in a `.uld` `tphd` chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UldPartList {
    pub id: u32,
    pub parts: Vec<UldPart>,
}

/// Parsed `.uld` asset & part-list metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UldDocument {
    pub assets: Vec<UldAsset>,
    pub part_lists: Vec<UldPartList>,
}

impl UldDocument {
    /// Look up texture asset path by its `ashd` ID.
    pub fn asset_path(&self, tex_id: u32) -> Option<&str> {
        self.assets
            .iter()
            .find(|a| a.id == tex_id)
            .map(|a| a.path.as_str())
    }

    /// Resolve `(hr1_tex_path, x, y, w, h)` for `(part_list_id, part_index)` directly from `.uld`.
    pub fn resolve_part_hr1(
        &self,
        part_list_id: u32,
        part_index: usize,
    ) -> Option<(String, u32, u32, u32, u32)> {
        let list = self.part_lists.iter().find(|l| l.id == part_list_id)?;
        let part = *list.parts.get(part_index)?;
        let sd_path = self.asset_path(part.tex_id)?;
        let (x, y, w, h) = part.hr1_rect();
        if w == 0 || h == 0 {
            return None;
        }
        Some((to_hr1_tex_path(sd_path), x, y, w, h))
    }
}

/// Convert a `.uld` SD texture path (e.g. `ui/uld/TargetInfo.tex`) to its lowercase SqPack `_hr1`
/// HD path (`ui/uld/targetinfo_hr1.tex`).
pub fn to_hr1_tex_path(sd_path: &str) -> String {
    let lower = sd_path.trim().to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix("_hr1.tex") {
        format!("{stem}_hr1.tex")
    } else if let Some(stem) = lower.strip_suffix(".tex") {
        format!("{stem}_hr1.tex")
    } else {
        lower
    }
}

#[inline]
fn read_u16_le(b: &[u8], off: usize) -> Result<u16, String> {
    let slice = b
        .get(off..off + 2)
        .ok_or_else(|| format!("uld u16 out of bounds at 0x{off:x}"))?;
    Ok(u16::from_le_bytes(slice.try_into().unwrap()))
}

#[inline]
fn read_u32_le(b: &[u8], off: usize) -> Result<u32, String> {
    let slice = b
        .get(off..off + 4)
        .ok_or_else(|| format!("uld u32 out of bounds at 0x{off:x}"))?;
    Ok(u32::from_le_bytes(slice.try_into().unwrap()))
}

fn read_cstr_ascii(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// Parse an FFXIV `.uld` binary (`uldh` -> `atih` -> `ashd` + `tphd`) cleanly without panicking.
pub fn parse_uld(raw: &[u8]) -> Result<UldDocument, String> {
    if raw.len() < 16 {
        return Err(format!("uld file too short ({} bytes < 16)", raw.len()));
    }
    if &raw[0..4] != b"uldh" {
        return Err(format!(
            "invalid uld magic {:?} (expected b\"uldh\")",
            &raw[0..4]
        ));
    }

    let atkh_off = read_u32_le(raw, 8)? as usize;
    if atkh_off + 28 > raw.len() {
        return Err(format!("uld atkh header out of bounds at 0x{atkh_off:x}"));
    }
    if &raw[atkh_off..atkh_off + 4] != b"atkh" {
        return Err(format!(
            "invalid atkh magic {:?} at 0x{atkh_off:x}",
            &raw[atkh_off..atkh_off + 4]
        ));
    }

    let ashd_rel = read_u32_le(raw, atkh_off + 8)? as usize;
    let tphd_rel = read_u32_le(raw, atkh_off + 12)? as usize;
    let ashd_off = atkh_off.saturating_add(ashd_rel);
    let tphd_off = atkh_off.saturating_add(tphd_rel);

    // 1. Parse `ashd` (Asset Header): supports both v0100 (52B stride) and v0101 (56B stride).
    let mut assets = Vec::new();
    if ashd_rel > 0 && ashd_off + 16 <= raw.len() && &raw[ashd_off..ashd_off + 4] == b"ashd" {
        let ver = &raw[ashd_off + 4..ashd_off + 8];
        let count = read_u32_le(raw, ashd_off + 8)? as usize;
        let default_stride = if ver == b"0101" { 56usize } else { 52usize };
        let stride = if count > 0 && tphd_off > ashd_off + 16 {
            let computed = (tphd_off - (ashd_off + 16)) / count;
            if (48..=128).contains(&computed) {
                computed
            } else {
                default_stride
            }
        } else {
            default_stride
        };

        for i in 0..count {
            let entry_off = ashd_off + 16 + i * stride;
            if entry_off + 48 > raw.len() {
                break;
            }
            let id = read_u32_le(raw, entry_off)?;
            let path_len = 44.min(stride.saturating_sub(4));
            let path = read_cstr_ascii(&raw[entry_off + 4..entry_off + 4 + path_len]);
            if !path.is_empty() {
                assets.push(UldAsset { id, path });
            }
        }
    }

    // 2. Parse `tphd` (Texture Parts Header): exact SD UV rectangles per part list.
    let mut part_lists = Vec::new();
    if tphd_rel > 0 && tphd_off + 16 <= raw.len() && &raw[tphd_off..tphd_off + 4] == b"tphd" {
        let count = read_u32_le(raw, tphd_off + 8)? as usize;
        let mut cur = tphd_off + 16;
        for _ in 0..count {
            if cur + 12 > raw.len() {
                break;
            }
            let list_id = read_u32_le(raw, cur)?;
            let part_count = read_u32_le(raw, cur + 4)? as usize;
            let list_size = read_u32_le(raw, cur + 8)? as usize;
            if list_size < 12 || cur + list_size > raw.len() {
                break;
            }
            let mut parts = Vec::with_capacity(part_count.min(256));
            let mut pcur = cur + 12;
            for _ in 0..part_count {
                if pcur + 12 > cur + list_size {
                    break;
                }
                let tex_id = read_u32_le(raw, pcur)?;
                let x = read_u16_le(raw, pcur + 4)?;
                let y = read_u16_le(raw, pcur + 6)?;
                let w = read_u16_le(raw, pcur + 8)?;
                let h = read_u16_le(raw, pcur + 10)?;
                parts.push(UldPart { tex_id, x, y, w, h });
                pcur += 12;
            }
            part_lists.push(UldPartList { id: list_id, parts });
            cur += list_size;
        }
    }

    Ok(UldDocument { assets, part_lists })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ironworks::sqpack::{Install, SqPack};
    use ironworks::Ironworks;

    use super::*;
    use crate::ffxiv_assets::{normalize_ffxiv_root, DEFAULT_FFXIV_ROOT};

    #[test]
    fn parse_uld_rejects_short_and_corrupt_buffers_safely() {
        assert!(parse_uld(&[]).is_err());
        assert!(parse_uld(b"not_a_uld_file_at_all").is_err());
        let mut bad_atih = vec![0u8; 64];
        bad_atih[0..8].copy_from_slice(b"uldh0100");
        bad_atih[8..12].copy_from_slice(&16u32.to_le_bytes());
        assert!(parse_uld(&bad_atih).is_err());

        assert_eq!(
            to_hr1_tex_path("ui/uld/TargetInfo.tex"),
            "ui/uld/targetinfo_hr1.tex"
        );
        assert_eq!(
            to_hr1_tex_path("ui/uld/PartyList_GaugeCast.tex"),
            "ui/uld/partylist_gaugecast_hr1.tex"
        );
        assert_eq!(
            to_hr1_tex_path("ui/uld/Parameter_Gauge_hr1.tex"),
            "ui/uld/parameter_gauge_hr1.tex"
        );
    }

    #[test]
    fn parse_real_cn_target_and_castbar_ulds_if_present() {
        let root = normalize_ffxiv_root(Path::new(DEFAULT_FFXIV_ROOT));
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));

        // 1. TargetInfo.uld -> TargetInfo_hr1.tex (8 parts) + PartyList_GaugeCast_hr1.tex (3 parts)
        let ti_raw = iw.file::<Vec<u8>>("ui/uld/targetinfo.uld").expect("read targetinfo.uld");
        let ti = parse_uld(&ti_raw).expect("parse targetinfo.uld");
        assert_eq!(
            ti.resolve_part_hr1(4, 0).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 0, 0, 56, 56)
        );
        assert_eq!(
            ti.resolve_part_hr1(4, 2).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 0, 88, 64, 24)
        );
        assert_eq!(
            ti.resolve_part_hr1(4, 3).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 56, 0, 24, 88)
        );
        assert_eq!(
            ti.resolve_part_hr1(4, 4).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 0, 112, 24, 24)
        );
        assert_eq!(
            ti.resolve_part_hr1(4, 5).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 24, 112, 24, 24)
        );
        assert_eq!(
            ti.resolve_part_hr1(4, 6).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 48, 112, 24, 24)
        );
        assert_eq!(
            ti.resolve_part_hr1(3, 0).unwrap(),
            ("ui/uld/partylist_gaugecast_hr1.tex".to_string(), 16, 6, 376, 14)
        );
        assert_eq!(
            ti.resolve_part_hr1(3, 1).unwrap(),
            ("ui/uld/partylist_gaugecast_hr1.tex".to_string(), 0, 24, 408, 40)
        );
        assert_eq!(
            ti.resolve_part_hr1(3, 2).unwrap(),
            ("ui/uld/partylist_gaugecast_hr1.tex".to_string(), 0, 64, 408, 40)
        );

        // 2. TargetInfoCastBar.uld -> PartyList_GaugeCast_hr1.tex
        let tcb_raw = iw
            .file::<Vec<u8>>("ui/uld/targetinfocastbar.uld")
            .expect("read targetinfocastbar.uld");
        let tcb = parse_uld(&tcb_raw).expect("parse targetinfocastbar.uld");
        assert_eq!(
            tcb.resolve_part_hr1(2, 0).unwrap(),
            ("ui/uld/partylist_gaugecast_hr1.tex".to_string(), 16, 6, 376, 14)
        );
        assert_eq!(
            tcb.resolve_part_hr1(2, 1).unwrap(),
            ("ui/uld/partylist_gaugecast_hr1.tex".to_string(), 0, 24, 408, 40)
        );

        // 3. CastBar.uld -> Parameter_Gauge_hr1.tex (6 rows of 320x40)
        let cb_raw = iw.file::<Vec<u8>>("ui/uld/castbar.uld").expect("read castbar.uld");
        let cb = parse_uld(&cb_raw).expect("parse castbar.uld");
        assert_eq!(
            cb.resolve_part_hr1(2, 0).unwrap(),
            ("ui/uld/parameter_gauge_hr1.tex".to_string(), 0, 0, 320, 40)
        );
        assert_eq!(
            cb.resolve_part_hr1(2, 2).unwrap(),
            ("ui/uld/parameter_gauge_hr1.tex".to_string(), 0, 80, 320, 40)
        );
        assert_eq!(
            cb.resolve_part_hr1(2, 4).unwrap(),
            ("ui/uld/parameter_gauge_hr1.tex".to_string(), 0, 160, 320, 40)
        );
        assert_eq!(
            cb.resolve_part_hr1(2, 5).unwrap(),
            ("ui/uld/parameter_gauge_hr1.tex".to_string(), 0, 200, 320, 40)
        );

        // 4. TargetCursor.uld -> TargetCursor_hr1.tex (authentic overhead lock-on arrow glow + core)
        let tc_raw = iw
            .file::<Vec<u8>>("ui/uld/targetcursor.uld")
            .expect("read targetcursor.uld");
        let tc = parse_uld(&tc_raw).expect("parse targetcursor.uld");
        assert_eq!(
            tc.resolve_part_hr1(1, 2).unwrap(),
            ("ui/uld/targetcursor_hr1.tex".to_string(), 204, 0, 144, 248)
        );
        assert_eq!(
            tc.resolve_part_hr1(1, 3).unwrap(),
            ("ui/uld/targetcursor_hr1.tex".to_string(), 348, 0, 144, 248)
        );

        // 5. TargetInfoMainTarget.uld -> TargetInfo_hr1.tex (PartList 2 mirrors TargetInfo.uld PartList 4)
        let timt_raw = iw
            .file::<Vec<u8>>("ui/uld/targetinfomaintarget.uld")
            .expect("read targetinfomaintarget.uld");
        let timt = parse_uld(&timt_raw).expect("parse targetinfomaintarget.uld");
        assert_eq!(
            timt.resolve_part_hr1(2, 2).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 0, 88, 64, 24)
        );
        assert_eq!(
            timt.resolve_part_hr1(2, 3).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 56, 0, 24, 88)
        );
        assert_eq!(
            timt.resolve_part_hr1(2, 4).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 0, 112, 24, 24)
        );

        // 6. LimitBreak.uld -> LimitBreak_hr1.tex (PartList 1 parts 0..4: Frame, Track, FillCharge, FillFull)
        let lb_raw = iw
            .file::<Vec<u8>>("ui/uld/limitbreak.uld")
            .expect("read limitbreak.uld");
        let lb = parse_uld(&lb_raw).expect("parse limitbreak.uld");
        assert_eq!(
            lb.resolve_part_hr1(1, 0).unwrap(),
            ("ui/uld/limitbreak_hr1.tex".to_string(), 0, 0, 328, 40)
        );
        assert_eq!(
            lb.resolve_part_hr1(1, 1).unwrap(),
            ("ui/uld/limitbreak_hr1.tex".to_string(), 0, 40, 328, 24)
        );
        assert_eq!(
            lb.resolve_part_hr1(1, 2).unwrap(),
            ("ui/uld/limitbreak_hr1.tex".to_string(), 0, 64, 328, 32)
        );
        assert_eq!(
            lb.resolve_part_hr1(1, 3).unwrap(),
            ("ui/uld/limitbreak_hr1.tex".to_string(), 0, 96, 328, 32)
        );
        assert_eq!(
            timt.resolve_part_hr1(2, 5).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 24, 112, 24, 24)
        );
        assert_eq!(
            timt.resolve_part_hr1(2, 6).unwrap(),
            ("ui/uld/targetinfo_hr1.tex".to_string(), 48, 112, 24, 24)
        );
    }

    #[test]
    fn parse_real_cn_flytext_and_chatlog_ulds_if_present() {
        let root = normalize_ffxiv_root(Path::new(DEFAULT_FFXIV_ROOT));
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));

        // 1. FlyText.uld -> IconA_Frame_hr1.tex (PartList 1 part[0] = 96x96 HD status/icon bezel)
        let ft_raw = iw.file::<Vec<u8>>("ui/uld/flytext.uld").expect("read flytext.uld");
        let ft = parse_uld(&ft_raw).expect("parse flytext.uld");
        assert_eq!(
            ft.resolve_part_hr1(1, 0).unwrap(),
            ("ui/uld/icona_frame_hr1.tex".to_string(), 0, 0, 96, 96)
        );

        // 2. ChatLog.uld -> ChatLog_hr1.tex (PartList 1: tabs, active gold glow, panel bg, divider)
        let cl_raw = iw.file::<Vec<u8>>("ui/uld/chatlog.uld").expect("read chatlog.uld");
        let cl = parse_uld(&cl_raw).expect("parse chatlog.uld");
        assert_eq!(
            cl.resolve_part_hr1(1, 3).unwrap(),
            ("ui/uld/chatlog_hr1.tex".to_string(), 0, 56, 56, 56)
        );
        assert_eq!(
            cl.resolve_part_hr1(1, 7).unwrap(),
            ("ui/uld/chatlog_hr1.tex".to_string(), 56, 112, 56, 56)
        );
        assert_eq!(
            cl.resolve_part_hr1(1, 9).unwrap(),
            ("ui/uld/chatlog_hr1.tex".to_string(), 0, 168, 56, 56)
        );
        assert_eq!(
            cl.resolve_part_hr1(1, 10).unwrap(),
            ("ui/uld/chatlog_hr1.tex".to_string(), 56, 168, 56, 56)
        );
        assert_eq!(
            cl.resolve_part_hr1(1, 12).unwrap(),
            ("ui/uld/chatlog_hr1.tex".to_string(), 168, 0, 84, 84)
        );
        assert_eq!(
            cl.resolve_part_hr1(1, 13).unwrap(),
            ("ui/uld/chatlog_hr1.tex".to_string(), 168, 84, 84, 84)
        );
        assert_eq!(
            cl.resolve_part_hr1(1, 14).unwrap(),
            ("ui/uld/chatlog_hr1.tex".to_string(), 168, 176, 8, 48)
        );

        // 3. ChatLogPanel.uld -> ScrollBarB_hr1.tex (PartList 1: golden thumb & translucent track)
        //    + ChatLog_hr1.tex (PartList 2 mirrors ChatLog.uld PartList 1)
        let clp_raw = iw
            .file::<Vec<u8>>("ui/uld/chatlogpanel.uld")
            .expect("read chatlogpanel.uld");
        let clp = parse_uld(&clp_raw).expect("parse chatlogpanel.uld");
        assert_eq!(
            clp.resolve_part_hr1(1, 0).unwrap(),
            ("ui/uld/scrollbarb_hr1.tex".to_string(), 0, 0, 24, 48)
        );
        assert_eq!(
            clp.resolve_part_hr1(1, 1).unwrap(),
            ("ui/uld/scrollbarb_hr1.tex".to_string(), 24, 0, 24, 48)
        );
        assert_eq!(
            clp.resolve_part_hr1(2, 12).unwrap(),
            ("ui/uld/chatlog_hr1.tex".to_string(), 168, 0, 84, 84)
        );
    }

    #[test]
    fn parse_real_cn_desktop_immersion_ulds_if_present() {
        let root = normalize_ffxiv_root(Path::new(DEFAULT_FFXIV_ROOT));
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));

        // 1. Parameter.uld -> Parameter_Gauge_hr1.tex (player HP/MP/SP gauge frame, fill, track, badge)
        let param_raw = iw.file::<Vec<u8>>("ui/uld/parameter.uld").expect("read parameter.uld");
        let param = parse_uld(&param_raw).expect("parse parameter.uld");
        assert_eq!(
            param.resolve_part_hr1(1, 0).unwrap(),
            ("ui/uld/parameter_gauge_hr1.tex".to_string(), 0, 0, 320, 40)
        );
        assert_eq!(
            param.resolve_part_hr1(1, 2).unwrap(),
            ("ui/uld/parameter_gauge_hr1.tex".to_string(), 0, 80, 320, 40)
        );
        assert_eq!(
            param.resolve_part_hr1(1, 5).unwrap(),
            ("ui/uld/parameter_gauge_hr1.tex".to_string(), 0, 200, 320, 40)
        );
        assert_eq!(
            param.resolve_part_hr1(1, 6).unwrap(),
            ("ui/uld/parameter_gauge_hr1.tex".to_string(), 0, 240, 64, 64)
        );

        // 2. PartyList.uld -> PartyList_GaugeHP_hr1, PartyList_Bg_hr1, PartyListTargetBase_hr1
        let pl_raw = iw.file::<Vec<u8>>("ui/uld/partylist.uld").expect("read partylist.uld");
        let pl = parse_uld(&pl_raw).expect("parse partylist.uld");
        assert_eq!(
            pl.resolve_part_hr1(1, 0).unwrap(),
            ("ui/uld/partylist_gaugehp_hr1.tex".to_string(), 32, 0, 192, 32)
        );
        assert_eq!(
            pl.resolve_part_hr1(1, 2).unwrap(),
            ("ui/uld/partylist_gaugehp_hr1.tex".to_string(), 32, 32, 32, 32)
        );
        assert_eq!(
            pl.resolve_part_hr1(3, 0).unwrap(),
            ("ui/uld/partylist_bg_hr1.tex".to_string(), 0, 0, 576, 64)
        );
        assert_eq!(
            pl.resolve_part_hr1(7, 0).unwrap(),
            ("ui/uld/partylisttargetbase_hr1.tex".to_string(), 128, 0, 96, 96)
        );

        // 3. NaviMap.uld -> NaviMap_hr1.tex (circular bronze bezel, radial glow, small ring)
        let nm_raw = iw.file::<Vec<u8>>("ui/uld/navimap.uld").expect("read navimap.uld");
        let nm = parse_uld(&nm_raw).expect("parse navimap.uld");
        assert_eq!(
            nm.resolve_part_hr1(3, 0).unwrap(),
            ("ui/uld/navimap_hr1.tex".to_string(), 0, 0, 352, 352)
        );
        assert_eq!(
            nm.resolve_part_hr1(3, 16).unwrap(),
            ("ui/uld/navimap_hr1.tex".to_string(), 704, 0, 192, 192)
        );
        assert_eq!(
            nm.resolve_part_hr1(3, 17).unwrap(),
            ("ui/uld/navimap_hr1.tex".to_string(), 704, 240, 64, 64)
        );

        // 4. MainCommand.uld -> MainCommand_Icon_hr1.tex (shadow + Character/Inventory/System circular bronze buttons)
        let mc_raw = iw.file::<Vec<u8>>("ui/uld/maincommand.uld").expect("read maincommand.uld");
        let mc = parse_uld(&mc_raw).expect("parse maincommand.uld");
        assert_eq!(
            mc.resolve_part_hr1(1, 0).unwrap(),
            ("ui/uld/maincommand_icon_hr1.tex".to_string(), 0, 0, 64, 64)
        );
        assert_eq!(
            mc.resolve_part_hr1(1, 1).unwrap(),
            ("ui/uld/maincommand_icon_hr1.tex".to_string(), 64, 0, 64, 64)
        );
        assert_eq!(
            mc.resolve_part_hr1(1, 6).unwrap(),
            ("ui/uld/maincommand_icon_hr1.tex".to_string(), 384, 0, 64, 64)
        );
        assert_eq!(
            mc.resolve_part_hr1(1, 7).unwrap(),
            ("ui/uld/maincommand_icon_hr1.tex".to_string(), 448, 0, 64, 64)
        );

        // 5. Character.uld -> WindowA divider line, close button, TabButtonA
        let ch_raw = iw.file::<Vec<u8>>("ui/uld/character.uld").expect("read character.uld");
        let ch = parse_uld(&ch_raw).expect("parse character.uld");
        assert_eq!(
            ch.resolve_part_hr1(3, 0).unwrap(),
            ("ui/uld/windowa_button_hr1.tex".to_string(), 0, 0, 56, 56)
        );
        assert_eq!(
            ch.resolve_part_hr1(5, 0).unwrap(),
            ("ui/uld/windowa_line_hr1.tex".to_string(), 0, 0, 64, 8)
        );
        assert_eq!(
            ch.resolve_part_hr1(6, 0).unwrap(),
            ("ui/uld/tabbuttona_hr1.tex".to_string(), 0, 0, 176, 52)
        );
        assert_eq!(
            ch.resolve_part_hr1(6, 1).unwrap(),
            ("ui/uld/tabbuttona_hr1.tex".to_string(), 0, 52, 176, 52)
        );
    }
}
