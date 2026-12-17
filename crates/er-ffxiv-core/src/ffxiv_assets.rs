//! Runtime read-only loader for authentic FFXIV `.tex` icons, UI sheets, and EXD tooltips.
//!
//! Reads directly from the user's local FFXIV installation via `ironworks` (NEVER bundled or
//! committed into this repository). Decodes textures ONCE per job into RGBA8 buffers for
//! static same-device D3D12 upload via `hudhook::RenderContext::load_texture`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bcndecode::{BcnDecoderFormat, BcnEncoding};
use ironworks::excel::{Excel, Language};
use ironworks::sqpack::{Install, SqPack};
use ironworks::Ironworks;

use crate::fdt;
use crate::native_items::QuickItemKind;
use crate::uld;

mod discovery;
pub mod status_exd;
#[cfg(test)]
mod damage_type_tests;

pub use status_exd::{format_sestring_text, StatusTooltipMeta};

/// Reference CN installation used by version-specific native asset regression tests.
pub const DEFAULT_FFXIV_ROOT: &str = r"D:\Program Files (x86)\上海数龙科技有限公司\最终幻想XIV";

/// Normalize the install root, `game` directory or `game/sqpack` directory.
pub fn normalize_ffxiv_root(path: &Path) -> PathBuf {
    discovery::normalize(path)
}

/// Read-only discovery result. `None` means the launcher needs a client path.
pub fn discover_ffxiv_root() -> Option<PathBuf> {
    discovery::discover()
}

/// Resolve the installation root, returning an empty path if discovery fails.
pub fn resolve_ffxiv_root() -> PathBuf {
    discover_ffxiv_root().unwrap_or_default()
}

fn select_excel_language(available: &[Language]) -> Language {
    [Language::ChineseSimplified, Language::English, Language::Japanese]
        .into_iter()
        .find(|language| available.contains(language))
        .or_else(|| available.first().copied())
        .unwrap_or(Language::None)
}

/// Use the installed client's Action EXH language list. Ironworks handles unlocalized
/// sheets by falling back to their language-neutral EXD pages.
pub fn preferred_excel_language(excel: &Excel) -> Language {
    excel
        .sheet("Action")
        .and_then(|sheet| sheet.languages())
        .map_or(Language::None, |languages| select_excel_language(&languages))
}

/// Construct an EXD reader with the locale selected from this client.
pub fn client_excel(ironworks: Arc<Ironworks>) -> Excel {
    let mut excel = Excel::new(ironworks);
    let language = preferred_excel_language(&excel);
    excel.set_default_language(language);
    excel
}

/// Build the SqPack path for a UI icon ID (`_hr1` HD variant or SD fallback).
pub fn icon_tex_path(icon_id: u32, hd: bool) -> String {
    let folder = (icon_id / 1000) * 1000;
    if hd {
        format!("ui/icon/{folder:06}/{icon_id:06}_hr1.tex")
    } else {
        format!("ui/icon/{folder:06}/{icon_id:06}.tex")
    }
}

/// Decode raw FFXIV `.tex` bytes (level 0 mip surface) into tightly packed RGBA8 pixels.
///
/// Parses the standard 80-byte FFXIV `.tex` header directly so all common icon formats
/// (`0x1450` BGRA8, `0x1451` BGRX8, `0x1440` BGRA4, `0x1441` BGR5A1, `0x3420` DXT1,
/// `0x3430` DXT3, `0x3431` DXT5) work reliably across FFXIV 6.x and 7.x clients.
pub fn decode_ffxiv_tex_rgba8(raw: &[u8]) -> Result<(u32, u32, u32, Vec<u8>), String> {
    if raw.len() < 80 {
        return Err(format!("tex file too short ({} bytes < 80)", raw.len()));
    }
    let format_code = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    let width = u16::from_le_bytes(raw[8..10].try_into().unwrap()) as usize;
    let height = u16::from_le_bytes(raw[10..12].try_into().unwrap()) as usize;
    let surface0_offset = u32::from_le_bytes(raw[28..32].try_into().unwrap()) as usize;

    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return Err(format!("invalid tex dimensions {width}x{height}"));
    }
    let data_offset = if surface0_offset >= 80 && surface0_offset < raw.len() {
        surface0_offset
    } else {
        80
    };
    let src = &raw[data_offset..];
    let pixel_count = width * height;

    let rgba = match format_code {
        // L8 / R8 (single-channel luminance, opaque alpha)
        0x1130 | 0x1132 => {
            if src.len() < pixel_count {
                return Err(format!("L8/R8 truncated: {} < {pixel_count}", src.len()));
            }
            let mut out = vec![0u8; pixel_count * 4];
            for i in 0..pixel_count {
                let v = src[i];
                let d = i * 4;
                out[d] = v;
                out[d + 1] = v;
                out[d + 2] = v;
                out[d + 3] = 255;
            }
            out
        }
        // A8_UNORM (single-channel alpha mask; white RGB=(255,255,255) + byte alpha so A8
        // alpha-blended ribbons like `chane14h.atex` stay crisp white instead of dimming as A^2;
        // `sim.rs` suppresses `color_to_alpha` on `0x1131` so A8 always uses its true alpha channel!)
        0x1131 => {
            if src.len() < pixel_count {
                return Err(format!("A8 truncated: {} < {pixel_count}", src.len()));
            }
            let mut out = vec![0u8; pixel_count * 4];
            for i in 0..pixel_count {
                let a = src[i];
                let d = i * 4;
                out[d] = 255;
                out[d + 1] = 255;
                out[d + 2] = 255;
                out[d + 3] = a;
            }
            out
        }
        // B8G8R8A8_UNORM (ironworks calls this Argb8 = 0x1450, little-endian BGRA in memory)
        0x1450 | 0x1452 => {
            let needed = pixel_count * 4;
            if src.len() < needed {
                return Err(format!("BGRA8 truncated: {} < {needed}", src.len()));
            }
            let mut out = vec![0u8; needed];
            for i in 0..pixel_count {
                let s = i * 4;
                out[s] = src[s + 2];     // R
                out[s + 1] = src[s + 1]; // G
                out[s + 2] = src[s];     // B
                out[s + 3] = src[s + 3]; // A
            }
            out
        }
        // B8G8R8X8_UNORM (opaque)
        0x1451 => {
            let needed = pixel_count * 4;
            if src.len() < needed {
                return Err(format!("BGRX8 truncated: {} < {needed}", src.len()));
            }
            let mut out = vec![0u8; needed];
            for i in 0..pixel_count {
                let s = i * 4;
                out[s] = src[s + 2];
                out[s + 1] = src[s + 1];
                out[s + 2] = src[s];
                out[s + 3] = 255;
            }
            out
        }
        // B4G4R4A4_UNORM (Rgba4 = 0x1440)
        0x1440 => {
            let needed = pixel_count * 2;
            if src.len() < needed {
                return Err(format!("BGRA4 truncated: {} < {needed}", src.len()));
            }
            let mut out = vec![0u8; pixel_count * 4];
            for i in 0..pixel_count {
                let v = u16::from_le_bytes([src[i * 2], src[i * 2 + 1]]);
                let b = ((v & 0x000F) * 17) as u8;
                let g = (((v >> 4) & 0x000F) * 17) as u8;
                let r = (((v >> 8) & 0x000F) * 17) as u8;
                let a = (((v >> 12) & 0x000F) * 17) as u8;
                let d = i * 4;
                out[d] = r;
                out[d + 1] = g;
                out[d + 2] = b;
                out[d + 3] = a;
            }
            out
        }
        // B5G5R5A1_UNORM (Rgb5a1 = 0x1441)
        0x1441 => {
            let needed = pixel_count * 2;
            if src.len() < needed {
                return Err(format!("BGR5A1 truncated: {} < {needed}", src.len()));
            }
            let mut out = vec![0u8; pixel_count * 4];
            for i in 0..pixel_count {
                let v = u16::from_le_bytes([src[i * 2], src[i * 2 + 1]]);
                let b = (((v & 0x001F) * 255) / 31) as u8;
                let g = ((((v >> 5) & 0x001F) * 255) / 31) as u8;
                let r = ((((v >> 10) & 0x001F) * 255) / 31) as u8;
                let a = if (v & 0x8000) != 0 { 255 } else { 0 };
                let d = i * 4;
                out[d] = r;
                out[d + 1] = g;
                out[d + 2] = b;
                out[d + 3] = a;
            }
            out
        }
        // DXT1 / BC1 (1-bit punch-through alpha for `c0 <= c1` code 3 -> `a = 0`).
        // Dilate RGB from adjacent opaque pixels onto `a == 0` border texels (keeping `a = 0` untouched!)
        // so bilinear filtering at cutout edges (e.g. `mgc2rp25_sakura_anim02p.atex`) never bleeds black.
        0x3420 => {
            let mut decoded = bcndecode::decode(src, width, height, BcnEncoding::Bc1, BcnDecoderFormat::RGBA)
                .map_err(|e| format!("BC1 decode failed: {e}"))?;
            if decoded.chunks_exact(4).any(|px| px[3] == 0) {
                dilate_transparent_border_rgb(&mut decoded, width, height);
            }
            decoded
        }
        // DXT3 / BC2
        0x3430 => bcndecode::decode(src, width, height, BcnEncoding::Bc2, BcnDecoderFormat::RGBA)
            .map_err(|e| format!("BC2 decode failed: {e}"))?,
        // DXT5 / BC3
        0x3431 => bcndecode::decode(src, width, height, BcnEncoding::Bc3, BcnDecoderFormat::RGBA)
            .map_err(|e| format!("BC3 decode failed: {e}"))?,
        // BC4
        0x6120 => bcndecode::decode(src, width, height, BcnEncoding::Bc4, BcnDecoderFormat::RGBA)
            .map_err(|e| format!("BC4 decode failed: {e}"))?,
        // BC5
        0x6230 => bcndecode::decode(src, width, height, BcnEncoding::Bc5, BcnDecoderFormat::RGBA)
            .map_err(|e| format!("BC5 decode failed: {e}"))?,
        other => {
            return Err(format!(
                "unsupported FFXIV .tex format 0x{other:04x} ({width}x{height})"
            ));
        }
    };

    Ok((width as u32, height as u32, format_code, rgba))
}

/// 1-pass RGB color bleed from opaque neighbors into `a == 0` transparent border texels
/// (strictly preserving `a == 0`). Prevents hardware bilinear filtering across 1-bit BC1
/// punch-through cutout edges from darkening into black fringes or triangles.
fn dilate_transparent_border_rgb(rgba: &mut [u8], width: usize, height: usize) {
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        return;
    }
    let src = rgba.to_vec();
    for y in 0..height {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(height - 1);
        for x in 0..width {
            let idx = (y * width + x) * 4;
            if src[idx + 3] != 0 {
                continue;
            }
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(width - 1);
            let mut sr = 0u32;
            let mut sg = 0u32;
            let mut sb = 0u32;
            let mut cnt = 0u32;
            for ny in y0..=y1 {
                for nx in x0..=x1 {
                    if nx == x && ny == y {
                        continue;
                    }
                    let ni = (ny * width + nx) * 4;
                    if src[ni + 3] > 0 {
                        sr += src[ni] as u32;
                        sg += src[ni + 1] as u32;
                        sb += src[ni + 2] as u32;
                        cnt += 1;
                    }
                }
            }
            if cnt > 0 {
                rgba[idx] = (sr / cnt) as u8;
                rgba[idx + 1] = (sg / cnt) as u8;
                rgba[idx + 2] = (sb / cnt) as u8;
                // Keep `rgba[idx + 3] == 0` strictly transparent!
            }
        }
    }
}

/// Extract raw BC7 (`0x6432`, `DXGI_FORMAT_BC7_UNORM`) mip surfaces directly from a FFXIV `.tex`/`.atex`
/// file for zero-CPU-overhead hardware D3D12 upload (each 4x4 block is 16 bytes).
pub fn decode_ffxiv_tex_bc7_mips(
    raw: &[u8],
) -> Result<(u32, u32, u32, Vec<(u32, u32, Vec<u8>)>), String> {
    if raw.len() < 80 {
        return Err(format!("BC7 tex file too short ({} bytes < 80)", raw.len()));
    }
    let format_code = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    if format_code != 0x6432 {
        return Err(format!("not BC7 format (got 0x{format_code:04x})"));
    }
    let width = u16::from_le_bytes(raw[8..10].try_into().unwrap()) as u32;
    let height = u16::from_le_bytes(raw[10..12].try_into().unwrap()) as u32;
    if width < 4 || height < 4 || width > 4096 || height > 4096 {
        return Err(format!("invalid BC7 tex dimensions {width}x{height}"));
    }
    let raw_mips = (u16::from_le_bytes(raw[14..16].try_into().unwrap()) & 0x7F).clamp(1, 13) as usize;
    let mut mips = Vec::with_capacity(raw_mips);
    let mut cur_w = width;
    let mut cur_h = height;
    let mut fallback_off = u32::from_le_bytes(raw[28..32].try_into().unwrap()) as usize;
    if fallback_off < 80 || fallback_off >= raw.len() {
        fallback_off = 80;
    }

    for level in 0..raw_mips {
        // D3D12 BC7 subresources require >= 4x4 block dimensions; stop before 2x2 / 1x1 tail mips
        // if header omits them, or keep only clean >= 4x4 levels (all GPU hardware filters cleanly).
        if level > 0 && (cur_w < 4 || cur_h < 4) {
            break;
        }
        let header_off = u32::from_le_bytes(raw[28 + level * 4..32 + level * 4].try_into().unwrap()) as usize;
        let off = if header_off >= 80 && header_off < raw.len() {
            header_off
        } else {
            fallback_off
        };
        let bx = (cur_w as usize).div_ceil(4);
        let by = (cur_h as usize).div_ceil(4);
        let byte_len = bx * by * 16;
        if off + byte_len > raw.len() {
            if level == 0 {
                return Err(format!(
                    "BC7 level 0 truncated: {} + {} > {}",
                    off,
                    byte_len,
                    raw.len()
                ));
            }
            break;
        }
        mips.push((cur_w, cur_h, raw[off..off + byte_len].to_vec()));
        fallback_off = off + byte_len;
        cur_w = (cur_w / 2).max(1);
        cur_h = (cur_h / 2).max(1);
    }

    Ok((width, height, format_code, mips))
}

