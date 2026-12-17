//! Single-pass startup reader for CN `Status.exd` metadata and SeString conditional-tag
//! formatting (`W13b-R2`).
//!
//! Reads `Status` rows once during static HUD atlas initialization (zero per-frame IO and
//! zero extra D3D12 texture uploads; strictly maintains `hud_uploads == 1`).

#[cfg(test)]
#[path = "status_exd_tests.rs"]
mod tests;

use std::collections::HashMap;

use ironworks::excel::{Excel, Field};
use ironworks::sestring::{Expression, MacroKind, Payload, SeString};

use super::clean_exd_text;

/// Cached native CN `Status.exd` tooltip entry for one status effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusTooltipMeta {
    pub status_id: u32,
    pub icon_id: u32,
    pub name_cn: String,
    pub description_cn: String,
    /// Native `Status.exd` col[6] (`StatusCategory`): `1 = 增益效果`, `2 = 弱化效果`, `0 = 其他`.
    pub category: u8,
    pub from_exd: bool,
}

impl StatusTooltipMeta {
    #[inline]
    pub fn category_label_cn(&self, fallback_is_debuff: bool) -> (&'static str, bool) {
        match self.category {
            1 => ("增益效果", false),
            2 => ("弱化效果", true),
            _ if fallback_is_debuff => ("弱化效果", true),
            _ => ("增益效果", false),
        }
    }
}

fn format_sestring_recursive(s: &SeString<'_>, out: &mut String, depth: u8) {
    if depth >= 16 {
        return;
    }
    for payload in s.payloads() {
        let Ok(payload) = payload else {
            break;
        };
        match payload {
            Payload::Text(text) => {
                if let Ok(utf8) = text.as_utf8() {
                    out.push_str(utf8);
                }
            }
            Payload::Macro(mac) => match mac.kind() {
                MacroKind::NewLine => out.push('\n'),
                MacroKind::Hyphen => out.push('-'),
                MacroKind::NonBreakingSpace => out.push(' '),
                MacroKind::If => {
                    let args: Vec<Expression<'_>> =
                        mac.expressions().filter_map(Result::ok).collect();
                    let mut true_buf = String::new();
                    if let Some(Expression::SeString(sub)) = args.get(1) {
                        format_sestring_recursive(sub, &mut true_buf, depth + 1);
                    }
                    if !true_buf.is_empty() {
                        out.push_str(&true_buf);
                    } else if let Some(Expression::SeString(sub)) = args.get(2) {
                        format_sestring_recursive(sub, out, depth + 1);
                    }
                }
                MacroKind::Switch => {
                    let args: Vec<Expression<'_>> =
                        mac.expressions().filter_map(Result::ok).collect();
                    for expr in args.iter().skip(1) {
                        if let Expression::SeString(sub) = expr {
                            let mut branch = String::new();
                            format_sestring_recursive(sub, &mut branch, depth + 1);
                            if !branch.is_empty() {
                                out.push_str(&branch);
                                break;
                            }
                        }
                    }
                }
                MacroKind::String
                | MacroKind::Num
                | MacroKind::Caps
                | MacroKind::Head
                | MacroKind::Lower
                | MacroKind::LowerHead
                | MacroKind::HeadAll => {
                    if let Some(Ok(Expression::SeString(sub))) = mac.expressions().next() {
                        format_sestring_recursive(&sub, out, depth + 1);
                    }
                }
                _ => {
                    // Skip color, glow, icon, emphasis, and runtime-only styling tags cleanly.
                }
            },
        }
    }
}

/// Format any FFXIV `SeString` (including nested `If` / `Switch` / `NewLine` macros such as
/// `Status[1191] 铁壁`, `Status[1896] 秘策`, `Status[1238] 促进`) into clean display text with
/// zero residual control bytes.
pub fn format_sestring_text(s: &SeString<'_>) -> String {
    let mut raw = String::new();
    format_sestring_recursive(s, &mut raw, 0);
    clean_exd_text(&raw)
}

fn read_u32_field(field: Field) -> Option<u32> {
    match field {
        Field::U32(v) => Some(v),
        Field::U16(v) => Some(u32::from(v)),
        Field::I32(v) if v >= 0 => Some(v as u32),
        Field::I16(v) if v >= 0 => Some(v as u32),
        _ => None,
    }
}

fn read_u8_field(field: Field) -> Option<u8> {
    match field {
        Field::U8(v) => Some(v),
        Field::I8(v) if v >= 0 => Some(v as u8),
        _ => None,
    }
}

/// Perform a single pass over `Status.exd` (`Status_0_chs.exd`) to cache `(by_status_id, by_icon_id)`.
pub fn load_status_exd_cache(
    excel: &Excel,
) -> (HashMap<u32, StatusTooltipMeta>, HashMap<u32, u32>) {
    let mut by_id: HashMap<u32, StatusTooltipMeta> = HashMap::new();
    let mut by_icon: HashMap<u32, u32> = HashMap::new();

    let Ok(sheet) = excel.sheet("Status") else {
        return (by_id, by_icon);
    };

    for row in sheet.into_iter().flatten() {
        let status_id = row.row_id();
        let Some(name_cn) = row
            .field(0)
            .ok()
            .and_then(|f| f.into_string().ok())
            .map(|s| format_sestring_text(&s))
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let description_cn = row
            .field(1)
            .ok()
            .and_then(|f| f.into_string().ok())
            .map(|s| format_sestring_text(&s))
            .unwrap_or_default();

        let icon_id = row.field(2).ok().and_then(read_u32_field).unwrap_or(0);
        // Verified against CN Status.exh: col[4] = MaxStacks, col[6] = StatusCategory (1=Buff, 2=Debuff).
        let category = row.field(6).ok().and_then(read_u8_field).unwrap_or(0);

        let meta = StatusTooltipMeta {
            status_id,
            icon_id,
            name_cn,
            description_cn,
            category,
            from_exd: true,
        };

        if icon_id > 0 {
            let replace = match by_icon.get(&icon_id).and_then(|prev| by_id.get(prev)) {
                None => true,
                Some(prev) => prev.description_cn.is_empty() && !meta.description_cn.is_empty(),
            };
            if replace {
                by_icon.insert(icon_id, status_id);
            }
        }
        by_id.insert(status_id, meta);
    }

    (by_id, by_icon)
}
