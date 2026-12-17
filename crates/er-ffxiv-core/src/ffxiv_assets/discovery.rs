use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, RRF_RT_REG_EXPAND_SZ,
    RRF_RT_REG_SZ,
};

use crate::logging;

const SQPACK_DIR: &str = "game/sqpack";
const STEAM_GAME: &str = "steamapps/common/FINAL FANTASY XIV Online";
const INSTALL_DIRS: &[&str] = &[
    "上海数龙科技有限公司/最终幻想XIV",
    "WeGame/最终幻想XIV",
    "WeGame/WeGameApps/最终幻想XIV",
    "盛趣游戏/最终幻想XIV",
    "SquareEnix/FINAL FANTASY XIV - A Realm Reborn",
    "FINAL FANTASY XIV - A Realm Reborn",
    "最终幻想XIV",
];

/// Probe the launcher inputs followed by read-only machine-wide discovery.
pub(super) fn discover() -> Option<PathBuf> {
    let env = std::env::var_os("ERA_FFXIV_ROOT");
    let json = || {
        let dll = logging::module_path()?;
        let config = dll.parent()?.join("era-ffxiv-paths.json");
        configured_path(&config, json_root)
    };
    let toml = || {
        let config = logging::config_dir().join("er_ffxiv_paths.toml");
        configured_path(&config, toml_root)
    };

    select_install(
        env.as_deref(),
        json,
        toml,
        std::iter::once_with(registry_candidates)
            .flatten()
            .chain(local_drives().flat_map(drive_candidates)),
        Path::is_dir,
    )
}

fn env_path(raw: &OsStr) -> Option<PathBuf> {
    match raw.to_str() {
        Some(text) if text.trim().is_empty() => None,
        Some(text) => Some(PathBuf::from(text.trim())),
        None => Some(PathBuf::from(raw)),
    }
}

fn select_install(
    env: Option<&OsStr>,
    json: impl FnOnce() -> Option<PathBuf>,
    toml: impl FnOnce() -> Option<PathBuf>,
    automatic: impl IntoIterator<Item = PathBuf>,
    is_dir: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    env.and_then(env_path)
        .into_iter()
        .chain(std::iter::once_with(json).flatten())
        .chain(std::iter::once_with(toml).flatten())
        .chain(automatic)
        .find_map(|path| install_root(&path, &is_dir).map(Path::to_path_buf))
}

fn install_root<'a>(path: &'a Path, is_dir: &impl Fn(&Path) -> bool) -> Option<&'a Path> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let game_dir = if path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("sqpack"))
    {
        path.parent()
    } else {
        Some(path)
    };
    let root_from_game = game_dir
        .filter(|game| {
            game.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("game"))
        })
        .and_then(Path::parent);
    [Some(path), root_from_game]
        .into_iter()
        .flatten()
        .find(|root| is_dir(&root.join(SQPACK_DIR)))
}

pub(super) fn normalize(path: &Path) -> PathBuf {
    install_root(path, &Path::is_dir)
        .unwrap_or(path)
        .to_path_buf()
}

fn configured_path(config: &Path, parse: fn(&str) -> Option<String>) -> Option<PathBuf> {
    let text = fs::read_to_string(config).ok()?;
    let root = parse(text.trim_start_matches('\u{feff}'))?;
    (!root.trim().is_empty()).then_some(config.parent()?.join(root))
}

fn json_root(text: &str) -> Option<String> {
    let mut remaining = text.trim_start().strip_prefix('{')?;
    let mut depth = 1;
    let mut is_key = true;
    let mut remembered_root = None;
    while let Some(ch) = remaining.trim_start().chars().next() {
        remaining = remaining.trim_start();
        if ch == '"' {
            let (value, rest) = quoted_string(remaining)?;
            if depth == 1 && is_key && matches!(value.as_str(), "ffxiv_root" | "FfxivRoot") {
                let candidate = quoted_string(rest.trim_start().strip_prefix(':')?.trim_start())
                    .map(|(value, _)| value);
                if value == "ffxiv_root" {
                    return candidate.or(remembered_root);
                }
                // Windows PowerShell launchers also emit the FfxivRoot spelling.
                remembered_root = candidate;
            }
            remaining = rest;
        } else {
            remaining = &remaining[ch.len_utf8()..];
            match ch {
                '{' | '[' => depth += 1,
                '}' | ']' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return remembered_root;
            }
        }
        is_key = ch == ',';
    }
    None
}

