//! HKM Audio System — Tauri 2 desktop shell.
//!
//! Architecture (v1.5 — native audio engine):
//! - The web console (Next.js, `src/`) runs on a local HTTP server managed by
//!   [`server::ManagedServer`] and is displayed in the main webview window.
//! - **All audio runs in Rust** (`engine` module): WASAPI capture threads →
//!   rtrb rings → the DSP graph on the primary render thread → WASAPI render
//!   (primary + aux zone sinks + OBS stream bus). The webview is a PURE
//!   control surface — it swaps `EngineConfig` snapshots in over
//!   `engine_apply_config` and polls `engine_get_meters`/`engine_get_telemetry`.
//!   No audio byte ever crosses the IPC boundary.
//! - The frontend detects the shell via `window.__TAURI__.core.invoke`
//!   (`withGlobalTauri: true`) and unlocks the native engine, per-app process
//!   loopback, APO management and the native state API bridge.

mod apo;
pub mod engine;
mod http_api;
mod server;
mod sys_cmds;
#[allow(dead_code)] // legacy v1.4 capture/raw-output engines retained as reference; the IPC audio bridge is unwired
mod win_audio;
mod win_sessions;

use engine::params::EngineConfig;
use serde::Serialize;
use tauri::{
    webview::{PermissionKind, PermissionResponse},
    AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder,
};

/// Shared runtime state managed on the Tauri app.
pub struct DesktopState {
    pub http: reqwest::Client,
    pub engine: std::sync::Arc<engine::NativeEngine>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopAudioStatus {
    supported: bool,
    os_build: u32,
    apo_active: bool,
    active_streams: Vec<String>,
    /// Live native output stream status: None = off, "shared …" / "exclusive …"
    /// = running, "…-error: …" = last failure (v2 per-jack engine).
    raw_output_mode: Option<String>,
    reason: Option<String>,
}

/// Physical jack metadata for a render endpoint, read through the Windows
/// Device Topology API (IKsJackDescription). Contract:
/// `src/hkm/utils/nativeDesktopAudio.ts` → `DesktopJackDescription`.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopJackDescription {
    /// MMDevice endpoint ID (registry key name under MMDevices\Audio\Render).
    pub endpoint_id: String,
    /// Endpoint friendly name, e.g. "Speakers (Realtek(R) Audio)".
    pub friendly_name: String,
    /// Jack index within the endpoint's IKsJackDescription.
    pub jack_index: u32,
    /// Silkscreen colour, 0x00RRGGBB (0 = unknown).
    pub color_rgb: u32,
    /// First WAVEFORMATEXTENSIBLE channel position this jack feeds (-1 unknown).
    pub channel: i32,
    /// Original KSJACK_DESCRIPTION ChannelMapping speaker-position bitmask.
    pub channel_mask: u32,
    /// Number of channel positions in channel_mask.
    pub channel_count: u32,
    /// Whether a plug is physically detected in the jack.
    pub is_connected: bool,
    /// Connector type hint (e.g. "analog-jack-3.5mm", "optical", "hdmi").
    pub connector_type: String,
    /// Chassis location hint (e.g. "rear", "front").
    pub location: String,
}

// ---------------------------------------------------------------------------
// Commands (contract: src/hkm/utils/nativeDesktopAudio.ts & appApi.ts)
// ---------------------------------------------------------------------------

#[tauri::command]
async fn desktop_api_request(
    state: tauri::State<'_, DesktopState>,
    server: tauri::State<'_, server::ManagedServer>,
    method: String,
    path: String,
    body: Option<serde_json::Value>,
) -> Result<http_api::DesktopApiResponse, String> {
    let base = server
        .base_url()
        .ok_or_else(|| "Console server is not running.".to_string())?;
    http_api::dispatch(&state.http, &base, method, path, body).await
}