// ============================================================================
// Shared Authentic CN FFXIV HUD Static Atlas Builder & EXD Cache
// ============================================================================

/// Exact UV region inside the single static D3D12 HUD RGBA8 texture atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpriteUv {
    pub uv0: [f32; 2],
    pub uv1: [f32; 2],
    pub width: u32,
    pub height: u32,
}

impl SpriteUv {
    /// Horizontally crop this sprite to `[0.0..=frac]` (used for Kenki blade & Cast bar fill).
    #[inline]
    pub fn crop_horizontal(self, frac: f32) -> Self {
        let f = frac.clamp(0.0, 1.0);
        let u1 = self.uv0[0] + (self.uv1[0] - self.uv0[0]) * f;
        Self {
            uv0: self.uv0,
            uv1: [u1, self.uv1[1]],
            width: ((self.width as f32) * f).round() as u32,
            height: self.height,
        }
    }
}

/// Shared non-skill UI sprites packed into each job's single static HUD atlas, plus
/// `Custom(u32)` for job-specific gauges and status icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HudSprite {
    // Hotbar Frames & Animated Combo Border (`ui/uld/icona_frame_hr1.tex`)
    SlotFrame,
    SlotEmpty,
    ComboBorder(u8), // 0..8
    ProcGlow,
    // Player Cast Bar (`CastBar.uld` -> `ui/uld/parameter_gauge_hr1.tex`)
    CastBarFrame,
    CastBarGlow,
    CastBarTrack,
    CastBarFillOrange,
    CastBarFillCyan,
    CastBarFillSilver,
    TargetBarFillRed,
    // Authentic Target HP Bar (`TargetInfo.uld` -> `ui/uld/targetinfo_hr1.tex`)
    TargetChevronMain,
    TargetChevronSub,
    TargetUnderline,
    TargetHpGlow,
    TargetHpFrame,
    TargetHpTrack,
    TargetHpFill,
    TargetCycleEmblem,
    // Authentic Target Cast Bar (`TargetInfoCastBar.uld` / `CastBarEnemy.uld` -> `ui/uld/partylist_gaugecast_hr1.tex`)
    TargetCastFill,
    TargetCastFrameAmber,
    TargetCastFrameRed,
    // Authentic Floating Overhead Target Lock-On Arrow (`TargetCursor.uld` -> `ui/uld/targetcursor_hr1.tex`)
    TargetCursorArrowGlow,
    TargetCursorArrowCore,
    // Authentic Bottom-Left ChatLog (`ChatLog.uld` / `ChatLogPanel.uld` -> `chatlog_hr1.tex` & `scrollbarb_hr1.tex`)
    ChatLogBg,
    ChatLogFrame,
    ChatLogTabCapLeft,
    ChatLogTabBg,
    ChatLogTabActiveGlow,
    ChatLogTabInactive,
    ChatLogCornerGrip,
    ChatLogResizeIdle,
    ChatLogDivider,
    ChatLogScrollTrack,
    ChatLogScrollThumb,
    // Authentic Patch 6.3+ Damage Type Icons (`common/font/fonticon_xinput.tex`, 40x40 HD)
    DamageTypePhysical,
    DamageTypeMagic,
    DamageTypeUnique,
    // Authentic 3-Segment Limit Break Gauge (`LimitBreak.uld` -> `ui/uld/limitbreak_hr1.tex`)
    LimitBreakFrame,
    LimitBreakTrack,
    LimitBreakFillFull,
    LimitBreakFillCharge,
    // Authentic Desktop Immersion Pack (`W08a`: Parameter, PartyList, NaviMap, MainCommand, WindowA, Character, Inventory)
    ParamBadgeCap,
    PartyRowBg,
    PartyGaugeFrame,
    PartyGaugeFill,
    PartyGaugeGlow,
    PartyAggroTrack,
    PartyTargetGlow,
    PartyTargetSide,
    JobIconSamurai,
    JobIconCaster,
    JobIconRedMage,
    JobIconScholar,
    JobIconDarkKnight,
    JobIconAlly,
    NaviMapMask,
    NaviMapFrame,
    NaviMapCover,
    NaviMapPinTop,
    NaviMapFieldGlow,
    NaviMapRingSmall,
    NaviMapDirN,
    NaviMapDirW,
    NaviMapDirE,
    NaviMapDirS,
    NaviMapBtnBg,
    NaviMapBtnZoomIn,
    NaviMapBtnZoomOut,
    NaviMapBtnLock,
    NaviMapBtnMapBg,
    NaviMapBtnMapIcon,
    NaviMapPlayerArrow,
    NaviMapPlayerRing,
    MainCmdShadow,
    MainCmdCharacter,
    MainCmdInventory,
    MainCmdSystem,
    WindowBgCornerTL,
    WindowBgEdgeTop,
    WindowBgCornerTR,
    WindowBgEdgeLeft,
    WindowBgCenter,
    WindowBgEdgeRight,
    WindowBgCornerBL,
    WindowBgEdgeBot,
    WindowBgCornerBR,
    WindowGradation,
    WindowHeaderLine,
    WindowCloseBtn,
    WindowTabActive,
    WindowTabInactive,
    WindowDragSlot,
    WindowPreviewFrame,
    WindowSubPanelBg,
    CharStatBarFrame,
    CharStatBarHp,
    CharStatBarMp,
    CharSlotSilWeapon,
    CharSlotSilOffhand,
    CharSlotSilHead,
    CharSlotSilBody,
    CharSlotSilHands,
    CharSlotSilLegs,
    CharSlotSilFeet,
    CharSlotSilRing,
    CharSlotSilSoul,
    // Authentic CN FFXIV Potion Icons mapped to Elden Ring Quick Items
    ItemCrimsonFlask,
    ItemCeruleanFlask,
    ItemPhysickFlask,
    ItemOtherGoods,
    // Job-specific gauge or status buff sprite defined by a `JobPlugin`
    Custom(u32),
}

impl HudSprite {
    pub const ALL_SHARED_UI: [HudSprite; 118] = [
        HudSprite::SlotFrame,
        HudSprite::SlotEmpty,
        HudSprite::ComboBorder(0),
        HudSprite::ComboBorder(1),
        HudSprite::ComboBorder(2),
        HudSprite::ComboBorder(3),
        HudSprite::ComboBorder(4),
        HudSprite::ComboBorder(5),
        HudSprite::ComboBorder(6),
        HudSprite::ComboBorder(7),
        HudSprite::ProcGlow,
        HudSprite::CastBarFrame,
        HudSprite::CastBarGlow,
        HudSprite::CastBarTrack,
        HudSprite::CastBarFillOrange,
        HudSprite::CastBarFillCyan,
        HudSprite::CastBarFillSilver,
        HudSprite::TargetBarFillRed,
        HudSprite::TargetChevronMain,
        HudSprite::TargetChevronSub,
        HudSprite::TargetUnderline,
        HudSprite::TargetHpGlow,
        HudSprite::TargetHpFrame,
        HudSprite::TargetHpTrack,
        HudSprite::TargetHpFill,
        HudSprite::TargetCycleEmblem,
        HudSprite::TargetCastFill,
        HudSprite::TargetCastFrameAmber,
        HudSprite::TargetCastFrameRed,
        HudSprite::TargetCursorArrowGlow,
        HudSprite::TargetCursorArrowCore,
        HudSprite::ChatLogBg,
        HudSprite::ChatLogFrame,
        HudSprite::ChatLogTabCapLeft,
        HudSprite::ChatLogTabBg,
        HudSprite::ChatLogTabActiveGlow,
        HudSprite::ChatLogTabInactive,
        HudSprite::ChatLogCornerGrip,
        HudSprite::ChatLogResizeIdle,
        HudSprite::ChatLogDivider,
        HudSprite::ChatLogScrollTrack,
        HudSprite::ChatLogScrollThumb,
        HudSprite::DamageTypePhysical,
        HudSprite::DamageTypeMagic,
        HudSprite::DamageTypeUnique,
        HudSprite::LimitBreakFrame,
        HudSprite::LimitBreakTrack,
        HudSprite::LimitBreakFillFull,
        HudSprite::LimitBreakFillCharge,
        HudSprite::ParamBadgeCap,
        HudSprite::PartyRowBg,
        HudSprite::PartyGaugeFrame,
        HudSprite::PartyGaugeFill,
        HudSprite::PartyGaugeGlow,
        HudSprite::PartyAggroTrack,
        HudSprite::PartyTargetGlow,
        HudSprite::PartyTargetSide,
        HudSprite::JobIconSamurai,
        HudSprite::JobIconCaster,
        HudSprite::JobIconRedMage,
        HudSprite::JobIconScholar,
        HudSprite::JobIconDarkKnight,
        HudSprite::JobIconAlly,
        HudSprite::NaviMapMask,
        HudSprite::NaviMapFrame,
        HudSprite::NaviMapCover,
        HudSprite::NaviMapPinTop,
        HudSprite::NaviMapFieldGlow,
        HudSprite::NaviMapRingSmall,
        HudSprite::NaviMapDirN,
        HudSprite::NaviMapDirW,
        HudSprite::NaviMapDirE,
        HudSprite::NaviMapDirS,
        HudSprite::NaviMapBtnBg,
        HudSprite::NaviMapBtnZoomIn,
        HudSprite::NaviMapBtnZoomOut,
        HudSprite::NaviMapBtnLock,
        HudSprite::NaviMapBtnMapBg,
        HudSprite::NaviMapBtnMapIcon,
        HudSprite::NaviMapPlayerArrow,
        HudSprite::NaviMapPlayerRing,
        HudSprite::MainCmdShadow,
        HudSprite::MainCmdCharacter,
        HudSprite::MainCmdInventory,
        HudSprite::MainCmdSystem,
        HudSprite::WindowBgCornerTL,
        HudSprite::WindowBgEdgeTop,
        HudSprite::WindowBgCornerTR,
        HudSprite::WindowBgEdgeLeft,
        HudSprite::WindowBgCenter,
        HudSprite::WindowBgEdgeRight,
        HudSprite::WindowBgCornerBL,
        HudSprite::WindowBgEdgeBot,
        HudSprite::WindowBgCornerBR,
        HudSprite::WindowGradation,
        HudSprite::WindowHeaderLine,
        HudSprite::WindowCloseBtn,
        HudSprite::WindowTabActive,
        HudSprite::WindowTabInactive,
        HudSprite::WindowDragSlot,
        HudSprite::WindowPreviewFrame,
        HudSprite::WindowSubPanelBg,
        HudSprite::CharStatBarFrame,
        HudSprite::CharStatBarHp,
        HudSprite::CharStatBarMp,
        HudSprite::CharSlotSilWeapon,
        HudSprite::CharSlotSilOffhand,
        HudSprite::CharSlotSilHead,
        HudSprite::CharSlotSilBody,
        HudSprite::CharSlotSilHands,
        HudSprite::CharSlotSilLegs,
        HudSprite::CharSlotSilFeet,
        HudSprite::CharSlotSilRing,
        HudSprite::CharSlotSilSoul,
        HudSprite::ItemCrimsonFlask,
        HudSprite::ItemCeruleanFlask,
        HudSprite::ItemPhysickFlask,
        HudSprite::ItemOtherGoods,
    ];

    pub fn for_quick_item(kind: QuickItemKind) -> Option<HudSprite> {
        match kind {
            QuickItemKind::Empty => None,
            QuickItemKind::CrimsonFlask => Some(HudSprite::ItemCrimsonFlask),
            QuickItemKind::CeruleanFlask => Some(HudSprite::ItemCeruleanFlask),
            QuickItemKind::WondrousPhysick => Some(HudSprite::ItemPhysickFlask),
            QuickItemKind::OtherGoods => Some(HudSprite::ItemOtherGoods),
        }
    }
}

/// Authentic Patch 6.3+ FFXIV damage type classification (`Action.exd` col 44 `AttackType`
/// -> `LogMessage.exd` `SeString Icon 0x76/0x77/0x78` & `common/font/fonticon_xinput.tex`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DamageType {
    #[default]
    None,
    /// Physical (`AttackType ∈ {-1 (weapon-inherited), 1=斬, 2=突, 3=打, 4=射}`).
    Physical,
    /// Magic (`AttackType == 5 (魔法)`).
    Magic,
    /// Unique / Special (`AttackType ∈ {6=ブレス, 7=音波, 8=リミットブレイク}`).
    Unique,
}

impl DamageType {
    /// Map signed `Action.exd` col 44 (`AttackType`, `i8` @ offset `0x3a`) to Patch 6.3+ `DamageType`.
    /// Verified directly against CN FFXIV `AttackType.exd` + `Action.exd` (zero skill-ID hardcoding).
    #[inline]
    pub const fn from_exd_attack_type(attack_type: i8) -> Self {
        match attack_type {
            -1 | 1..=4 => Self::Physical,
            5 => Self::Magic,
            6..=8 => Self::Unique,
            _ => Self::None,
        }
    }

    /// Safe offline fallback when local SqPack `Action.exd` is unavailable (synthetic atlas only).
    #[inline]
    pub fn from_fallback_category_cn(category_cn: &str) -> Self {
        match category_cn {
            "魔法" => Self::Magic,
            "极限技" => Self::Unique,
            "战技" | "能力" => Self::Physical,
            _ => Self::None,
        }
    }

    /// Corresponding `HudSprite` inside the single static `PackedHudAtlas`.
    #[inline]
    pub const fn hud_sprite(self) -> Option<HudSprite> {
        match self {
            Self::None => None,
            Self::Physical => Some(HudSprite::DamageTypePhysical),
            Self::Magic => Some(HudSprite::DamageTypeMagic),
            Self::Unique => Some(HudSprite::DamageTypeUnique),
        }
    }
}

/// Pre-cached CN EXD metadata for a single job action (zero disk IO on hover).
#[derive(Debug, Clone)]
pub struct ActionTooltipMeta {
    pub action_id: u32,
    pub icon_id: u32,
    pub name_cn: String,
    pub category_cn: String,
    pub cast_secs: f32,
    pub recast_secs: f32,
    pub cost_text: String,
    pub description_cn: String,
    pub damage_type: DamageType,
    pub from_exd: bool,
}