fn toml_root(text: &str) -> Option<String> {
    for line in text.lines().map(str::trim) {
        // Launcher config uses a top-level key.
        if line.starts_with('[') {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "ffxiv_root" {
            let value = value.trim_start();
            let (root, suffix) = if let Some(literal) = value.strip_prefix('\'') {
                let (root, suffix) = literal.split_once('\'')?;
                (root.to_owned(), suffix)
            } else {
                quoted_string(value)?
            };
            let suffix = suffix.trim();
            return (suffix.is_empty() || suffix.starts_with('#')).then_some(root);
        }
    }
    None
}

/// Read a double-quoted token, including the Windows path escapes used by JSON and VDF.
fn quoted_string(text: &str) -> Option<(String, &str)> {
    let mut remaining = text.strip_prefix('"')?;
    let mut value = String::new();
    while let Some(ch) = remaining.chars().next() {
        remaining = &remaining[ch.len_utf8()..];
        match ch {
            '"' => return Some((value, remaining)),
            '\\' => {
                let escape = remaining.as_bytes().first().copied()?;
                remaining = remaining.get(1..)?;
                value.push(match escape {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{8}',
                    b'f' => '\u{c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => unicode_escape(&mut remaining)?,
                    _ => return None,
                });
            }
            '\u{0}'..='\u{1f}' => return None,
            ch => value.push(ch),
        }
    }
    None
}

fn unicode_escape(remaining: &mut &str) -> Option<char> {
    let first = u16::from_str_radix(remaining.get(..4)?, 16).ok()?;
    *remaining = remaining.get(4..)?;
    if !(0xd800..=0xdbff).contains(&first) {
        return char::from_u32(u32::from(first));
    }
    let tail = remaining.strip_prefix("\\u")?;
    let second = u16::from_str_radix(tail.get(..4)?, 16).ok()?;
    *remaining = tail.get(4..)?;
    char::decode_utf16([first, second]).next()?.ok()
}

fn local_drives() -> impl Iterator<Item = PathBuf> {
    (b'C'..=b'Z').filter_map(|letter| {
        let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
        let drive_type = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        // DRIVE_REMOVABLE, DRIVE_FIXED and DRIVE_RAMDISK. Skip unavailable and mapped drives.
        matches!(drive_type, 2 | 3 | 6).then(|| OsString::from_wide(&root[..3]).into())
    })
}

fn drive_candidates(drive: PathBuf) -> impl Iterator<Item = PathBuf> {
    let steam = [
        drive.join("SteamLibrary"),
        drive.join("Program Files (x86)/Steam"),
        drive.join("Program Files/Steam"),
        drive.join("Steam"),
    ];
    ["", "Program Files (x86)", "Program Files", "Games"]
        .into_iter()
        .flat_map(move |parent| {
            let base = drive.join(parent);
            INSTALL_DIRS.iter().map(move |name| base.join(name))
        })
        .chain(steam.into_iter().flat_map(steam_candidates))
}

fn steam_candidates(steam: PathBuf) -> impl Iterator<Item = PathBuf> {
    let paths = fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
    let mut libraries = vec![steam];
    for line in paths.lines() {
        let Some((key, rest)) = quoted_string(line.trim_start()) else {
            continue;
        };
        if key == "path" || (!key.is_empty() && key.bytes().all(|ch| ch.is_ascii_digit())) {
            libraries.extend(quoted_string(rest.trim_start()).map(|(path, _)| PathBuf::from(path)));
        }
    }
    libraries
        .into_iter()
        .map(|library| library.join(STEAM_GAME))
}

fn registry_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let uninstall = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall");
            let mut key = HKEY::default();
            if unsafe { RegOpenKeyExW(hive, uninstall, None, KEY_READ | view, &mut key) }
                != ERROR_SUCCESS
            {
                continue;
            }
            for index in 0.. {
                let mut name = [0u16; 256];
                let mut len = name.len() as u32;
                let name_ptr = PWSTR(name.as_mut_ptr());
                if unsafe {
                    RegEnumKeyExW(key, index, Some(name_ptr), &mut len, None, None, None, None)
                } != ERROR_SUCCESS
                {
                    break;
                }
                let mut entry = HKEY::default();
                if unsafe {
                    RegOpenKeyExW(
                        key,
                        PCWSTR(name.as_ptr()),
                        None,
                        KEY_READ | view,
                        &mut entry,
                    )
                } != ERROR_SUCCESS
                {
                    continue;
                }
                let display = registry_string(entry, w!("DisplayName"));
                if display.is_some_and(|name| {
                    let name = name.to_string_lossy().to_ascii_lowercase();
                    name.contains("final fantasy xiv") || name.contains("最终幻想xiv")
                }) {
                    if let Some(path) = registry_string(entry, w!("InstallLocation")) {
                        candidates.push(PathBuf::from(path));
                    }
                }
                let _ = unsafe { RegCloseKey(entry) };
            }
            let _ = unsafe { RegCloseKey(key) };
        }
    }

    for (hive, value, view) in [
        (HKEY_CURRENT_USER, w!("SteamPath"), KEY_READ),
        (
            HKEY_LOCAL_MACHINE,
            w!("InstallPath"),
            KEY_READ | KEY_WOW64_32KEY,
        ),
    ] {
        let mut key = HKEY::default();
        if unsafe { RegOpenKeyExW(hive, w!("Software\\Valve\\Steam"), None, view, &mut key) }
            == ERROR_SUCCESS
        {
            if let Some(steam) = registry_string(key, value) {
                candidates.extend(steam_candidates(PathBuf::from(steam)));
            }
            let _ = unsafe { RegCloseKey(key) };
        }
    }
    candidates
}