#[tauri::command]
fn desktop_audio_status(state: tauri::State<'_, DesktopState>) -> DesktopAudioStatus {
    #[cfg(windows)]
    {
        let engine = state.engine.status();
        DesktopAudioStatus {
            supported: true,
            os_build: os_build_number(),
            apo_active: apo::get_apo_status().apo_registered_any,
            active_streams: engine.captures,
            raw_output_mode: Some(format!(
                "{} {}ch {}",
                engine.render_mode.as_deref().unwrap_or("off"),
                engine.render_channels,
                engine.sample_rate
            )),
            reason: engine.last_error,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = state;
        DesktopAudioStatus {
            supported: false,
            os_build: 0,
            apo_active: false,
            active_streams: Vec::new(),
            raw_output_mode: None,
            reason: Some("Desktop audio engine requires Windows.".to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Native engine commands (pure control plane — no audio bytes over IPC)
// All hardware/COM commands run on `spawn_blocking` + `catch_unwind` so they
// NEVER freeze the WebView2 GUI thread, NEVER poison the GUI STA apartment,
// and NEVER crash the desktop process!
// ---------------------------------------------------------------------------

#[tauri::command]
async fn engine_list_devices() -> Vec<engine::params::EngineDeviceInfo> {
    tauri::async_runtime::spawn_blocking(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(engine::io::enumerate_devices))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn engine_start(
    state: tauri::State<'_, DesktopState>,
    config: EngineConfig,
) -> Result<engine::params::EngineStatus, String> {
    let eng = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eng.start(config))) {
            Ok(res) => res,
            Err(_) => Err("Internal audio engine fault recovered cleanly; please retry.".into()),
        }
    })
    .await
    .map_err(|e| format!("Audio worker join error: {e}"))?
}

#[tauri::command]
async fn engine_stop(
    state: tauri::State<'_, DesktopState>,
) -> Result<engine::params::EngineStatus, String> {
    let eng = state.engine.clone();
    let fallback = eng.status();
    let st = tauri::async_runtime::spawn_blocking(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eng.stop())).unwrap_or(fallback)
    })
    .await
    .unwrap_or_default();
    Ok(st)
}

#[tauri::command]
async fn engine_apply_config(
    state: tauri::State<'_, DesktopState>,
    config: EngineConfig,
) -> Result<engine::params::EngineStatus, String> {
    let eng = state.engine.clone();
    let fallback = eng.status();
    let st = tauri::async_runtime::spawn_blocking(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eng.apply_config(config)))
            .unwrap_or_else(|_| {
                let mut st = fallback;
                st.last_error =
                    Some("Recovered from transient audio route fault during config update.".into());
                st
            })
    })
    .await
    .unwrap_or_default();
    Ok(st)
}

#[tauri::command]
fn engine_get_status(state: tauri::State<'_, DesktopState>) -> engine::params::EngineStatus {
    state.engine.status()
}

#[tauri::command]
fn engine_get_meters(state: tauri::State<'_, DesktopState>) -> engine::FastMeters {
    state.engine.fast_meters()
}

#[tauri::command]
fn engine_get_telemetry(
    state: tauri::State<'_, DesktopState>,
) -> engine::analyzer::SignalTelemetry {
    state.engine.telemetry()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpectrumPayload {
    frequencies: Vec<f32>,
    pre_db: Vec<f32>,
    post_db: Vec<f32>,
}

#[tauri::command]
fn engine_get_spectrum(state: tauri::State<'_, DesktopState>) -> SpectrumPayload {
    let (frequencies, pre_db, post_db) = state.engine.spectrum();
    SpectrumPayload {
        frequencies,
        pre_db,
        post_db,
    }
}

#[tauri::command]
async fn engine_restart(
    state: tauri::State<'_, DesktopState>,
) -> Result<engine::params::EngineStatus, String> {
    let eng = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eng.restart())) {
            Ok(res) => res,
            Err(_) => Err("Recovered from internal fault during audio engine restart.".into()),
        }
    })
    .await
    .map_err(|e| format!("Audio restart worker join error: {e}"))?
}

#[tauri::command]
async fn list_desktop_audio_sessions() -> Vec<win_sessions::DesktopAudioSession> {
    tauri::async_runtime::spawn_blocking(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(win_sessions::list_sessions))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn set_desktop_audio_source_isolation(
    enabled: bool,
) -> win_sessions::DesktopSourceIsolationStatus {
    tauri::async_runtime::spawn_blocking(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            win_sessions::isolation_singleton().set_isolation(enabled)
        }))
        .unwrap_or(win_sessions::DesktopSourceIsolationStatus {
            enabled: false,
            muted_sessions: 0,
            skipped_sessions: 0,
            message: Some("Recovered from transient audio session fault.".into()),
        })
    })
    .await
    .unwrap_or(win_sessions::DesktopSourceIsolationStatus {
        enabled: false,
        muted_sessions: 0,
        skipped_sessions: 0,
        message: Some("Audio session worker interrupted.".into()),
    })
}

#[tauri::command]
fn get_apo_status() -> apo::ApoSystemStatus {
    apo::get_apo_status()
}

#[tauri::command]
fn set_apo_dry_suppression(enabled: bool, endpoint_id: Option<String>) -> bool {
    apo::set_apo_dry_suppression(enabled, endpoint_id)
}

#[tauri::command]
fn install_system_apo(endpoint_id: String) -> Result<String, String> {
    apo::install_system_apo(&endpoint_id)
}

#[tauri::command]
fn uninstall_system_apo(endpoint_id: String) -> Result<String, String> {
    apo::uninstall_system_apo(&endpoint_id)
}

#[tauri::command]
async fn list_jack_descriptions() -> Vec<DesktopJackDescription> {
    tauri::async_runtime::spawn_blocking(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            win_audio::list_jack_descriptions,
        ))
        .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
