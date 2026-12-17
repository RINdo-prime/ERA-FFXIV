use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;

struct FileLogger {
    file: Mutex<std::fs::File>,
    path: PathBuf,
}

static LOGGER: OnceLock<FileLogger> = OnceLock::new();
static MODULE_HANDLE: AtomicUsize = AtomicUsize::new(0);

/// Called by the DLL entry point before starting the bootstrap thread.
pub fn set_module_handle(handle: usize) {
    MODULE_HANDLE.store(handle, Ordering::Release);
}

pub(crate) fn module_path() -> Option<PathBuf> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;

    let handle = MODULE_HANDLE.load(Ordering::Acquire);
    if handle == 0 {
        return None;
    }
    let module = HMODULE(handle as *mut std::ffi::c_void);
    module_file_name(|buffer| unsafe { GetModuleFileNameW(Some(module), buffer) })
}

fn module_file_name(mut read: impl FnMut(&mut [u16]) -> u32) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    let mut buffer = vec![0u16; 256];
    loop {
        let len = read(&mut buffer) as usize;
        if len == 0 {
            return None;
        }
        if len < buffer.len() {
            return Some(std::ffi::OsString::from_wide(&buffer[..len]).into());
        }
        if buffer.len() == 32_768 {
            return None;
        }
        buffer.resize(buffer.len() * 2, 0);
    }
}

/// Pure path resolver supporting both dev layout (`<repo>/target/<profile>/sam_runtime.dll` -> `<repo>/logs/`)
/// and standalone release layout (`<release_dir>/sam_runtime.dll` -> `<release_dir>/logs/`).
pub(crate) fn resolve_log_dir_for_dll(dll_path: &Path, env_log_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = env_log_dir {
        if !dir.as_os_str().is_empty() {
            return Some(dir.to_path_buf());
        }
    }
    let dll_dir = dll_path.parent()?;
    // Dev Cargo layout: <repo>/target/(release|debug)/sam_runtime.dll
    if let Some(target_dir) = dll_dir.parent() {
        let is_cargo_target = target_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("target"));
        if is_cargo_target {
            if let Some(repo_root) = target_dir.parent() {
                return Some(repo_root.join("logs"));
            }
        }
    }
    // Standalone release layout: <release_dir>/sam_runtime.dll
    Some(dll_dir.join("logs"))
}

fn resolve_log_path() -> PathBuf {
    let env_dir = std::env::var_os("ERA_SAM_LOG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    if let Some(dll_path) = module_path() {
        if let Some(log_dir) = resolve_log_dir_for_dll(&dll_path, env_dir.as_deref()) {
            if fs::create_dir_all(&log_dir).is_ok() {
                return log_dir.join("sam_runtime.log");
            }
        }
    } else if let Some(log_dir) = env_dir {
        if fs::create_dir_all(&log_dir).is_ok() {
            return log_dir.join("sam_runtime.log");
        }
    }
    std::env::temp_dir().join("sam_runtime.log")
}

pub fn init() -> Option<PathBuf> {
    if let Some(logger) = LOGGER.get() {
        return Some(logger.path.clone());
    }
    let path = resolve_log_path();
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)
        .ok()?;
    let _ = LOGGER.set(FileLogger {
        file: Mutex::new(file),
        path: path.clone(),
    });
    log_info(&format!("sam_runtime logger initialized at {}", path.display()));
    Some(path)
}

pub fn log_path() -> Option<PathBuf> {
    LOGGER.get().map(|l| l.path.clone())
}

/// Resolve the local gitignored directory for runtime logs & user preferences
/// (`<repo>/logs/` in dev layout, `<release_dir>/logs/` in standalone release, or `%TEMP%` fallback).
/// Never points inside the Elden Ring Steam installation directory.
pub fn config_dir() -> PathBuf {
    if let Some(p) = log_path() {
        if let Some(parent) = p.parent() {
            return parent.to_path_buf();
        }
    }
    resolve_log_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir)
}

fn write_line(level: &str, msg: &str) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Some(mut guard) = logger.file.try_lock() {
        let _ = writeln!(guard, "[{ts_ms}][{level}] {msg}");
        let _ = guard.flush();
    }
}

pub fn log_info(msg: &str) {
    write_line("INFO", msg);
}

pub fn log_warn(msg: &str) {
    write_line("WARN", msg);
}

pub fn log_error(msg: &str) {
    write_line("ERROR", msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_file_name_reads_a_long_unicode_path_after_truncation() {
        use std::os::windows::ffi::OsStrExt;

        let dll = std::env::temp_dir()
            .join("安装目录".repeat(40))
            .join("发布目录".repeat(40))
            .join("运行时/sam_runtime.dll");
        let wide: Vec<_> = dll.as_os_str().encode_wide().collect();
        assert!(wide.len() > 260);
        let path = module_file_name(|buffer| {
            let len = wide.len().min(buffer.len());
            buffer[..len].copy_from_slice(&wide[..len]);
            len as u32
        });
        assert_eq!(path, Some(dll));
        assert_eq!(module_file_name(|_| 0), None);
    }

    #[test]
    fn resolve_log_dir_handles_cargo_dev_release_and_env_override() {
        let temp = std::env::temp_dir();
        let repo = temp.join("repo");
        let dev_dll = repo.join("target/release/sam_runtime.dll");
        assert_eq!(
            resolve_log_dir_for_dll(&dev_dll, None),
            Some(repo.join("logs"))
        );

        let dist = temp.join("mod");
        let dist_dll = dist.join("sam_runtime.dll");
        assert_eq!(
            resolve_log_dir_for_dll(&dist_dll, None),
            Some(dist.join("logs"))
        );

        let custom = temp.join("custom-logs");
        assert_eq!(
            resolve_log_dir_for_dll(&dist_dll, Some(&custom)),
            Some(custom)
        );
    }
}