/// Job-supplied action entry used to build a static per-job HUD atlas.
#[derive(Debug, Clone, Copy)]
pub struct ActionCatalogEntry {
    pub action_id: u32,
    pub fallback_icon_id: u32,
    pub fallback_name_cn: &'static str,
    pub fallback_category_cn: &'static str,
    pub cast_secs: f32,
    pub recast_secs: f32,
    pub cost_text: &'static str,
    /// When `true`, replace FFXIV placeholder EXD icon `786` with `fallback_icon_id` (e.g. Kaeshi/Kaiten).
    pub prefer_fallback_on_placeholder: bool,
}

/// Single cropped rectangle specification from an FFXIV `.tex` UI sheet.
#[derive(Debug, Clone, Copy)]
pub struct TexCropSpec {
    pub sprite: HudSprite,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub clamp_edge: bool,
}

/// A UI `.tex` sheet plus the sub-rectangles to crop and pack into the HUD atlas.
#[derive(Debug, Clone, Copy)]
pub struct HudSheetCrops {
    pub tex_path: &'static str,
    pub crops: &'static [TexCropSpec],
    /// ULD node RGB additions applied once to these atlas crops.
    pub rgb_offsets: &'static [(HudSprite, [i16; 3])],
}

/// Another atlas entry for a job sprite with a ULD node's RGB transform baked in.
#[derive(Debug, Clone, Copy)]
pub struct HudColorCrop {
    pub source: HudSprite,
    pub sprite: HudSprite,
    /// RGB multipliers in percent followed by signed 8-bit-channel offsets.
    pub color: [i16; 6],
}

/// Job-supplied manifest describing every action, status icon, and job-gauge sheet
/// to pack ONCE into a single static RGBA8 D3D12 HUD texture atlas.
#[derive(Debug, Clone)]
pub struct HudAtlasManifest {
    pub actions: Vec<ActionCatalogEntry>,
    pub status_icons: Vec<(HudSprite, u32)>,
    pub job_sheets: Vec<HudSheetCrops>,
}

/// Authentic FFXIV `UIColor.exd` target-info palette read directly from the user's local CN
/// FFXIV client (`UIColor` rows `12`, `506`, `508`, `510`, `511`), with exact EXD fallback values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetUiColors {
    /// Engaged hostile target HP bar fill (`UIColor[12].fg = #FF9999`).
    pub hostile_hp_fill: [f32; 4],
    /// Engaged hostile target HP bar border/aura glow (`UIColor[508].glow = #C34646`).
    pub hostile_hp_glow: [f32; 4],
    /// Engaged hostile target nameplate text (`UIColor[510].fg = #FFE8E8`).
    pub hostile_text_fg: [f32; 4],
    /// Engaged hostile target nameplate edge glow (`UIColor[511].fg = #C03000`).
    pub hostile_text_edge: [f32; 4],
    /// Out-of-combat unengaged target HP bar fill & nameplate text (`UIColor[506].fg = #FFFF66`).
    pub unengaged_fg: [f32; 4],
    /// Out-of-combat unengaged target glow & edge (`UIColor[506].glow = #BE6700`).
    pub unengaged_glow: [f32; 4],
    /// Enemy cast bar skill-name text foreground (`TargetInfoCastBar.uld` Node 4: `UIColor[1].fg = #FFFFFF`).
    pub cast_text_fg: [f32; 4],
    /// Enemy cast bar skill-name text warm bronze edge glow (`TargetInfoCastBar.uld` Node 4: `UIColor[23].fg = #9D835B`).
    pub cast_text_edge: [f32; 4],
    /// True when colors were read live from local `UIColor.exd`.
    pub from_exd: bool,
}

impl Default for TargetUiColors {
    fn default() -> Self {
        Self {
            hostile_hp_fill: [1.0, 153.0 / 255.0, 153.0 / 255.0, 1.0],
            hostile_hp_glow: [195.0 / 255.0, 70.0 / 255.0, 70.0 / 255.0, 1.0],
            hostile_text_fg: [1.0, 232.0 / 255.0, 232.0 / 255.0, 1.0],
            hostile_text_edge: [192.0 / 255.0, 48.0 / 255.0, 0.0, 1.0],
            unengaged_fg: [1.0, 1.0, 102.0 / 255.0, 1.0],
            unengaged_glow: [190.0 / 255.0, 103.0 / 255.0, 0.0, 1.0],
            cast_text_fg: [1.0, 1.0, 1.0, 1.0],
            cast_text_edge: [157.0 / 255.0, 131.0 / 255.0, 91.0 / 255.0, 1.0],
            from_exd: false,
        }
    }
}

#[inline]
fn decode_uicolor_rgba(packed: u32) -> [f32; 4] {
    [
        ((packed >> 24) & 0xFF) as f32 / 255.0,
        ((packed >> 16) & 0xFF) as f32 / 255.0,
        ((packed >> 8) & 0xFF) as f32 / 255.0,
        1.0,
    ]
}