fn registry_string(key: HKEY, value: PCWSTR) -> Option<OsString> {
    let mut bytes = 0;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    if unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            value,
            flags,
            None,
            None,
            Some(&mut bytes),
        )
    } != ERROR_SUCCESS
        || bytes == 0
    {
        return None;
    }
    let mut data = vec![0u16; (bytes as usize).div_ceil(2)];
    let result = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            value,
            flags,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if result != ERROR_SUCCESS {
        return None;
    }
    let len = data.iter().position(|&ch| ch == 0).unwrap_or(data.len());
    (len > 0).then(|| OsString::from_wide(&data[..len]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_env_then_json_then_toml_then_drive() {
        let drive = PathBuf::from("R:/");
        let local = drive.join("Program Files (x86)/上海数龙科技有限公司/最终幻想XIV");
        let env = PathBuf::from("E:/FFXIV");
        let json = PathBuf::from("F:/FFXIV");
        let toml = PathBuf::from("G:/FFXIV");
        let choose = |valid: &[&Path]| {
            select_install(
                Some(env.join("GAME").as_os_str()),
                || json_root(r#"{"ffxiv_root":"F:/FFXIV/game/sqpack"}"#).map(PathBuf::from),
                || toml_root("ffxiv_root = 'G:/FFXIV'").map(PathBuf::from),
                drive_candidates(drive.clone()),
                |path| valid.iter().any(|root| path == root.join(SQPACK_DIR)),
            )
        };
        assert_eq!(choose(&[&env, &json, &toml, &local]), Some(env.clone()));
        assert_eq!(choose(&[&json, &toml, &local]), Some(json.clone()));
        assert_eq!(choose(&[&toml, &local]), Some(toml.clone()));
        assert_eq!(choose(&[&local]), Some(local.clone()));
        assert_eq!(choose(&[]), None);
    }

    #[test]
    fn launcher_config_decodes_chinese_windows_paths() {
        assert_eq!(
            json_root(
                r#"{"nested":{"ffxiv_root":"ignored"},"ffxiv_root":"D:\\游戏\\\u6700\u7ec8\ud83c\udfae"}"#
            ),
            Some(r"D:\游戏\最终🎮".into())
        );
        assert_eq!(
            toml_root(r#"ffxiv_root = 'E:\Games\FFXIV#CN' # launcher selection"#),
            Some(r"E:\Games\FFXIV#CN".into())
        );
        assert_eq!(json_root(r#"{"ffxiv_root":null}"#), None);
        assert_eq!(
            json_root(r#"{"EldenRingExe":"C:\\Games\\eldenring.exe","FfxivRoot":"D:/FFXIV"}"#),
            Some("D:/FFXIV".into())
        );
        assert_eq!(
            json_root(r#"{"FfxivRoot":"D:/old","ffxiv_root":"E:/new"}"#),
            Some("E:/new".into())
        );
        assert_eq!(toml_root("[other]\nffxiv_root = 'E:/FFXIV'"), None);
    }
}
