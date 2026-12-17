//! Thin unified DLL entrypoint (`sam_runtime.dll`) for `ERA-FFXIV`.
//!
//! Responsibilities:
//! 1. `DllMain` with `catch_unwind` safety guard.
//! 2. Elden Ring 1.16 `eldenring.exe` SHA-256 integrity gate before installing any hook.
//! 3. Install shared `er-ffxiv-core` cold-path D3D12 depth hooks (3/4) & input hooks.
//! 4. Construct `er_ffxiv_core::overlay::HostOverlay` with registered `JobPlugin`s (`SamuraiPlugin`)
//!    and attach via upstream `hudhook`.
//!
//! Re-exports `avfx` and `ffxiv_assets` from `er_ffxiv_core` for backward compatibility with
//! `examples/extract_ffxiv_pap.rs` and `examples/w04a_audit.rs`.

pub use er_ffxiv_core::{avfx, ffxiv_assets};

use std::ffi::c_void;
use std::panic;

use er_ffxiv_core::{d3d12_hooks, input_hooks, integrity, logging, overlay};
use hudhook::hooks::dx12::ImguiDx12Hooks;
use hudhook::Hudhook;
use job_redmage::RedMagePlugin;
use job_samurai::SamuraiPlugin;
use job_darkknight::DarkKnightPlugin;
use job_scholar::{ScholarAnimationAssets, ScholarPlugin};
use windows::core::BOOL;
use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};

fn registered_jobs() -> Vec<Box<dyn er_ffxiv_core::plugin::JobPlugin>> {
    vec![
        Box::new(SamuraiPlugin::new()),
        Box::new(RedMagePlugin::new()),
        Box::new(ScholarPlugin::with_animation_assets(ScholarAnimationAssets::W12b)),
        Box::new(DarkKnightPlugin::default()),
    ]
}

fn bootstrap_runtime(hmodule_raw: usize) {
    logging::init();
    logging::log_info("sam_runtime bootstrap started (Samurai + Red Mage + Scholar + Dark Knight)");

    let (exe_path, sha256) = match integrity::verify_current_process_exe() {
        Ok(res) => res,
        Err(e) => {
            logging::log_error(&format!(
                "INTEGRITY GATE FAILED: {e}. Refusing to install any hooks."
            ));
            return;
        }
    };

    logging::log_info(&format!(
        "INTEGRITY GATE PASSED: {} (sha256={sha256})",
        exe_path.display()
    ));

    // Install our 3 custom cold-path D3D12 hooks BEFORE hudhook applies Present hooks
    // so CreateDepthStencilView catches depth resources as early as possible.
    if let Err(e) = d3d12_hooks::install_d3d12_hooks() {
        logging::log_error(&format!(
            "Failed to install custom D3D12 depth hooks (continuing with overlay only): {e}"
        ));
    }

    let hmodule = HINSTANCE(hmodule_raw as *mut c_void);

    // Install approved input-layer hooks (SetCursorPos + DirectInput8 mouse) for MMO mode.
    // Separate from D3D12 hooks (D3D12 stays strictly at 3 <= 4).
    if let Err(e) = input_hooks::install_input_hooks(hmodule) {
        logging::log_error(&format!(
            "Failed to install input-layer hooks (continuing with WndProc filter only): {e}"
        ));
    }

    let overlay = overlay::HostOverlay::new(sha256, registered_jobs());

    match Hudhook::builder()
        .with::<ImguiDx12Hooks>(overlay)
        .with_hmodule(hmodule)
        .build()
        .apply()
    {
        Ok(()) => logging::log_info("hudhook ImguiDx12Hooks applied successfully"),
        Err(e) => {
            logging::log_error(&format!("Failed to apply hudhook ImguiDx12Hooks: {e:?}"));
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hmodule: HINSTANCE,
    reason: u32,
    reserved: *mut c_void,
) -> BOOL {
    let res = panic::catch_unwind(|| {
        if reason == DLL_PROCESS_ATTACH {
            let hmodule_raw = hmodule.0 as usize;
            logging::set_module_handle(hmodule_raw);
            let _ = std::thread::Builder::new()
                .name("sam-runtime-init".to_string())
                .spawn(move || {
                    let _ = panic::catch_unwind(|| {
                        bootstrap_runtime(hmodule_raw);
                    });
                });
        } else if reason == DLL_PROCESS_DETACH {
            if reserved.is_null() {
                er_ffxiv_core::anim_bridge::restore_scholar_seal_sfx_on_detach();
                er_ffxiv_core::anim_bridge::restore_greatsword_on_detach();
            }
            er_ffxiv_core::combat::dummy::clear_test_spirit_on_detach();
            er_ffxiv_core::audio::bgm_director::restore_native_music_on_detach();
        }
        BOOL(1)
    });
    res.unwrap_or(BOOL(1))
}

#[cfg(test)]
mod tests;