fn read_target_ui_colors_exd(excel: &Excel) -> TargetUiColors {
    let mut out = TargetUiColors::default();
    let Ok(sheet) = excel.sheet("UIColor") else {
        return out;
    };
    let read_pair = |row_id: u32| -> Option<([f32; 4], [f32; 4])> {
        let row = sheet.row(row_id).ok()?;
        let fg = row.field(0).ok()?.into_u32().ok()?;
        let glow = row.field(1).ok()?.into_u32().ok()?;
        Some((decode_uicolor_rgba(fg), decode_uicolor_rgba(glow)))
    };
    let mut hits = 0usize;
    if let Some((fg, _)) = read_pair(1) {
        out.cast_text_fg = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(12) {
        out.hostile_hp_fill = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(23) {
        out.cast_text_edge = fg;
        hits += 1;
    }
    if let Some((_, glow)) = read_pair(508) {
        out.hostile_hp_glow = glow;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(510) {
        out.hostile_text_fg = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(511) {
        out.hostile_text_edge = fg;
        hits += 1;
    }
    if let Some((fg, glow)) = read_pair(506) {
        out.unengaged_fg = fg;
        out.unengaged_glow = glow;
        hits += 1;
    }
    out.from_exd = hits == 7;
    out
}

/// Authentic FFXIV `UIColor.exd` combat palette for `FlyText` & `ChatLog` (`W06c` Gate a),
/// read directly from the user's local CN FFXIV SqPack (`UIColor` rows `1, 3, 8, 31, 508,
/// 531, 533, 534, 549, 551, 557, 559, 563, 576`), with exact binary-verified fallback values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CombatUiColors {
    /// Skill name & normal crisp white (`UIColor[1].fg = #FFFFFF`, `glow = #4C342F`).
    pub action_name_fg: [f32; 4],
    pub action_name_edge: [f32; 4],
    /// ChatLog `[HH:MM]` timestamp (`UIColor[3].fg = #A0A0A0`).
    pub chat_timestamp_fg: [f32; 4],
    /// ChatLog tab label ivory (`ChatLogPanel.uld` Comp 1007 `UIColor[8].fg = #EEE1C5`, `edge = #000000`).
    pub chat_tab_fg: [f32; 4],
    /// Kill / Defeat warm gold (`UIColor[31].fg = #F3CC64`).
    pub kill_gold_fg: [f32; 4],
    /// Self outgoing normal damage (`UIColor[557].fg = #FFA666`, `glow = #E8680C`).
    pub dealt_normal_fg: [f32; 4],
    pub dealt_normal_edge: [f32; 4],
    /// Self outgoing crit / direct-crit damage (`UIColor[559].fg = #FFE119`, `glow = #CF9700`).
    pub dealt_crit_fg: [f32; 4],
    pub dealt_crit_edge: [f32; 4],
    /// Self outgoing DoT tick damage (`UIColor[563].fg = #E9C29C`, `glow = #CA7A2F`).
    pub dealt_dot_fg: [f32; 4],
    pub dealt_dot_edge: [f32; 4],
    /// Incoming enemy damage taken (`UIColor[533].fg = #FFC8C8`, `UIColor[534].fg = #AE0000`, `UIColor[508].fg = #FF8080`).
    pub taken_fly_fg: [f32; 4],
    pub taken_fly_edge: [f32; 4],
    pub taken_chat_fg: [f32; 4],
    /// Environmental / hazard damage (`UIColor[531].fg = #FF8261`).
    pub taken_env_fg: [f32; 4],
    /// HP healing / recovery (`UIColor[551].fg = #C0FFC0`, `glow = #5D9E00`).
    pub heal_fg: [f32; 4],
    pub heal_edge: [f32; 4],
    /// Mitigation / Third Eye proc (`UIColor[525]` `#FFFFFF` / `UIColor[526]` `#47BAFF` ice-blue glow).
    pub mitigation_fg: [f32; 4],
    pub mitigation_edge: [f32; 4],
    /// Native `AddonFlyText` self outgoing damage (`UIColor[535]` `#FFFFC0` bright cream-white /
    /// `UIColor[536]` `#A05800` warm luminous amber-orange glow; verified in `ffxiv_dx11.exe`!).
    pub fly_dealt_fg: [f32; 4],
    pub fly_dealt_edge: [f32; 4],
    /// Native `AddonFlyText` DoT / environmental (`UIColor[531]` `#FF8261` / `UIColor[532]` `#804A3B`).
    pub fly_dot_fg: [f32; 4],
    pub fly_dot_edge: [f32; 4],
    /// Native `AddonFlyText` kill/system (`UIColor[519]` `#FFFFFF` / `UIColor[520]` `#C69A41`).
    pub fly_kill_fg: [f32; 4],
    pub fly_kill_edge: [f32; 4],
    /// Native CN `ChatLog` skill-cast line (`UIColor[2]` `#CCCCCC` soft silver-white).
    pub chat_action_fg: [f32; 4],
    /// Native CN `ChatLog` outgoing battle damage line (`UIColor[15]` `#E9624C` warm brick-coral).
    pub chat_dealt_fg: [f32; 4],
    /// Native CN `ChatLog` healing line (`UIColor[42]` `#97DC60` crisp battle green).
    pub chat_heal_fg: [f32; 4],
    /// Native CN `ChatLog` buff/status line (`UIColor[40]` `#88DCAE` soft teal-green).
    pub chat_status_fg: [f32; 4],
    /// Native `FlyText.uld` dark text outline (`UIColor[7].fg`).
    pub fly_dark_edge: [f32; 4],
    /// Native `LimitBreak.uld` title warm orange-gold edge glow (`UIColor[32].fg = #F08E37`).
    pub lb_text_edge: [f32; 4],
    /// Authentic `Parameter.uld` / `PartyList.uld` player HP green fill (`UIColor[67]` `#A0F874` / glow `#027518`).
    pub hp_bar_fill: [f32; 4],
    pub hp_bar_edge: [f32; 4],
    /// Authentic `Parameter.uld` / `PartyList.uld` player MP/FP magenta-rose fill (`UIColor[524]` `#FF7092` / `UIColor[9].glow` `#7D4575`).
    pub mp_bar_fill: [f32; 4],
    pub mp_bar_edge: [f32; 4],
    /// Authentic FFXIV TP/Stamina gold fill (`UIColor[62]` `#F5EB67` / `UIColor[63].glow` `#A86800`).
    pub sp_bar_fill: [f32; 4],
    pub sp_bar_edge: [f32; 4],
    /// Authentic FFXIV party / ally blue (`UIColor[35]` `#79C7EC` / `UIColor[36]` `#316186`).
    pub party_ally_fg: [f32; 4],
    pub party_ally_edge: [f32; 4],
    /// Authentic FFXIV system log & read-only notice warm ivory-gold (`UIColor[22]` `#D8BB7D`).
    pub chat_system_fg: [f32; 4],
    /// True when all rows were read live from local `UIColor.exd`.
    pub from_exd: bool,
}

impl Default for CombatUiColors {
    fn default() -> Self {
        Self {
            action_name_fg: [1.0, 1.0, 1.0, 1.0],
            action_name_edge: [76.0 / 255.0, 52.0 / 255.0, 47.0 / 255.0, 1.0],
            chat_timestamp_fg: [160.0 / 255.0, 160.0 / 255.0, 160.0 / 255.0, 1.0],
            chat_tab_fg: [238.0 / 255.0, 225.0 / 255.0, 197.0 / 255.0, 1.0],
            kill_gold_fg: [243.0 / 255.0, 204.0 / 255.0, 100.0 / 255.0, 1.0],
            dealt_normal_fg: [1.0, 166.0 / 255.0, 102.0 / 255.0, 1.0],
            dealt_normal_edge: [232.0 / 255.0, 104.0 / 255.0, 12.0 / 255.0, 1.0],
            dealt_crit_fg: [1.0, 225.0 / 255.0, 25.0 / 255.0, 1.0],
            dealt_crit_edge: [207.0 / 255.0, 151.0 / 255.0, 0.0, 1.0],
            dealt_dot_fg: [233.0 / 255.0, 194.0 / 255.0, 156.0 / 255.0, 1.0],
            dealt_dot_edge: [202.0 / 255.0, 122.0 / 255.0, 47.0 / 255.0, 1.0],
            taken_fly_fg: [1.0, 200.0 / 255.0, 200.0 / 255.0, 1.0],
            taken_fly_edge: [174.0 / 255.0, 0.0, 0.0, 1.0],
            taken_chat_fg: [1.0, 128.0 / 255.0, 128.0 / 255.0, 1.0],
            taken_env_fg: [1.0, 130.0 / 255.0, 97.0 / 255.0, 1.0],
            heal_fg: [192.0 / 255.0, 1.0, 192.0 / 255.0, 1.0],
            heal_edge: [93.0 / 255.0, 158.0 / 255.0, 0.0, 1.0],
            mitigation_fg: [1.0, 1.0, 1.0, 1.0],
            mitigation_edge: [71.0 / 255.0, 186.0 / 255.0, 1.0, 1.0],
            fly_dealt_fg: [1.0, 1.0, 192.0 / 255.0, 1.0],
            fly_dealt_edge: [160.0 / 255.0, 88.0 / 255.0, 0.0, 1.0],
            fly_dot_fg: [1.0, 130.0 / 255.0, 97.0 / 255.0, 1.0],
            fly_dot_edge: [128.0 / 255.0, 74.0 / 255.0, 59.0 / 255.0, 1.0],
            fly_kill_fg: [1.0, 1.0, 1.0, 1.0],
            fly_kill_edge: [198.0 / 255.0, 154.0 / 255.0, 65.0 / 255.0, 1.0],
            chat_action_fg: [204.0 / 255.0, 204.0 / 255.0, 204.0 / 255.0, 1.0],
            chat_dealt_fg: [233.0 / 255.0, 98.0 / 255.0, 76.0 / 255.0, 1.0],
            chat_heal_fg: [151.0 / 255.0, 220.0 / 255.0, 96.0 / 255.0, 1.0],
            chat_status_fg: [136.0 / 255.0, 220.0 / 255.0, 174.0 / 255.0, 1.0],
            fly_dark_edge: [0.0, 0.0, 0.0, 1.0],
            lb_text_edge: [240.0 / 255.0, 142.0 / 255.0, 55.0 / 255.0, 1.0],
            hp_bar_fill: [160.0 / 255.0, 248.0 / 255.0, 116.0 / 255.0, 1.0],
            hp_bar_edge: [2.0 / 255.0, 117.0 / 255.0, 24.0 / 255.0, 1.0],
            mp_bar_fill: [1.0, 112.0 / 255.0, 146.0 / 255.0, 1.0],
            mp_bar_edge: [125.0 / 255.0, 69.0 / 255.0, 117.0 / 255.0, 1.0],
            sp_bar_fill: [245.0 / 255.0, 235.0 / 255.0, 103.0 / 255.0, 1.0],
            sp_bar_edge: [168.0 / 255.0, 104.0 / 255.0, 0.0, 1.0],
            party_ally_fg: [121.0 / 255.0, 199.0 / 255.0, 236.0 / 255.0, 1.0],
            party_ally_edge: [49.0 / 255.0, 97.0 / 255.0, 134.0 / 255.0, 1.0],
            chat_system_fg: [216.0 / 255.0, 187.0 / 255.0, 125.0 / 255.0, 1.0],
            from_exd: false,
        }
    }
}

/// Single native FFXIV `Jupiter_90` / `Jupiter_46` glyph packed into the single static
/// `PackedHudAtlas` (`hud_uploads == 1`) with paired crisp fill + pre-baked solid outline UVs.
#[derive(Debug, Clone, Copy)]
pub struct FlyTextGlyphSprite {
    pub fill_uv: SpriteUv,
    pub edge_uv: SpriteUv,
    /// Unpadded glyph cell width/height in `Jupiter_90` reference pixels (`line_height = 104`).
    pub glyph_w: f32,
    pub glyph_h: f32,
    /// Padding added on all 4 sides around the glyph cell for the solid outline.
    pub pad_px: f32,
    /// Horizontal cursor advance in reference pixels.
    pub advance_px: f32,
    /// Optional horizontal draw nudge (e.g. negative nudge for slanted `'!'`).
    pub draw_x_nudge: f32,
}

/// Native FFXIV `FlyText` numeric glyph atlas (`Jupiter_90.fdt` `'0'..'9','!'` + `Jupiter_46.fdt`
/// `'+'`,`'-'`) packed directly inside `PackedHudAtlas` with ZERO extra D3D12 uploads.
#[derive(Debug, Clone)]
pub struct FlyTextFontAtlas {
    pub glyphs: HashMap<char, FlyTextGlyphSprite>,
    pub line_height: f32,
    pub ascent: f32,
    /// True when decoded live from CN FFXIV SqPack `.fdt` + `font*.tex`.
    pub from_sqpack: bool,
}

impl Default for FlyTextFontAtlas {
    fn default() -> Self {
        Self {
            glyphs: HashMap::new(),
            line_height: 104.0,
            ascent: 80.0,
            from_sqpack: false,
        }
    }
}

fn read_combat_ui_colors_exd(excel: &Excel) -> CombatUiColors {
    let mut out = CombatUiColors::default();
    let Ok(sheet) = excel.sheet("UIColor") else {
        return out;
    };
    let read_pair = |row_id: u32| -> Option<([f32; 4], [f32; 4])> {
        let row = sheet.row(row_id).ok()?;
        let fg = row.field(0).ok()?.into_u32().ok()?;
        let glow = row.field(1).ok()?.into_u32().ok()?;
        Some((decode_uicolor_rgba(fg), decode_uicolor_rgba(glow)))
    };
    let mut hits = 0usize;
    if let Some((fg, glow)) = read_pair(1) {
        out.action_name_fg = fg;
        out.action_name_edge = glow;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(3) {
        out.chat_timestamp_fg = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(8) {
        out.chat_tab_fg = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(31) {
        out.kill_gold_fg = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(508) {
        out.taken_chat_fg = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(531) {
        out.taken_env_fg = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(533) {
        out.taken_fly_fg = fg;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(534) {
        out.taken_fly_edge = fg;
        hits += 1;
    }
    if let Some((fg, glow)) = read_pair(551) {
        out.heal_fg = fg;
        out.heal_edge = glow;
        hits += 1;
    }
    if let Some((fg, glow)) = read_pair(557) {
        out.dealt_normal_fg = fg;
        out.dealt_normal_edge = glow;
        hits += 1;
    }
    if let Some((fg, glow)) = read_pair(559) {
        out.dealt_crit_fg = fg;
        out.dealt_crit_edge = glow;
        hits += 1;
    }
    if let Some((fg, glow)) = read_pair(563) {
        out.dealt_dot_fg = fg;
        out.dealt_dot_edge = glow;
        hits += 1;
    }
    if let Some((fg, glow)) = read_pair(576) {
        out.mitigation_fg = fg;
        out.mitigation_edge = glow;
        hits += 1;
    }
    if let Some((fg, _)) = read_pair(2) {
        out.chat_action_fg = fg;
    }
    if let Some((fg, _)) = read_pair(15) {
        out.chat_dealt_fg = fg;
    }
    if let Some((fg, _)) = read_pair(40) {
        out.chat_status_fg = fg;
    }
    if let Some((fg, _)) = read_pair(42) {
        out.chat_heal_fg = fg;
    }
    if let Some((fg, _)) = read_pair(519) {
        out.fly_kill_fg = fg;
    }
    if let Some((fg, _)) = read_pair(520) {
        out.fly_kill_edge = fg;
    }
    if let Some((fg, _)) = read_pair(525) {
        out.mitigation_fg = fg;
    }
    if let Some((fg, _)) = read_pair(526) {
        out.mitigation_edge = fg;
    }
    if let Some((fg, _)) = read_pair(531) {
        out.fly_dot_fg = fg;
    }
    if let Some((fg, _)) = read_pair(532) {
        out.fly_dot_edge = fg;
    }
    if let Some((fg, _)) = read_pair(535) {
        out.fly_dealt_fg = fg;
    }
    if let Some((fg, _)) = read_pair(536) {
        out.fly_dealt_edge = fg;
    }
    if let Some((fg, _)) = read_pair(7) {
        out.fly_dark_edge = fg;
    }
    if let Some((fg, _)) = read_pair(32) {
        out.lb_text_edge = fg;
    }
    if let Some((fg, glow)) = read_pair(67) {
        out.hp_bar_fill = fg;
        out.hp_bar_edge = glow;
    }
    if let Some((fg, _)) = read_pair(524) {
        out.mp_bar_fill = fg;
    }
    if let Some((_, glow)) = read_pair(9) {
        out.mp_bar_edge = glow;
    }
    if let Some((fg, _)) = read_pair(62) {
        out.sp_bar_fill = fg;
    }
    if let Some((_, glow)) = read_pair(63) {
        out.sp_bar_edge = glow;
    }
    if let Some((fg, _)) = read_pair(35) {
        out.party_ally_fg = fg;
    }
    if let Some((fg, _)) = read_pair(36) {
        out.party_ally_edge = fg;
    }
    if let Some((fg, _)) = read_pair(22) {
        out.chat_system_fg = fg;
    }
    out.from_exd = hits == 13;
    out
}

/// Complete single-texture static HUD atlas built ONCE per job on first activation.
#[derive(Debug, Clone)]
pub struct PackedHudAtlas {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 pixel buffer (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    pub action_uvs: HashMap<u32, SpriteUv>,
    pub action_meta: HashMap<u32, ActionTooltipMeta>,
    pub status_meta: HashMap<u32, StatusTooltipMeta>,
    pub status_by_icon: HashMap<u32, u32>,
    pub sprite_icon_ids: HashMap<HudSprite, u32>,
    pub sprites: HashMap<HudSprite, SpriteUv>,
    pub fallback_uv: SpriteUv,
    pub ui_colors: TargetUiColors,
    pub combat_colors: CombatUiColors,
    /// Native CN FFXIV `Jupiter_90` / `Jupiter_46` FlyText numeral glyphs inside this SAME atlas.
    pub flytext_font: FlyTextFontAtlas,
    /// Native CN FFXIV `MiedingerMid_36` wide geometric numerals (`'0'..'9'`) for Job Gauges (e.g. SAM Kenki).
    pub gauge_num_font: FlyTextFontAtlas,
    pub exd_hits: usize,
    pub exd_total: usize,
    pub exd_status: String,
    pub source_summary: String,
}

impl PackedHudAtlas {
    /// Look up an action icon UV, safely falling back to `fallback_uv` on unknown IDs (never panics).
    #[inline]
    pub fn action_uv(&self, action_id: u32) -> SpriteUv {
        self.action_uvs
            .get(&action_id)
            .copied()
            .unwrap_or(self.fallback_uv)
    }

    #[inline]
    pub fn sprite_uv(&self, sprite: HudSprite) -> Option<SpriteUv> {
        self.sprites.get(&sprite).copied()
    }

    #[inline]
    pub fn action_meta(&self, action_id: u32) -> Option<&ActionTooltipMeta> {
        self.action_meta.get(&action_id)
    }

    #[inline]
    pub fn status_meta(&self, status_id: u32) -> Option<&StatusTooltipMeta> {
        self.status_meta.get(&status_id)
    }

    #[inline]
    pub fn status_meta_by_icon(&self, icon_id: u32) -> Option<&StatusTooltipMeta> {
        self.status_by_icon
            .get(&icon_id)
            .and_then(|sid| self.status_meta.get(sid))
    }

    /// Look up native CN `Status.exd` metadata by exact `status_id` first, falling back to
    /// the sprite's manifest `icon_id` so icon-keyed job statuses (SAM/RDM) resolve automatically.
    #[inline]
    pub fn lookup_status_meta(
        &self,
        status_id: Option<u32>,
        sprite: HudSprite,
    ) -> Option<&StatusTooltipMeta> {
        if let Some(id) = status_id {
            if let Some(meta) = self.status_meta.get(&id) {
                return Some(meta);
            }
        }
        if let Some(&icon_id) = self.sprite_icon_ids.get(&sprite) {
            if let Some(meta) = self.status_meta_by_icon(icon_id) {
                return Some(meta);
            }
        }
        None
    }

    /// Look up the native `Action.exd`-derived Patch 6.3+ `DamageType` for `action_id`
    /// (`DamageType::None` if unknown or non-damaging).
    #[inline]
    pub fn action_damage_type(&self, action_id: u32) -> DamageType {
        self.action_meta
            .get(&action_id)
            .map(|m| m.damage_type)
            .unwrap_or(DamageType::None)
    }

    /// Build a minimal synthetic atlas for unit tests or when local FFXIV files are unavailable.
    pub fn synthetic_fallback(manifest: &HudAtlasManifest) -> Self {
        let mut packer = ShelfAtlasPacker::new(512);
        let tile_rgba = vec![200u8; 16 * 16 * 4];
        let fallback_uv = packer.place_placeholder(16, 16, &tile_rgba, false);

        let mut action_uvs = HashMap::new();
        let mut action_meta = HashMap::new();
        for entry in &manifest.actions {
            let uv = packer.place_placeholder(16, 16, &tile_rgba, false);
            action_uvs.insert(entry.action_id, uv);
            action_meta.insert(
                entry.action_id,
                ActionTooltipMeta {
                    action_id: entry.action_id,
                    icon_id: entry.fallback_icon_id,
                    name_cn: entry.fallback_name_cn.to_string(),
                    category_cn: entry.fallback_category_cn.to_string(),
                    cast_secs: entry.cast_secs,
                    recast_secs: entry.recast_secs,
                    cost_text: entry.cost_text.to_string(),
                    description_cn: format!("{}（离线回退说明）", entry.fallback_name_cn),
                    damage_type: DamageType::from_fallback_category_cn(entry.fallback_category_cn),
                    from_exd: false,
                },
            );
        }

        let mut sprites = HashMap::new();
        let mut sprite_icon_ids = HashMap::new();
        for &sp in &HudSprite::ALL_SHARED_UI {
            sprites
                .entry(sp)
                .or_insert_with(|| packer.place_placeholder(16, 16, &tile_rgba, false));
        }
        for &(sp, icon_id) in &manifest.status_icons {
            sprite_icon_ids.insert(sp, icon_id);
            sprites
                .entry(sp)
                .or_insert_with(|| packer.place_placeholder(16, 16, &tile_rgba, false));
        }
        for sheet in &manifest.job_sheets {
            for crop in sheet.crops {
                sprites
                    .entry(crop.sprite)
                    .or_insert_with(|| packer.place_placeholder(16, 16, &tile_rgba, false));
            }
        }

        let (width, height, rgba) = packer.finish();
        let fallback_uv = normalize_pixel_uv(fallback_uv, width, height);
        let action_uvs = action_uvs
            .into_iter()
            .map(|(k, v)| (k, normalize_pixel_uv(v, width, height)))
            .collect();
        let sprites = sprites
            .into_iter()
            .map(|(k, v)| (k, normalize_pixel_uv(v, width, height)))
            .collect();
        let exd_total = action_meta.len();
        Self {
            width,
            height,
            rgba,
            action_uvs,
            action_meta,
            status_meta: HashMap::new(),
            status_by_icon: HashMap::new(),
            sprite_icon_ids,
            sprites,
            fallback_uv,
            ui_colors: TargetUiColors::default(),
            combat_colors: CombatUiColors::default(),
            flytext_font: FlyTextFontAtlas::default(),
            gauge_num_font: FlyTextFontAtlas::default(),
            exd_hits: 0,
            exd_total,
            exd_status: format!("Fallback (0/{exd_total})"),
            source_summary: "Synthetic fallback atlas".to_string(),
        }
    }
}

/// Normalize and sanitize CN EXD text (strip control codes, normalize newlines).
pub fn clean_exd_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut consecutive_newlines = 0usize;
    for ch in normalized.chars() {
        if ch == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                out.push('\n');
            }
        } else if !ch.is_control() {
            consecutive_newlines = 0;
            out.push(ch);
        }
    }
    out.trim().to_string()
}

/// Crop a sub-rectangle `(x, y, w, h)` from a decoded RGBA8 sheet (bounds-checked).
fn crop_rgba8(
    sheet_rgba: &[u8],
    sheet_w: u32,
    sheet_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    if w == 0 || h == 0 || x + w > sheet_w || y + h > sheet_h {
        return Err(format!(
            "crop rect ({x},{y},{w},{h}) out of bounds for sheet {sheet_w}x{sheet_h}"
        ));
    }
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for row in 0..h as usize {
        let src_start = ((y as usize + row) * (sheet_w as usize) + (x as usize)) * 4;
        let dst_start = row * (w as usize) * 4;
        out[dst_start..dst_start + (w as usize) * 4]
            .copy_from_slice(&sheet_rgba[src_start..src_start + (w as usize) * 4]);
    }
    Ok((w, h, out))
}

struct PlacedRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    clamp_edge: bool,
    rgba: Vec<u8>,
}

/// Simple deterministic shelf packer with 2px padding around every sprite to eliminate
/// bilinear texture bleed under D3D12 `D3D12_FILTER_MIN_MAG_MIP_LINEAR`.
struct ShelfAtlasPacker {
    atlas_w: u32,
    cursor_x: u32,
    cursor_y: u32,
    shelf_h: u32,
    items: Vec<PlacedRect>,
}

impl ShelfAtlasPacker {
    const PAD: u32 = 2;

    fn new(atlas_w: u32) -> Self {
        Self {
            atlas_w: atlas_w.max(256),
            cursor_x: 0,
            cursor_y: 0,
            shelf_h: 0,
            items: Vec::with_capacity(96),
        }
    }

    fn alloc(&mut self, w: u32, h: u32, rgba: Vec<u8>, clamp_edge: bool) -> (u32, u32) {
        let cell_w = w + Self::PAD * 2;
        let cell_h = h + Self::PAD * 2;
        if self.cursor_x + cell_w > self.atlas_w && self.cursor_x > 0 {
            self.cursor_x = 0;
            self.cursor_y += self.shelf_h;
            self.shelf_h = 0;
        }
        let x = self.cursor_x + Self::PAD;
        let y = self.cursor_y + Self::PAD;
        self.cursor_x += cell_w;
        self.shelf_h = self.shelf_h.max(cell_h);
        self.items.push(PlacedRect {
            x,
            y,
            w,
            h,
            clamp_edge,
            rgba,
        });
        (x, y)
    }

    fn place_placeholder(&mut self, w: u32, h: u32, rgba: &[u8], clamp_edge: bool) -> SpriteUv {
        let (x, y) = self.alloc(w, h, rgba.to_vec(), clamp_edge);
        // Temporary pixel coords stored in uv0/uv1; normalized in `finish()` or via helper.
        SpriteUv {
            uv0: [x as f32, y as f32],
            uv1: [(x + w) as f32, (y + h) as f32],
            width: w,
            height: h,
        }
    }

    fn total_height(&self) -> u32 {
        let raw_h = (self.cursor_y + self.shelf_h).max(64);
        // Round up to multiple of 16 for tidy D3D12 texture dimensions.
        (raw_h + 15) & !15
    }

    fn finish(self) -> (u32, u32, Vec<u8>) {
        let atlas_w = self.atlas_w;
        let atlas_h = self.total_height();
        let mut buf = vec![0u8; (atlas_w as usize) * (atlas_h as usize) * 4];
        let stride = (atlas_w as usize) * 4;

        for item in &self.items {
            let w = item.w as usize;
            let h = item.h as usize;
            for row in 0..h {
                let src = row * w * 4;
                let dst = (item.y as usize + row) * stride + (item.x as usize) * 4;
                buf[dst..dst + w * 4].copy_from_slice(&item.rgba[src..src + w * 4]);
                if item.clamp_edge && w > 0 {
                    // Extrude 1px left and right edge into padding so horizontal fill bars stay sharp.
                    let left_px = &item.rgba[src..src + 4];
                    let right_px = &item.rgba[src + (w - 1) * 4..src + w * 4];
                    let dst_l = dst - 4;
                    let dst_r = dst + w * 4;
                    buf[dst_l..dst_l + 4].copy_from_slice(left_px);
                    buf[dst_r..dst_r + 4].copy_from_slice(right_px);
                }
            }
            if item.clamp_edge && h > 0 {
                // Extrude 1px top and bottom row into padding.
                let top_src = (item.y as usize) * stride + (item.x as usize) * 4;
                let top_dst = (item.y as usize - 1) * stride + (item.x as usize) * 4;
                let bot_src = (item.y as usize + h - 1) * stride + (item.x as usize) * 4;
                let bot_dst = (item.y as usize + h) * stride + (item.x as usize) * 4;
                let row_len = w * 4;
                let top_copy = buf[top_src..top_src + row_len].to_vec();
                let bot_copy = buf[bot_src..bot_src + row_len].to_vec();
                buf[top_dst..top_dst + row_len].copy_from_slice(&top_copy);
                buf[bot_dst..bot_dst + row_len].copy_from_slice(&bot_copy);
            }
        }

        (atlas_w, atlas_h, buf)
    }
}

fn normalize_pixel_uv(px_uv: SpriteUv, atlas_w: u32, atlas_h: u32) -> SpriteUv {
    let inv_w = 1.0 / (atlas_w.max(1) as f32);
    let inv_h = 1.0 / (atlas_h.max(1) as f32);
    SpriteUv {
        uv0: [px_uv.uv0[0] * inv_w, px_uv.uv0[1] * inv_h],
        uv1: [px_uv.uv1[0] * inv_w, px_uv.uv1[1] * inv_h],
        width: px_uv.width,
        height: px_uv.height,
    }
}

fn read_icon_rgba8(iw: &Ironworks, icon_id: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let hd = icon_tex_path(icon_id, true);
    let sd = icon_tex_path(icon_id, false);
    let raw = match iw.file::<Vec<u8>>(&hd) {
        Ok(b) => b,
        Err(_) => iw
            .file::<Vec<u8>>(&sd)
            .map_err(|e| format!("icon {icon_id} not found ({hd} / {sd}): {e:?}"))?,
    };
    let (w, h, _fmt, rgba) = decode_ffxiv_tex_rgba8(&raw)?;
    Ok((w, h, rgba))
}

/// Read Patch 6.3+ `DamageType` directly from `Action.exd` col 44 (`AttackType`, `i8`).
pub fn read_action_damage_type_exd(excel: &Excel, action_id: u32) -> Option<DamageType> {
    let action_sheet = excel.sheet("Action").ok()?;
    let row = action_sheet.row(action_id).ok()?;
    let atk = row.field(44).ok().and_then(|f| match f {
        ironworks::excel::Field::I8(v) => Some(v),
        ironworks::excel::Field::U8(v) => Some(v as i8),
        _ => None,
    })?;
    Some(DamageType::from_exd_attack_type(atk))
}

fn try_read_action_full_exd(
    excel: &Excel,
    action_id: u32,
) -> Option<(
    Option<String>,
    Option<u32>,
    Option<String>,
    Option<String>,
    Option<DamageType>,
)> {
    let action_sheet = excel.sheet("Action").ok()?;
    let row = action_sheet.row(action_id).ok()?;

    let name = row
        .field(0)
        .ok()
        .and_then(|f| f.into_string().ok())
        .and_then(|s| s.format().ok())
        .map(|s| clean_exd_text(&s))
        .filter(|s| !s.is_empty());

    let icon_id = row
        .field(2)
        .ok()
        .and_then(|f| f.into_u16().ok())
        .map(u32::from)
        .filter(|&id| id > 0);

    let category = row
        .field(3)
        .ok()
        .and_then(|f| f.into_u8().ok())
        .and_then(|cat_id| {
            excel
                .sheet("ActionCategory")
                .ok()
                .and_then(|s| s.row(cat_id as u32).ok())
                .and_then(|r| r.field(0).ok())
                .and_then(|f| f.into_string().ok())
                .and_then(|s| s.format().ok())
                .map(|s| clean_exd_text(&s))
                .filter(|s| !s.is_empty())
        });

    let damage_type = row
        .field(44)
        .ok()
        .and_then(|f| match f {
            ironworks::excel::Field::I8(v) => Some(v),
            ironworks::excel::Field::U8(v) => Some(v as i8),
            _ => None,
        })
        .map(DamageType::from_exd_attack_type);

    let desc = excel
        .sheet("ActionTransient")
        .ok()
        .and_then(|s| s.row(action_id).ok())
        .and_then(|r| r.field(0).ok())
        .and_then(|f| f.into_string().ok())
        .and_then(|s| s.format().ok())
        .map(|s| clean_exd_text(&s))
        .filter(|s| !s.is_empty());

    Some((name, icon_id, category, desc, damage_type))
}

/// Load authentic CN FFXIV HUD textures (job actions + EXD metadata + shared potion icons +
/// job status icons + shared hotbar/castbar sheets + job gauge sheets) ONCE from local SqPack,
/// packing everything into a SINGLE static RGBA8 atlas (`hud_uploads == 1` per job).
pub fn load_hud_atlas(
    ffxiv_path: &Path,
    manifest: &HudAtlasManifest,
) -> Result<PackedHudAtlas, String> {
    load_hud_atlas_with_color_crops(ffxiv_path, manifest, &[])
}

pub fn read_local_uld(ffxiv_path: &Path, uld_path: &str) -> Result<Vec<u8>, String> {
    let root = normalize_ffxiv_root(ffxiv_path);
    Ironworks::new()
        .with_resource(SqPack::new(Install::at(&root)))
        .file::<Vec<u8>>(uld_path)
        .map_err(|e| format!("failed to read {uld_path}: {e:?}"))
}

pub fn load_hud_atlas_with_color_crops(
    ffxiv_path: &Path,
    manifest: &HudAtlasManifest,
    color_crops: &[HudColorCrop],
) -> Result<PackedHudAtlas, String> {
    let root = normalize_ffxiv_root(ffxiv_path);
    if root.as_os_str().is_empty() || !root.join("game").join("sqpack").is_dir() {
        return Err(format!(
            "FFXIV game/sqpack directory not found under {}",
            root.display()
        ));
    }

    let iw = Arc::new(Ironworks::new().with_resource(SqPack::new(Install::at(&root))));
    let excel = client_excel(Arc::clone(&iw));

    let mut packer = ShelfAtlasPacker::new(2048);

    // 0. Pack a neutral 16x16 fallback tile first.
    let mut fallback_rgba = vec![0u8; 16 * 16 * 4];
    for i in 0..(16 * 16) {
        fallback_rgba[i * 4] = 96;
        fallback_rgba[i * 4 + 1] = 104;
        fallback_rgba[i * 4 + 2] = 120;
        fallback_rgba[i * 4 + 3] = 255;
    }
    let fallback_px = packer.place_placeholder(16, 16, &fallback_rgba, false);

    // 1. Job action icons + CN EXD metadata cache.
    let mut raw_action_uvs: HashMap<u32, SpriteUv> = HashMap::with_capacity(manifest.actions.len());
    let mut action_meta: HashMap<u32, ActionTooltipMeta> =
        HashMap::with_capacity(manifest.actions.len());
    let mut exd_hits = 0usize;

    for entry in &manifest.actions {
        let (exd_name, exd_icon, exd_cat, exd_desc, exd_damage_type) =
            try_read_action_full_exd(&excel, entry.action_id)
                .unwrap_or((None, None, None, None, None));

        // Some legacy/retired actions point to placeholder icon 786 in 7.0 EXD while their
        // authentic HD icons remain intact in SqPack; honor `prefer_fallback_on_placeholder`.
        let icon_id = if entry.prefer_fallback_on_placeholder && exd_icon == Some(786) {
            entry.fallback_icon_id
        } else {
            exd_icon.unwrap_or(entry.fallback_icon_id)
        };

        let name_cn = exd_name.unwrap_or_else(|| entry.fallback_name_cn.to_string());
        let category_cn = exd_cat.unwrap_or_else(|| entry.fallback_category_cn.to_string());
        let damage_type = exd_damage_type
            .unwrap_or_else(|| DamageType::from_fallback_category_cn(&category_cn));
        let (description_cn, from_exd) = match exd_desc {
            Some(d) => {
                exd_hits += 1;
                (d, true)
            }
            None => (format!("{}（国服 EXD 回退说明）", name_cn), false),
        };

        let uv = match read_icon_rgba8(&iw, icon_id) {
            Ok((w, h, rgba)) => packer.place_placeholder(w, h, &rgba, false),
            Err(_) => match read_icon_rgba8(&iw, entry.fallback_icon_id) {
                Ok((w, h, rgba)) => packer.place_placeholder(w, h, &rgba, false),
                Err(_) => fallback_px,
            },
        };
        raw_action_uvs.insert(entry.action_id, uv);
        action_meta.insert(
            entry.action_id,
            ActionTooltipMeta {
                action_id: entry.action_id,
                icon_id,
                name_cn,
                category_cn,
                cast_secs: entry.cast_secs,
                recast_secs: entry.recast_secs,
                cost_text: entry.cost_text.to_string(),
                description_cn,
                damage_type,
                from_exd,
            },
        );
    }

    let mut raw_sprites: HashMap<HudSprite, SpriteUv> = HashMap::with_capacity(64);

    // 2. Job Status Buff Icons + Shared Authentic CN Potion & ClassJob Icons (7).
    const SHARED_ITEM_ICONS: [(HudSprite, u32); 10] = [
        (HudSprite::ItemCrimsonFlask, 20603),
        (HudSprite::ItemCeruleanFlask, 20623),
        (HudSprite::ItemPhysickFlask, 20625),
        (HudSprite::ItemOtherGoods, 25951),
        (HudSprite::JobIconSamurai, 62134),
        (HudSprite::JobIconCaster, 62125),
        (HudSprite::JobIconRedMage, 62135),
        (HudSprite::JobIconScholar, 62128),
        (HudSprite::JobIconDarkKnight, 62132),
        (HudSprite::JobIconAlly, 62119),
    ];
    for &(sprite, icon_id) in manifest
        .status_icons
        .iter()
        .chain(SHARED_ITEM_ICONS.iter())
    {
        if let Ok((w, h, rgba)) = read_icon_rgba8(&iw, icon_id) {
            raw_sprites.insert(sprite, packer.place_placeholder(w, h, &rgba, false));
        }
    }

    let mut pack_sheet_crops = |hd_path: &str, crops: &[TexCropSpec],
                                rgb_offsets: &[(HudSprite, [i16; 3])]| -> Result<(), String> {
        let raw = iw
            .file::<Vec<u8>>(hd_path)
            .map_err(|e| format!("failed to read {hd_path}: {e:?}"))?;
        let (sw, sh, _fmt, srgba) = decode_ffxiv_tex_rgba8(&raw)
            .map_err(|e| format!("failed to decode {hd_path}: {e}"))?;
        for crop in crops {
            let (cw, ch, mut crgba) = crop_rgba8(&srgba, sw, sh, crop.x, crop.y, crop.w, crop.h)?;
            for variant in color_crops.iter().filter(|v| v.source == crop.sprite) {
                let mut rgba = crgba.clone();
                for pixel in rgba.chunks_exact_mut(4) {
                    for (i, channel) in pixel[..3].iter_mut().enumerate() {
                        let value = i32::from(*channel) * i32::from(variant.color[i]);
                        *channel = (value / 100 + i32::from(variant.color[i + 3])).clamp(0, 255) as u8;
                    }
                }
                raw_sprites.insert(variant.sprite, packer.place_placeholder(cw, ch, &rgba, crop.clamp_edge));
            }
            if let Some((_, offsets)) = rgb_offsets.iter().find(|(sprite, _)| *sprite == crop.sprite) {
                for pixel in crgba.chunks_exact_mut(4) {
                    for (channel, offset) in pixel[..3].iter_mut().zip(offsets) {
                        *channel = (i16::from(*channel) + offset).clamp(0, 255) as u8;
                    }
                }
            }
            raw_sprites.insert(
                crop.sprite,
                packer.place_placeholder(cw, ch, &crgba, crop.clamp_edge),
            );
        }
        Ok(())
    };

    // 3. Job-specific `.tex` gauge sheets.
    for sheet in &manifest.job_sheets {
        pack_sheet_crops(sheet.tex_path, sheet.crops, sheet.rgb_offsets)?;
    }

    // 4. Shared `ui/uld/icona_frame_hr1.tex` — Exact `ui/uld/actionbar.uld` `PartList id=3` crops:
    //    `part[0/1]` SlotFrame/SlotEmpty, `part[6..13]` 8-frame 96x96 marching gold dashed ants,
    //    and `part[16]` 144x144 outer combo/proc aura glow (`hud_uploads == 1`).
    const SHARED_ICON_FRAME_CROPS: [TexCropSpec; 11] = [
        TexCropSpec { sprite: HudSprite::SlotFrame, x: 4, y: 2, w: 88, h: 92, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::SlotEmpty, x: 100, y: 2, w: 88, h: 92, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ComboBorder(0), x: 192, y: 0, w: 96, h: 96, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ComboBorder(1), x: 288, y: 0, w: 96, h: 96, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ComboBorder(2), x: 384, y: 0, w: 96, h: 96, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ComboBorder(3), x: 192, y: 96, w: 96, h: 96, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ComboBorder(4), x: 288, y: 96, w: 96, h: 96, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ComboBorder(5), x: 384, y: 96, w: 96, h: 96, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ComboBorder(6), x: 192, y: 192, w: 96, h: 96, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ComboBorder(7), x: 288, y: 192, w: 96, h: 96, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::ProcGlow, x: 480, y: 0, w: 144, h: 144, clamp_edge: false },
    ];
    pack_sheet_crops("ui/uld/icona_frame_hr1.tex", &SHARED_ICON_FRAME_CROPS, &[])?;

    // 4b. Authentic Patch 6.3+ Damage Type Icons from `common/font/fonticon_xinput.tex` (40x40 HD
    //     grid, verified pixel-exact on CN client: Physical blue sword (400,620), Magic purple
    //     wand (440,620), Unique green starburst (0,660) matching LogMessage SeString 0x76/0x77/0x78).
    const DAMAGE_TYPE_ICON_CROPS: [TexCropSpec; 3] = [
        TexCropSpec { sprite: HudSprite::DamageTypePhysical, x: 400, y: 620, w: 40, h: 40, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::DamageTypeMagic, x: 440, y: 620, w: 40, h: 40, clamp_edge: false },
        TexCropSpec { sprite: HudSprite::DamageTypeUnique, x: 0, y: 660, w: 40, h: 40, clamp_edge: false },
    ];
    pack_sheet_crops("common/font/fonticon_xinput.tex", &DAMAGE_TYPE_ICON_CROPS, &[])?;

    // 5. Shared `.uld`-driven Cast Bar (`ui/uld/castbar.uld` -> `ui/uld/parameter_gauge_hr1.tex`),
    //    Target HP Bar (`ui/uld/targetinfo.uld` -> `ui/uld/targetinfo_hr1.tex`), and
    //    Target Cast Bar (`ui/uld/targetinfocastbar.uld` -> `ui/uld/partylist_gaugecast_hr1.tex`),
    //    ALL packed into this SINGLE static atlas (`hud_uploads == 1`!).
    let mut sheet_cache: HashMap<String, (u32, u32, Vec<u8>)> = HashMap::new();
    let mut pack_uld_part = |uld_doc: Option<&uld::UldDocument>,
                             part_list_id: u32,
                             part_idx: usize,
                             sprite: HudSprite,
                             fallback_tex: &str,
                             fallback_rect: (u32, u32, u32, u32),
                             clamp_edge: bool|
     -> Result<(), String> {
        let (tex_path, x, y, w, h) = uld_doc
            .and_then(|d| d.resolve_part_hr1(part_list_id, part_idx))
            .unwrap_or_else(|| {
                (
                    fallback_tex.to_string(),
                    fallback_rect.0,
                    fallback_rect.1,
                    fallback_rect.2,
                    fallback_rect.3,
                )
            });
        if !sheet_cache.contains_key(&tex_path) {
            let raw = iw
                .file::<Vec<u8>>(&tex_path)
                .map_err(|e| format!("failed to read {tex_path}: {e:?}"))?;
            let (sw, sh, _fmt, srgba) = decode_ffxiv_tex_rgba8(&raw)
                .map_err(|e| format!("failed to decode {tex_path}: {e}"))?;
            sheet_cache.insert(tex_path.clone(), (sw, sh, srgba));
        }
        let &(sw, sh, ref srgba) = &sheet_cache[&tex_path];
        let (cw, ch, crgba) = crop_rgba8(srgba, sw, sh, x, y, w, h)?;
        raw_sprites.insert(sprite, packer.place_placeholder(cw, ch, &crgba, clamp_edge));
        Ok(())
    };

    let castbar_uld = iw
        .file::<Vec<u8>>("ui/uld/castbar.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb, clamp) in [
        (0usize, HudSprite::CastBarFrame, (0, 0, 320, 40), false),
        (1, HudSprite::CastBarGlow, (0, 40, 320, 40), false),
        (2, HudSprite::CastBarFillSilver, (0, 80, 320, 40), true),
        (3, HudSprite::CastBarFillCyan, (0, 120, 320, 40), true),
        (4, HudSprite::CastBarFillOrange, (0, 160, 320, 40), true),
        (5, HudSprite::CastBarTrack, (0, 200, 320, 40), true),
    ] {
        pack_uld_part(
            castbar_uld.as_ref(),
            2,
            part_idx,
            sprite,
            "ui/uld/parameter_gauge_hr1.tex",
            fb,
            clamp,
        )?;
    }
    // Keep legacy `TargetBarFillRed` sprite populated from parameter_gauge_hr1 row 2 (zero break)
    pack_uld_part(
        None,
        0,
        0,
        HudSprite::TargetBarFillRed,
        "ui/uld/parameter_gauge_hr1.tex",
        (12, 92, 296, 16),
        true,
    )?;

    let targetinfo_uld = iw
        .file::<Vec<u8>>("ui/uld/targetinfo.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb, clamp) in [
        (0usize, HudSprite::TargetChevronMain, (0, 0, 56, 56), false),
        (1, HudSprite::TargetChevronSub, (0, 56, 48, 32), false),
        (2, HudSprite::TargetUnderline, (0, 88, 64, 24), true),
        (3, HudSprite::TargetHpGlow, (56, 0, 24, 88), true),
        (4, HudSprite::TargetHpFrame, (0, 112, 24, 24), true),
        (5, HudSprite::TargetHpTrack, (24, 112, 24, 24), true),
        (6, HudSprite::TargetHpFill, (48, 112, 24, 24), true),
        (7, HudSprite::TargetCycleEmblem, (0, 138, 88, 40), false),
    ] {
        pack_uld_part(
            targetinfo_uld.as_ref(),
            4,
            part_idx,
            sprite,
            "ui/uld/targetinfo_hr1.tex",
            fb,
            clamp,
        )?;
    }

    let targetcast_uld = iw
        .file::<Vec<u8>>("ui/uld/targetinfocastbar.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb, clamp) in [
        (0usize, HudSprite::TargetCastFill, (16, 6, 376, 14), true),
        (1, HudSprite::TargetCastFrameAmber, (0, 24, 408, 40), true),
        (2, HudSprite::TargetCastFrameRed, (0, 64, 408, 40), true),
    ] {
        pack_uld_part(
            targetcast_uld.as_ref(),
            2,
            part_idx,
            sprite,
            "ui/uld/partylist_gaugecast_hr1.tex",
            fb,
            clamp,
        )?;
    }

    // Authentic FFXIV floating overhead lock-on cursor arrow (`TargetCursor.uld` PartList 1 parts 2 & 3)
    // packed into the SAME single static HUD atlas (`hud_uploads == 1`)!
    let targetcursor_uld = iw
        .file::<Vec<u8>>("ui/uld/targetcursor.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb) in [
        (2usize, HudSprite::TargetCursorArrowGlow, (204, 0, 144, 248)),
        (3, HudSprite::TargetCursorArrowCore, (348, 0, 144, 248)),
    ] {
        pack_uld_part(
            targetcursor_uld.as_ref(),
            1,
            part_idx,
            sprite,
            "ui/uld/targetcursor_hr1.tex",
            fb,
            false,
        )?;
    }

    // Authentic FFXIV bottom-left ChatLog (`ChatLog.uld` PartList 1 & `ChatLogPanel.uld` PartList 1)
    // packed into the EXACT SAME single static HUD atlas (`hud_uploads == 1`)!
    let chatlog_uld = iw
        .file::<Vec<u8>>("ui/uld/chatlog.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb, clamp) in [
        (12usize, HudSprite::ChatLogBg, (168, 0, 84, 84), true),
        (13, HudSprite::ChatLogFrame, (168, 84, 84, 84), true),
        (6, HudSprite::ChatLogTabCapLeft, (0, 112, 56, 56), false),
        (7, HudSprite::ChatLogTabBg, (56, 112, 56, 56), true),
        (9, HudSprite::ChatLogTabActiveGlow, (0, 168, 56, 56), false),
        (10, HudSprite::ChatLogTabInactive, (56, 168, 56, 56), true),
        (3, HudSprite::ChatLogCornerGrip, (0, 56, 56, 56), false),
        (4, HudSprite::ChatLogResizeIdle, (56, 56, 56, 56), false),
        (14, HudSprite::ChatLogDivider, (168, 176, 8, 48), true),
    ] {
        pack_uld_part(
            chatlog_uld.as_ref(),
            1,
            part_idx,
            sprite,
            "ui/uld/chatlog_hr1.tex",
            fb,
            clamp,
        )?;
    }
    let chatlogpanel_uld = iw
        .file::<Vec<u8>>("ui/uld/chatlogpanel.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb) in [
        (0usize, HudSprite::ChatLogScrollThumb, (0, 0, 24, 48)),
        (1, HudSprite::ChatLogScrollTrack, (24, 0, 24, 48)),
    ] {
        pack_uld_part(
            chatlogpanel_uld.as_ref(),
            1,
            part_idx,
            sprite,
            "ui/uld/scrollbarb_hr1.tex",
            fb,
            true,
        )?;
    }

    // Authentic FFXIV 3-segment Limit Break gauge (`LimitBreak.uld` PartList 1 parts 0..4)
    // packed into the EXACT SAME single static HUD atlas (`hud_uploads == 1`)!
    let limitbreak_uld = iw
        .file::<Vec<u8>>("ui/uld/limitbreak.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb, clamp) in [
        (0usize, HudSprite::LimitBreakFrame, (0, 0, 328, 40), false),
        (1, HudSprite::LimitBreakTrack, (0, 40, 328, 24), true),
        (2, HudSprite::LimitBreakFillCharge, (0, 64, 328, 32), true),
        (3, HudSprite::LimitBreakFillFull, (0, 96, 328, 32), true),
    ] {
        pack_uld_part(
            limitbreak_uld.as_ref(),
            1,
            part_idx,
            sprite,
            "ui/uld/limitbreak_hr1.tex",
            fb,
            clamp,
        )?;
    }

    // Authentic FFXIV Desktop Immersion Pack (`W08a`): Parameter, PartyList, NaviMap, MainCommand & WindowA
    // ALL packed into the EXACT SAME single static HUD atlas (`hud_uploads == 1`)!
    let parameter_uld = iw
        .file::<Vec<u8>>("ui/uld/parameter.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    pack_uld_part(
        parameter_uld.as_ref(),
        1,
        6,
        HudSprite::ParamBadgeCap,
        "ui/uld/parameter_gauge_hr1.tex",
        (0, 240, 64, 64),
        false,
    )?;

    let partylist_uld = iw
        .file::<Vec<u8>>("ui/uld/partylist.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (pl_id, part_idx, sprite, fb_tex, fb, clamp) in [
        (3u32, 0usize, HudSprite::PartyRowBg, "ui/uld/partylist_bg_hr1.tex", (0, 0, 576, 64), true),
        (1, 0, HudSprite::PartyGaugeFrame, "ui/uld/partylist_gaugehp_hr1.tex", (32, 0, 192, 32), true),
        (1, 1, HudSprite::PartyGaugeGlow, "ui/uld/partylist_gaugehp_hr1.tex", (0, 0, 32, 96), true),
        (1, 2, HudSprite::PartyGaugeFill, "ui/uld/partylist_gaugehp_hr1.tex", (32, 32, 32, 32), true),
        (1, 3, HudSprite::PartyAggroTrack, "ui/uld/partylist_gaugehp_hr1.tex", (128, 32, 96, 32), true),
        (7, 0, HudSprite::PartyTargetGlow, "ui/uld/partylisttargetbase_hr1.tex", (128, 0, 96, 96), true),
        (7, 2, HudSprite::PartyTargetSide, "ui/uld/partylisttargetbase_hr1.tex", (0, 0, 128, 128), false),
    ] {
        pack_uld_part(
            partylist_uld.as_ref(),
            pl_id,
            part_idx,
            sprite,
            fb_tex,
            fb,
            clamp,
        )?;
    }

    let navimap_uld = iw
        .file::<Vec<u8>>("ui/uld/navimap.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    pack_uld_part(
        navimap_uld.as_ref(),
        4,
        0,
        HudSprite::NaviMapMask,
        "ui/uld/navimap_mask_hr1.tex",
        (0, 0, 352, 352),
        false,
    )?;
    for (part_idx, sprite, fb) in [
        (0usize, HudSprite::NaviMapFrame, (0, 0, 352, 352)),
        (1, HudSprite::NaviMapCover, (352, 0, 352, 352)),
        (2, HudSprite::NaviMapPinTop, (0, 352, 72, 72)),
        (3, HudSprite::NaviMapBtnMapBg, (72, 352, 72, 72)),
        (4, HudSprite::NaviMapBtnMapIcon, (144, 352, 72, 72)),
        (7, HudSprite::NaviMapDirN, (360, 352, 64, 64)),
        (8, HudSprite::NaviMapDirW, (424, 352, 64, 64)),
        (9, HudSprite::NaviMapDirE, (488, 352, 40, 64)),
        (10, HudSprite::NaviMapDirS, (528, 352, 40, 64)),
        (11, HudSprite::NaviMapBtnLock, (568, 352, 64, 64)),
        (13, HudSprite::NaviMapBtnZoomOut, (696, 352, 56, 56)),
        (14, HudSprite::NaviMapBtnZoomIn, (752, 352, 56, 56)),
        (15, HudSprite::NaviMapBtnBg, (808, 352, 56, 56)),
        (16, HudSprite::NaviMapFieldGlow, (704, 0, 192, 192)),
        (17, HudSprite::NaviMapRingSmall, (704, 240, 64, 64)),
        (18, HudSprite::NaviMapPlayerArrow, (704, 192, 48, 48)),
        (21, HudSprite::NaviMapPlayerRing, (768, 240, 80, 80)),
    ] {
        pack_uld_part(
            navimap_uld.as_ref(),
            3,
            part_idx,
            sprite,
            "ui/uld/navimap_hr1.tex",
            fb,
            false,
        )?;
    }

    let maincmd_uld = iw
        .file::<Vec<u8>>("ui/uld/maincommand.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb) in [
        (0usize, HudSprite::MainCmdShadow, (0, 0, 64, 64)),
        (1, HudSprite::MainCmdCharacter, (64, 0, 64, 64)),
        (6, HudSprite::MainCmdInventory, (384, 0, 64, 64)),
        (7, HudSprite::MainCmdSystem, (448, 0, 64, 64)),
    ] {
        pack_uld_part(
            maincmd_uld.as_ref(),
            1,
            part_idx,
            sprite,
            "ui/uld/maincommand_icon_hr1.tex",
            fb,
            false,
        )?;
    }

    let character_uld = iw
        .file::<Vec<u8>>("ui/uld/character.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (pl_id, part_idx, sprite, fb_tex, fb, clamp) in [
        // Authentic 9-part WindowA normal frame (`character.uld` PL[1][0..8])
        (1u32, 0usize, HudSprite::WindowBgCornerTL, "ui/uld/windowa_bgnormal_corner_hr1.tex", (0, 0, 32, 128), true),
        (1, 1, HudSprite::WindowBgEdgeTop, "ui/uld/windowa_bgnormal_h_hr1.tex", (0, 0, 64, 128), true),
        (1, 2, HudSprite::WindowBgCornerTR, "ui/uld/windowa_bgnormal_corner_hr1.tex", (32, 0, 32, 128), true),
        (1, 3, HudSprite::WindowBgEdgeLeft, "ui/uld/windowa_bgnormal_v_hr1.tex", (0, 0, 32, 64), true),
        (1, 4, HudSprite::WindowBgCenter, "ui/uld/windowa_bgnormal_hv_hr1.tex", (0, 0, 64, 64), true),
        (1, 5, HudSprite::WindowBgEdgeRight, "ui/uld/windowa_bgnormal_v_hr1.tex", (32, 0, 32, 64), true),
        (1, 6, HudSprite::WindowBgCornerBL, "ui/uld/windowa_bgnormal_corner_hr1.tex", (0, 128, 32, 64), true),
        (1, 7, HudSprite::WindowBgEdgeBot, "ui/uld/windowa_bgnormal_h_hr1.tex", (0, 128, 64, 64), true),
        (1, 8, HudSprite::WindowBgCornerBR, "ui/uld/windowa_bgnormal_corner_hr1.tex", (32, 128, 32, 64), true),
        (4, 0, HudSprite::WindowGradation, "ui/uld/windowa_gradation_hr1.tex", (12, 4, 48, 48), true),
        (5, 0, HudSprite::WindowHeaderLine, "ui/uld/windowa_line_hr1.tex", (0, 0, 64, 8), true),
        (3, 0, HudSprite::WindowCloseBtn, "ui/uld/windowa_button_hr1.tex", (0, 0, 56, 56), false),
        (6, 0, HudSprite::WindowTabActive, "ui/uld/tabbuttona_hr1.tex", (0, 0, 176, 52), true),
        (6, 1, HudSprite::WindowTabInactive, "ui/uld/tabbuttona_hr1.tex", (0, 52, 176, 52), true),
        (8, 0, HudSprite::WindowDragSlot, "ui/uld/dragtargeta_hr1.tex", (0, 0, 88, 88), false),
        (9, 0, HudSprite::WindowPreviewFrame, "ui/uld/previewa_hr1.tex", (0, 0, 72, 72), true),
        (11, 6, HudSprite::WindowSubPanelBg, "ui/uld/bgparts_hr1.tex", (0, 0, 64, 64), true),
        // Authentic Character paper-doll empty equipment silhouettes (`character.uld` PL[12])
        (12, 17, HudSprite::CharSlotSilWeapon, "ui/uld/character_hr1.tex", (0, 0, 64, 64), false),
        (12, 18, HudSprite::CharSlotSilOffhand, "ui/uld/character_hr1.tex", (64, 0, 64, 64), false),
        (12, 19, HudSprite::CharSlotSilHead, "ui/uld/character_hr1.tex", (128, 0, 64, 64), false),
        (12, 20, HudSprite::CharSlotSilBody, "ui/uld/character_hr1.tex", (192, 0, 64, 64), false),
        (12, 21, HudSprite::CharSlotSilHands, "ui/uld/character_hr1.tex", (256, 0, 64, 64), false),
        (12, 23, HudSprite::CharSlotSilLegs, "ui/uld/character_hr1.tex", (320, 0, 64, 64), false),
        (12, 24, HudSprite::CharSlotSilFeet, "ui/uld/character_hr1.tex", (384, 0, 64, 64), false),
        (12, 28, HudSprite::CharSlotSilRing, "ui/uld/character_hr1.tex", (0, 64, 64, 64), false),
        (12, 30, HudSprite::CharSlotSilSoul, "ui/uld/character_hr1.tex", (64, 64, 64, 64), false),
    ] {
        pack_uld_part(
            character_uld.as_ref(),
            pl_id,
            part_idx,
            sprite,
            fb_tex,
            fb,
            clamp,
        )?;
    }

    let charstatus_uld = iw
        .file::<Vec<u8>>("ui/uld/characterstatus.uld")
        .ok()
        .and_then(|b| uld::parse_uld(&b).ok());
    for (part_idx, sprite, fb, clamp) in [
        (40usize, HudSprite::CharStatBarFrame, (0, 0, 48, 24), true),
        (41, HudSprite::CharStatBarHp, (0, 24, 48, 16), true),
        (42, HudSprite::CharStatBarMp, (0, 40, 48, 16), true),
    ] {
        pack_uld_part(
            charstatus_uld.as_ref(),
            2,
            part_idx,
            sprite,
            "ui/uld/character_hr1.tex",
            fb,
            clamp,
        )?;
    }

    // 6. Authentic CN FFXIV FlyText numeric glyphs (`Jupiter_90.fdt` '0'..'9','!' + `Jupiter_46.fdt`
    //    '+','-') decoded with crisp pre-baked solid outline directly into this SAME static atlas
    //    (`hud_uploads == 1`!).
    let mut raw_flytext_glyphs: HashMap<char, FlyTextGlyphSprite> = HashMap::with_capacity(16);
    let mut flytext_line_height = 104.0f32;
    let mut flytext_ascent = 80.0f32;
    let mut flytext_from_sqpack = false;

    let mut load_font_sheet = |file_idx: u8| -> Option<(u32, u32, Vec<u8>)> {
        let key = format!("common/font/font{file_idx}.tex");
        if !sheet_cache.contains_key(&key) {
            let raw = iw.file::<Vec<u8>>(&key).ok()?;
            let (sw, sh, _fmt, srgba) = decode_ffxiv_tex_rgba8(&raw).ok()?;
            sheet_cache.insert(key.clone(), (sw, sh, srgba));
        }
        sheet_cache.get(&key).cloned()
    };

    if let Some(j90) = iw
        .file::<Vec<u8>>("common/font/Jupiter_90.fdt")
        .ok()
        .and_then(|b| fdt::parse_fdt(&b).ok())
    {
        flytext_line_height = j90.line_height as f32;
        flytext_ascent = j90.ascent as f32;
        // Authentic FFXIV soft outer glow halo radius (at 90pt `104px` cell -> ~2.6px soft halo on screen)
        let outline_rad_px = 6.2f32;

        for ch in ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '!'] {
            if let Some(&g) = j90.glyphs.get(&ch) {
                if let Some((sw, sh, srgba)) = load_font_sheet(g.file_index) {
                    if let Ok((gw, gh, mask)) = fdt::extract_glyph_alpha(&srgba, sw, sh, g) {
                        let (ow, oh, pad, fill_rgba, edge_rgba) =
                            fdt::build_glyph_fill_and_outline_rgba(&mask, gw, gh, outline_rad_px);
                        let fill_uv = packer.place_placeholder(ow, oh, &fill_rgba, false);
                        let edge_uv = packer.place_placeholder(ow, oh, &edge_rgba, false);
                        let (advance_px, draw_x_nudge) = if ch == '!' {
                            // Iconic slanted FFXIV '!' (`Addon[982]` / `Addon[1005]`)
                            (26.0, -4.0)
                        } else {
                            // Natural FFXIV Jupiter tabular spacing (`tabular_advance = 46px`, airy & crisp!)
                            (g.tabular_advance() * 0.98, 0.0)
                        };
                        raw_flytext_glyphs.insert(
                            ch,
                            FlyTextGlyphSprite {
                                fill_uv,
                                edge_uv,
                                glyph_w: gw as f32,
                                glyph_h: gh as f32,
                                pad_px: pad as f32,
                                advance_px,
                                draw_x_nudge,
                            },
                        );
                    }
                }
            }
        }

        // Pack matching '+' and '-' from `Jupiter_46.fdt`, scaled cleanly to `Jupiter_90` line height
        if let Some(j46) = iw
            .file::<Vec<u8>>("common/font/Jupiter_46.fdt")
            .ok()
            .and_then(|b| fdt::parse_fdt(&b).ok())
        {
            let h_scale = (flytext_line_height / (j46.line_height.max(1) as f32)).clamp(1.0, 2.0);
            for ch in ['+', '-'] {
                if let Some(&g) = j46.glyphs.get(&ch) {
                    if let Some((sw, sh, srgba)) = load_font_sheet(g.file_index) {
                        if let Ok((gw, gh, mask)) = fdt::extract_glyph_alpha(&srgba, sw, sh, g) {
                            let dst_w = ((gw as f32 * h_scale).round() as u32).max(8);
                            let dst_h = ((gh as f32 * h_scale).round() as u32).max(16);
                            let resized = fdt::resize_alpha_bilinear(&mask, gw, gh, dst_w, dst_h);
                            let (ow, oh, pad, fill_rgba, edge_rgba) =
                                fdt::build_glyph_fill_and_outline_rgba(
                                    &resized,
                                    dst_w,
                                    dst_h,
                                    outline_rad_px,
                                );
                            let fill_uv = packer.place_placeholder(ow, oh, &fill_rgba, false);
                            let edge_uv = packer.place_placeholder(ow, oh, &edge_rgba, false);
                            raw_flytext_glyphs.insert(
                                ch,
                                FlyTextGlyphSprite {
                                    fill_uv,
                                    edge_uv,
                                    glyph_w: dst_w as f32,
                                    glyph_h: dst_h as f32,
                                    pad_px: pad as f32,
                                    advance_px: (dst_w as f32 * 0.92).max(20.0),
                                    draw_x_nudge: 0.0,
                                },
                            );
                        }
                    }
                }
            }
        }

        flytext_from_sqpack = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '!']
            .iter()
            .all(|c| raw_flytext_glyphs.contains_key(c));
    }

    // 7. Authentic CN FFXIV Job Gauge numeric glyphs (`MiedingerMid_36.fdt` '0'..'9', wide squared
    //    Eurostile numerals used on SAM Kenki & FFXIV Job Gauges) packed into this SAME static atlas!
    let mut raw_gauge_glyphs: HashMap<char, FlyTextGlyphSprite> = HashMap::with_capacity(12);
    let mut gauge_line_height = 44.0f32;
    let mut gauge_ascent = 34.0f32;
    let mut gauge_from_sqpack = false;

    for font_path in [
        "common/font/MiedingerMid_36.fdt",
        "common/font/MiedingerMid_18.fdt",
        "common/font/MiedingerMid_14.fdt",
    ] {
        if let Some(mfont) = iw
            .file::<Vec<u8>>(font_path)
            .ok()
            .and_then(|b| fdt::parse_fdt(&b).ok())
        {
            gauge_line_height = mfont.line_height as f32;
            gauge_ascent = mfont.ascent as f32;
            let outline_rad_px = (gauge_line_height * 0.068).clamp(1.8, 3.6);
            for ch in ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'] {
                if let Some(&g) = mfont.glyphs.get(&ch) {
                    if let Some((sw, sh, srgba)) = load_font_sheet(g.file_index) {
                        if let Ok((gw, gh, mask)) = fdt::extract_glyph_alpha(&srgba, sw, sh, g) {
                            let (ow, oh, pad, fill_rgba, edge_rgba) =
                                fdt::build_glyph_fill_and_outline_rgba(&mask, gw, gh, outline_rad_px);
                            let fill_uv = packer.place_placeholder(ow, oh, &fill_rgba, false);
                            let edge_uv = packer.place_placeholder(ow, oh, &edge_rgba, false);
                            raw_gauge_glyphs.insert(
                                ch,
                                FlyTextGlyphSprite {
                                    fill_uv,
                                    edge_uv,
                                    glyph_w: gw as f32,
                                    glyph_h: gh as f32,
                                    pad_px: pad as f32,
                                    advance_px: g.tabular_advance(),
                                    draw_x_nudge: 0.0,
                                },
                            );
                        }
                    }
                }
            }
            gauge_from_sqpack = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9']
                .iter()
                .all(|c| raw_gauge_glyphs.contains_key(c));
            if gauge_from_sqpack {
                break;
            }
        }
    }

    let (atlas_w, atlas_h, rgba) = packer.finish();

    let fallback_uv = normalize_pixel_uv(fallback_px, atlas_w, atlas_h);
    let action_uvs: HashMap<u32, SpriteUv> = raw_action_uvs
        .into_iter()
        .map(|(k, v)| (k, normalize_pixel_uv(v, atlas_w, atlas_h)))
        .collect();
    let sprites: HashMap<HudSprite, SpriteUv> = raw_sprites
        .into_iter()
        .map(|(k, v)| (k, normalize_pixel_uv(v, atlas_w, atlas_h)))
        .collect();
    let flytext_glyphs: HashMap<char, FlyTextGlyphSprite> = raw_flytext_glyphs
        .into_iter()
        .map(|(ch, mut g)| {
            g.fill_uv = normalize_pixel_uv(g.fill_uv, atlas_w, atlas_h);
            g.edge_uv = normalize_pixel_uv(g.edge_uv, atlas_w, atlas_h);
            (ch, g)
        })
        .collect();
    let flytext_font = FlyTextFontAtlas {
        glyphs: flytext_glyphs,
        line_height: flytext_line_height,
        ascent: flytext_ascent,
        from_sqpack: flytext_from_sqpack,
    };
    let gauge_glyphs: HashMap<char, FlyTextGlyphSprite> = raw_gauge_glyphs
        .into_iter()
        .map(|(ch, mut g)| {
            g.fill_uv = normalize_pixel_uv(g.fill_uv, atlas_w, atlas_h);
            g.edge_uv = normalize_pixel_uv(g.edge_uv, atlas_w, atlas_h);
            (ch, g)
        })
        .collect();
    let gauge_num_font = FlyTextFontAtlas {
        glyphs: gauge_glyphs,
        line_height: gauge_line_height,
        ascent: gauge_ascent,
        from_sqpack: gauge_from_sqpack,
    };

    let exd_total = manifest.actions.len();
    let exd_status = if exd_hits == exd_total {
        format!("EXD CN live ({exd_hits}/{exd_total})")
    } else if exd_hits > 0 {
        format!("EXD partial ({exd_hits}/{exd_total})")
    } else {
        format!("Static fallback (0/{exd_total})")
    };
    let source_summary = format!(
        "CN HUD Atlas {}x{} RGBA8 | {} skills + {} UI sprites + {} Jupiter + {} Miedinger glyphs | {}",
        atlas_w,
        atlas_h,
        action_uvs.len(),
        sprites.len(),
        flytext_font.glyphs.len(),
        gauge_num_font.glyphs.len(),
        exd_status
    );

    let sprite_icon_ids: HashMap<HudSprite, u32> = manifest.status_icons.iter().copied().collect();
    let (status_meta, status_by_icon) = status_exd::load_status_exd_cache(&excel);
    let ui_colors = read_target_ui_colors_exd(&excel);
    let combat_colors = read_combat_ui_colors_exd(&excel);

    Ok(PackedHudAtlas {
        width: atlas_w,
        height: atlas_h,
        rgba,
        action_uvs,
        action_meta,
        status_meta,
        status_by_icon,
        sprite_icon_ids,
        sprites,
        fallback_uv,
        ui_colors,
        combat_colors,
        flytext_font,
        gauge_num_font,
        exd_hits,
        exd_total,
        exd_status,
        source_summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_manifest() -> HudAtlasManifest {
        HudAtlasManifest {
            actions: vec![
                ActionCatalogEntry {
                    action_id: 7477,
                    fallback_icon_id: 3151,
                    fallback_name_cn: "SampleA",
                    fallback_category_cn: "战技",
                    cast_secs: 0.0,
                    recast_secs: 2.5,
                    cost_text: "",
                    prefer_fallback_on_placeholder: false,
                },
                ActionCatalogEntry {
                    action_id: 7480,
                    fallback_icon_id: 3166,
                    fallback_name_cn: "SampleB",
                    fallback_category_cn: "战技",
                    cast_secs: 0.0,
                    recast_secs: 2.5,
                    cost_text: "",
                    prefer_fallback_on_placeholder: false,
                },
            ],
            status_icons: vec![(HudSprite::Custom(1), 213311)],
            job_sheets: Vec::new(),
        }
    }

    #[test]
    fn icon_path_formatting_matches_ffxiv_sqpack_convention() {
        assert_eq!(icon_tex_path(3151, true), "ui/icon/003000/003151_hr1.tex");
        assert_eq!(icon_tex_path(3151, false), "ui/icon/003000/003151.tex");
    }

    #[test]
    fn decode_synthetic_bgra8_tex() {
        let mut buf = vec![0u8; 80 + 16]; // 2x2 BGRA8
        buf[4..8].copy_from_slice(&0x1450u32.to_le_bytes());
        buf[8..10].copy_from_slice(&2u16.to_le_bytes());
        buf[10..12].copy_from_slice(&2u16.to_le_bytes());
        buf[28..32].copy_from_slice(&80u32.to_le_bytes());
        buf[80..84].copy_from_slice(&[10, 20, 30, 255]);
        let (w, h, fmt, rgba) = decode_ffxiv_tex_rgba8(&buf).unwrap();
        assert_eq!((w, h, fmt), (2, 2, 0x1450));
        assert_eq!(&rgba[0..4], &[30, 20, 10, 255]);
    }

    fn assert_valid_uv(uv: SpriteUv, label: &str) {
        assert!(
            uv.uv0[0] >= 0.0 && uv.uv0[1] >= 0.0 && uv.uv1[0] <= 1.0 && uv.uv1[1] <= 1.0,
            "UV out of [0,1] for {label}: {uv:?}"
        );
        assert!(
            uv.uv0[0] < uv.uv1[0] && uv.uv0[1] < uv.uv1[1],
            "degenerate UV for {label}: {uv:?}"
        );
        assert!(uv.width > 0 && uv.height > 0, "zero dims for {label}");
    }

    #[test]
    fn synthetic_hud_atlas_covers_manifest_actions_shared_sprites_and_safe_fallback() {
        let manifest = test_manifest();
        let atlas = PackedHudAtlas::synthetic_fallback(&manifest);
        assert_eq!(atlas.rgba.len(), (atlas.width * atlas.height * 4) as usize);
        assert_valid_uv(atlas.fallback_uv, "fallback");

        for entry in &manifest.actions {
            assert!(atlas.action_uvs.contains_key(&entry.action_id));
            assert_valid_uv(atlas.action_uv(entry.action_id), entry.fallback_name_cn);
            assert!(atlas.action_meta(entry.action_id).is_some());
        }
        for &sp in &HudSprite::ALL_SHARED_UI {
            assert!(atlas.sprite_uv(sp).is_some(), "missing shared sprite {sp:?}");
        }
        assert!(atlas.sprite_uv(HudSprite::Custom(1)).is_some());
        assert_eq!(atlas.action_uv(999_999), atlas.fallback_uv);
        assert!(atlas.action_meta(999_999).is_none());

        let half = atlas.fallback_uv.crop_horizontal(0.5);
        assert!(half.uv1[0] > half.uv0[0] && half.uv1[0] < atlas.fallback_uv.uv1[0]);
        let zero = atlas.fallback_uv.crop_horizontal(0.0);
        assert_eq!(zero.uv1[0], zero.uv0[0]);
    }

    #[test]
    fn load_generic_cn_hud_atlas_if_present() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let manifest = test_manifest();
        let atlas = load_hud_atlas(root, &manifest).expect("build generic CN HUD atlas");
        assert_eq!(atlas.width, 2048);
        assert_eq!(atlas.action_uvs.len(), 2);
        assert_eq!(atlas.exd_hits, 2);
        assert!(
            atlas.ui_colors.from_exd,
            "expected live CN UIColor.exd palette rows (12/506/508/510/511) to load"
        );
        assert!(
            atlas.combat_colors.from_exd,
            "expected live CN UIColor.exd FlyText/ChatLog palette rows (1/3/8/31/508/531/533/534/551/557/559/563/576) to load"
        );
        assert!(
            atlas.combat_colors.heal_fg[1] > 0.95 && atlas.combat_colors.heal_fg[0] < 0.80,
            "expected UIColor[551] emerald-mint heal color, got {:?}",
            atlas.combat_colors.heal_fg
        );
        assert!(
            (atlas.ui_colors.hostile_hp_fill[0] - 1.0).abs() < 0.02
                && (atlas.ui_colors.hostile_hp_fill[1] - atlas.ui_colors.hostile_hp_fill[2]).abs()
                    < 0.02,
            "expected UIColor[12] warm rose-pink (G ~= B), got {:?}",
            atlas.ui_colors.hostile_hp_fill
        );
        for &sp in &HudSprite::ALL_SHARED_UI {
            assert_valid_uv(atlas.sprite_uv(sp).unwrap(), &format!("{sp:?}"));
        }
        for i in 0..8 {
            let cb = atlas.sprite_uv(HudSprite::ComboBorder(i)).unwrap();
            assert_eq!((cb.width, cb.height), (96, 96), "actionbar.uld part[6..13] must be 96x96");
        }
        let pg = atlas.sprite_uv(HudSprite::ProcGlow).unwrap();
        assert_eq!((pg.width, pg.height), (144, 144), "actionbar.uld part[16] must be 144x144");
        assert_valid_uv(atlas.sprite_uv(HudSprite::Custom(1)).unwrap(), "custom_status");
        assert!(
            atlas.flytext_font.from_sqpack,
            "expected native CN Jupiter_90/46 FlyText glyphs packed into single static atlas"
        );
        for ch in ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '!', '+', '-'] {
            let g = atlas
                .flytext_font
                .glyphs
                .get(&ch)
                .unwrap_or_else(|| panic!("missing Jupiter glyph '{ch}'"));
            assert_valid_uv(g.fill_uv, &format!("jupiter_fill_{ch}"));
            assert_valid_uv(g.edge_uv, &format!("jupiter_edge_{ch}"));
        }
    }

    #[test]
    fn discovered_cn_sqpack_opens_simplified_chinese_action_rows() {
        let Some(root) = discover_ffxiv_root() else {
            eprintln!("skipped CN Action readback: no FFXIV client");
            return;
        };
        assert!(root.join("game/sqpack").is_dir());
        let excel = client_excel(Arc::new(
            Ironworks::new().with_resource(SqPack::new(Install::at(&root))),
        ));
        let action = excel.sheet("Action").expect("Action sheet");
        if !action.languages().expect("Action EXH").contains(&Language::ChineseSimplified) {
            eprintln!("skipped CN Action readback: selected client uses another locale");
            return;
        }
        assert_eq!(preferred_excel_language(&excel), Language::ChineseSimplified);
        let row = action.row(7480).expect("real CN Action EXD row");
        assert_eq!(row.row_id(), 7480);
        eprintln!("CN SqPack discovered and Action EXD row read in ChineseSimplified");
    }
    #[test]
    fn excel_language_priority_prefers_cn_then_en_then_ja() {
        use Language::{ChineseSimplified, English, French, Japanese, None};

        assert_eq!(
            select_excel_language(&[Japanese, English, ChineseSimplified]),
            ChineseSimplified
        );
        assert_eq!(select_excel_language(&[Japanese, English]), English);
        assert_eq!(select_excel_language(&[French, Japanese]), Japanese);
        assert_eq!(select_excel_language(&[French]), French);
        assert_eq!(select_excel_language(&[]), None);
    }
}