fn open_windows_sound_settings(page: String) -> bool {
    sys_cmds::open_windows_sound_settings(&page)
}

#[tauri::command]
fn system_cpu_usage() -> Option<f64> {
    sys_cmds::system_cpu_usage()
}

#[tauri::command]
fn prepare_for_update(app: AppHandle) {
    // Cleanly stop the native engine before the NSIS passive updater launches
    // so no audio stream or device handle remains locked during in-place update.
    if let Some(state) = app.try_state::<DesktopState>() {
        state.engine.stop();
    }
    let _ = win_sessions::isolation_singleton().set_isolation(false);
}

#[tauri::command]
fn finish_update_and_exit(app: AppHandle) {
    // Shut down the embedded server and exit the old shell immediately so the
    // Windows NSIS `/P /R` updater can overwrite hkm-audio-system.exe without
    // file-lock contention and relaunch the new version cleanly.
    shutdown_everything(&app);
    app.exit(0);
}

#[tauri::command]
fn restart_app(app: AppHandle) {
    shutdown_everything(&app);
    app.restart();
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn os_build_number() -> u32 {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|key| key.get_value::<String, _>("CurrentBuildNumber"))
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

#[cfg(not(windows))]
fn os_build_number() -> u32 {
    0
}

/// Native fatal-error dialog so startup failures are never silent.
fn fatal_message(app: &AppHandle, message: &str) {
    eprintln!("[hkm-audio] fatal: {}", message);
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{
            MB_ICONERROR, MB_OK, MessageBoxW,
        };
        let text: Vec<u16> = format!("{}\0", message).encode_utf16().collect();
        let caption: Vec<u16> = "HKM Audio System\0".encode_utf16().collect();
        unsafe {
            MessageBoxW(
                None,
                PCWSTR(text.as_ptr()),
                PCWSTR(caption.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    let _ = app;
}

// ---------------------------------------------------------------------------
// Crash recorder — a native panic used to abort the process silently (the
// window simply vanished mid-service). The hook below still runs before the
// abort: it appends the panic payload to a crash log next to the state store
// and shows a native dialog so the operator knows what happened and where the
// evidence lives. The next launch surfaces the crash log (frontend support log
// complements this with the webview-side story).
// ---------------------------------------------------------------------------

fn crash_log_path() -> std::path::PathBuf {
    // Prefer the per-user local app data dir (same neighbourhood as the
    // Tauri app-data dir) so the file survives reinstalls; temp as fallback.
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let dir = std::path::PathBuf::from(local).join("HKM.Audio.System");
            let _ = std::fs::create_dir_all(&dir);
            return dir.join("hkm-crash.log");
        }
    }
    std::env::temp_dir().join("hkm-audio-system-crash.log")
}

#[cfg(windows)]
fn install_native_seh_logger() {
    #[repr(C)]
    struct ExceptionRecord {
        exception_code: u32,
        exception_flags: u32,
        exception_record: *const ExceptionRecord,
        exception_address: *const std::ffi::c_void,
        number_parameters: u32,
    }

    #[repr(C)]
    struct ExceptionPointers {
        exception_record: *const ExceptionRecord,
        context_record: *const std::ffi::c_void,
    }

    type FilterFn = unsafe extern "system" fn(*const ExceptionPointers) -> i32;

    extern "system" {
        fn SetUnhandledExceptionFilter(filter: FilterFn) -> *const std::ffi::c_void;
    }

    unsafe extern "system" fn seh_handler(ptrs: *const ExceptionPointers) -> i32 {
        const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
        let (code, addr) = if !ptrs.is_null() {
            let rec = (*ptrs).exception_record;
            if !rec.is_null() {
                ((*rec).exception_code, (*rec).exception_address as usize)
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };
        let report = format!(
            "---- native SEH exception {} ----\ncode: 0x{:08X}\naddress: 0x{:016X}\n\n",
            chrono_local_timestamp(),
            code,
            addr
        );
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(crash_log_path())
        {
            use std::io::Write;
            let _ = file.write_all(report.as_bytes());
            let _ = file.flush();
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    // SAFETY: `seh_handler` has exact Win32 `LPTOP_LEVEL_EXCEPTION_FILTER` ABI,
    // validates all pointers for null, and only writes diagnostic crash evidence.
    unsafe {
        let _ = SetUnhandledExceptionFilter(seh_handler);
    }
}

fn install_crash_hook() {
    #[cfg(windows)]
    install_native_seh_logger();

    std::panic::set_hook(Box::new(|info| {
        let timestamp = chrono_local_timestamp();
        eprintln!("[hkm-audio] panic: {}", info);
        let report = format!(
            "---- crash {} ----\npanic: {}\nlocation: {}\n\n",
            timestamp,
            info,
            info.location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".into())
        );
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(crash_log_path())
        {
            use std::io::Write;
            let _ = file.write_all(report.as_bytes());
        }
        #[cfg(windows)]
        {
            use windows::core::PCWSTR;
            use windows::Win32::UI::WindowsAndMessaging::{
                MB_ICONERROR, MB_OK, MessageBoxW,
            };
            let message = format!(
                "HKM Audio System crashed (native panic)\n\n{}\n\nTime: {}\n\nA full report was written to:\n{}",
                info,
                timestamp,
                crash_log_path().display()
            );
            let text: Vec<u16> = format!("{}\0", message).encode_utf16().collect();
            let caption: Vec<u16> = "HKM Audio System — Crash Report\0".encode_utf16().collect();
            unsafe {
                MessageBoxW(
                    None,
                    PCWSTR(text.as_ptr()),
                    PCWSTR(caption.as_ptr()),
                    MB_OK | MB_ICONERROR,
                );
            }
        }
    }));
}

/// Local-time timestamp without pulling a chrono dependency (the build stays
/// dependency-free; seconds precision is plenty for a crash/boot log).
pub(crate) fn chrono_local_timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Days since epoch -> civil date (Howard Hinnant's algorithm).
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        y, mo, d, h, m, s
    )
}

fn shutdown_everything(app: &AppHandle) {
    win_audio::set_system_awake(false);
    if let Some(state) = app.try_state::<DesktopState>() {
        state.engine.stop();
    }
    let _ = win_sessions::isolation_singleton().set_isolation(false);
    if let Some(server) = app.try_state::<server::ManagedServer>() {
        server.shutdown();
    }
}

// ---------------------------------------------------------------------------
// App entry
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // First thing: native panics must leave evidence (crash log + dialog),
    // not silently abort the process mid-service.
    install_crash_hook();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .on_permission_request(|_webview, kind| match kind {
            PermissionKind::Microphone => PermissionResponse::Allow,
            _ => PermissionResponse::Default,
        })
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .manage(server::ManagedServer::default())
        .setup(|app| {
            // Prevent Windows Modern Standby from sleeping the audio engine mid-service
            win_audio::set_system_awake(true);
            // Run on a dedicated worker thread so COM MTA initialization never
            // poisons the main GUI thread's STA apartment required by tao/OleInitialize.
            std::thread::spawn(|| {
                win_sessions::ensure_self_sessions_unmuted();
            });
            let http = reqwest::Client::new();
            let state = DesktopState {
                http,
                engine: engine::NativeEngine::new(),
            };
            app.manage(state);

            let handle = app.handle().clone();
            let base = match tauri::async_runtime::block_on(server::ensure_server(&handle)) {
                Ok(base) => base,
                Err(err) => {
                    fatal_message(
                        &handle,
                        &format!("The HKM console server could not start.\n\n{}", err),
                    );
                    return Err(Box::new(std::io::Error::other(err)));
                }
            };

            let url: tauri::Url = base
                .parse()
                .map_err(|err| format!("Invalid server URL '{}': {}", base, err))?;
            // min_inner_size(960, 600) ensures 100% compatibility on 1366x768 and 1024x768 PCs.
            // Disable Chromium/WebView2 background throttling & window-occlusion sleep so minimizing
            // HKM behind ProPresenter/OBS during a live church service NEVER stalls or drops audio!
            if let Err(e) = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("HKM Audio System — Church Audio Console")
                .inner_size(1440.0, 860.0)
                .min_inner_size(960.0, 600.0)
                .resizable(true)
                .additional_browser_args(
                    "--disable-background-timer-throttling --disable-renderer-backgrounding --disable-backgrounding-occluded-windows --autoplay-policy=no-user-gesture-required",
                )
                .center()
                .build()
            {
                let msg = format!("Failed to create the main window: {}", e);
                fatal_message(&handle, &msg);
                return Err(Box::new(std::io::Error::other(msg)));
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            desktop_api_request,
            desktop_audio_status,
            engine_list_devices,
            engine_start,
            engine_stop,
            engine_apply_config,
            engine_get_status,
            engine_get_meters,
            engine_get_telemetry,
            engine_get_spectrum,
            engine_restart,
            list_desktop_audio_sessions,
            set_desktop_audio_source_isolation,
            get_apo_status,
            set_apo_dry_suppression,
            install_system_apo,
            uninstall_system_apo,
            list_jack_descriptions,
            open_windows_sound_settings,
            system_cpu_usage,
            prepare_for_update,
            finish_update_and_exit,
            restart_app,
        ]);

    let app = builder
        .build(tauri::generate_context!())
        .expect("error while building the HKM Audio System desktop application");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            shutdown_everything(app_handle);
        }
    });
}
