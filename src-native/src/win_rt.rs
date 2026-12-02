//! Pure-Win32 real-time audio process hardening & source isolation for v2.0.
//!
//! Zero Tauri / Zero WebView2 dependencies:
//! - Disables Windows 11 EcoQoS (`ProcessPowerThrottling`) while audio is active
//! - Elevates process priority to `HIGH_PRIORITY_CLASS` (restored cleanly on stop)
//! - Locks `timeBeginPeriod(1)` ONLY while audio is running (released on stop for zero idle heat!)
//! - Provides Windows Audio Session source isolation for clean Desktop Audio processing

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

static HIGH_RES_TIMER_ACTIVE: AtomicBool = AtomicBool::new(false);
static POWER_REQ_HANDLE: Mutex<Option<isize>> = Mutex::new(None);

// ---------------------------------------------------------------------------
// Single-instance guard (prevents two consoles fighting over WASAPI devices!)
// ---------------------------------------------------------------------------

/// Acquires a per-user Windows named mutex. Returns `true` if this is the sole
/// running instance; if another HKM Audio System v2.0 instance is already open,
/// brings its window to the foreground and returns `false`.
pub fn acquire_single_instance_or_focus() -> bool {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
        };

        let name: Vec<u16> = "Local\\HKM_Audio_System_v2_SingleInstance\0"
            .encode_utf16()
            .collect();
        unsafe {
            // Intentionally leaked for process lifetime so OS releases it on exit.
            let _handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let title: Vec<u16> = "HKM Audio System v2.0 — Pure Native 64-Bit Console\0"
                    .encode_utf16()
                    .collect();
                if let Ok(hwnd) = FindWindowW(None, PCWSTR(title.as_ptr())) {
                    if !hwnd.is_invalid() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
                return false;
            }
        }
        true
    }
    #[cfg(not(windows))]
    {
        true
    }
}

// ---------------------------------------------------------------------------
// Crash / SEH logger (mirrors v1.4.2 resilience — never vanishes silently!)
// ---------------------------------------------------------------------------

fn crash_log_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let dir = PathBuf::from(local).join("HKM.Audio.System");
            let _ = std::fs::create_dir_all(&dir);
            return dir.join("hkm-crash.log");
        }
    }
    std::env::temp_dir().join("hkm-audio-system-crash.log")
}

pub fn install_crash_hook() {
    #[cfg(windows)]
    {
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
                "---- v2 native SEH exception ----\ncode: 0x{:08X}\naddress: 0x{:016X}\n\n",
                code, addr
            );
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(crash_log_path())
            {
                use std::io::Write;
                let _ = f.write_all(report.as_bytes());
                let _ = f.flush();
            }
            0 // EXCEPTION_CONTINUE_SEARCH
        }
        unsafe {
            let _ = SetUnhandledExceptionFilter(seh_handler);
        }
    }

    std::panic::set_hook(Box::new(|info| {
        eprintln!("[hkm-audio-v2] panic: {info}");
        let report = format!(
            "---- v2 panic ----\npanic: {info}\nlocation: {}\n\n",
            info.location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".into())
        );
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(crash_log_path())
        {
            use std::io::Write;
            let _ = f.write_all(report.as_bytes());
            let _ = f.flush();
        }
    }));
}

/// Hardens or restores the Windows process scheduling priority, EcoQoS power
/// throttling state, system awake state, and 1 ms kernel timer resolution.
pub fn set_realtime_audio_hardening(active: bool) {
    #[cfg(windows)]
    {
        use windows::Win32::System::Power::{
            SetThreadExecutionState, ES_AWAYMODE_REQUIRED, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
        };
        use windows::Win32::System::Threading::{
            GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
            NORMAL_PRIORITY_CLASS,
        };

        const PROCESS_POWER_THROTTLING: u32 = 4;
        const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
        const PROCESS_POWER_THROTTLING_EXECUTION_SPEED: u32 = 0x1;
        const PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 0x4;
        const POWER_REQUEST_SYSTEM_REQUIRED: i32 = 1;
        const POWER_REQUEST_EXECUTION_REQUIRED: i32 = 3;
        const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;
        const POWER_REQUEST_CONTEXT_SIMPLE_STRING: u32 = 0x1;

        #[repr(C)]
        struct ProcessPowerThrottlingState {
            version: u32,
            control_mask: u32,
            state_mask: u32,
        }

        #[repr(C)]
        struct ReasonContext {
            version: u32,
            flags: u32,
            simple_reason_string: *const u16,
        }

        #[link(name = "winmm")]
        extern "system" {
            fn timeBeginPeriod(u_period: u32) -> u32;
            fn timeEndPeriod(u_period: u32) -> u32;
        }

        extern "system" {
            fn SetProcessInformation(
                h_process: isize,
                process_information_class: u32,
                process_information: *const core::ffi::c_void,
                process_information_size: u32,
            ) -> i32;
            fn PowerCreateRequest(context: *const ReasonContext) -> isize;
            fn PowerSetRequest(power_request: isize, request_type: i32) -> i32;
            fn PowerClearRequest(power_request: isize, request_type: i32) -> i32;
            fn CloseHandle(h_object: isize) -> i32;
        }

        unsafe {
            let flags = if active {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_AWAYMODE_REQUIRED
            } else {
                ES_CONTINUOUS
            };
            let _ = SetThreadExecutionState(flags);

            // Pin / release Win32 Power Request so Windows 11 Modern Standby (S0ix) and
            // charger AC/Battery swaps NEVER down-clock audio worker cores.
            if let Ok(mut slot) = POWER_REQ_HANDLE.lock() {
                if active {
                    if slot.is_none() {
                        let reason: Vec<u16> = "HKM Pro Audio Real-Time DSP\0".encode_utf16().collect();
                        let ctx = ReasonContext {
                            version: POWER_REQUEST_CONTEXT_VERSION,
                            flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                            simple_reason_string: reason.as_ptr(),
                        };
                        let h = PowerCreateRequest(&ctx);
                        if h != 0 && h != -1 {
                            let _ = PowerSetRequest(h, POWER_REQUEST_SYSTEM_REQUIRED);
                            let _ = PowerSetRequest(h, POWER_REQUEST_EXECUTION_REQUIRED);
                            *slot = Some(h);
                        }
                    } else if let Some(h) = *slot {
                        let _ = PowerSetRequest(h, POWER_REQUEST_EXECUTION_REQUIRED);
                    }
                } else if let Some(h) = slot.take() {
                    let _ = PowerClearRequest(h, POWER_REQUEST_EXECUTION_REQUIRED);
                    let _ = PowerClearRequest(h, POWER_REQUEST_SYSTEM_REQUIRED);
                    let _ = CloseHandle(h);
                }
            }

            let proc = GetCurrentProcess();
            let mask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
            let throttle = ProcessPowerThrottlingState {
                version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                control_mask: if active { mask } else { 0 },
                state_mask: 0,
            };
            let _ = SetProcessInformation(
                proc.0 as isize,
                PROCESS_POWER_THROTTLING,
                (&throttle as *const ProcessPowerThrottlingState).cast(),
                core::mem::size_of::<ProcessPowerThrottlingState>() as u32,
            );

            if active {
                if SetPriorityClass(proc, HIGH_PRIORITY_CLASS).is_err() {
                    let _ = SetPriorityClass(proc, ABOVE_NORMAL_PRIORITY_CLASS);
                }
                if !HIGH_RES_TIMER_ACTIVE.swap(true, Ordering::AcqRel) {
                    let _ = timeBeginPeriod(1);
                }
            } else {
                let _ = SetPriorityClass(proc, NORMAL_PRIORITY_CLASS);
                if HIGH_RES_TIMER_ACTIVE.swap(false, Ordering::AcqRel) {
                    let _ = timeEndPeriod(1);
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = active;
    }
}

/// Returns current AC power line status (`0` = Battery, `1` = Plugged In / AC, `None` = unknown).
pub fn current_ac_line_status() -> Option<u8> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemPowerStatus {
            ac_line_status: u8,
            battery_flag: u8,
            battery_life_percent: u8,
            system_status_flag: u8,
            battery_life_time: u32,
            battery_full_life_time: u32,
        }
        extern "system" {
            fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
        }
        unsafe {
            let mut st = std::mem::zeroed::<SystemPowerStatus>();
            if GetSystemPowerStatus(&mut st) != 0 && st.ac_line_status <= 1 {
                return Some(st.ac_line_status);
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Drops the calling non-audio thread (`hkm-watchdog`, `hkm-v2-isolation`, `hkm-obs-ws`)
/// to `THREAD_PRIORITY_BELOW_NORMAL` (-1) so it never preempts MMCSS audio threads.
pub fn set_current_thread_below_normal() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Ensures UI thread stays at `THREAD_PRIORITY_NORMAL` (0) inside `HIGH_PRIORITY_CLASS`.
pub fn set_current_thread_normal() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL);
    }
}

/// Read current process working-set RAM in megabytes (zero external crates!).
pub fn current_process_ram_mb() -> f32 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct ProcessMemoryCounters {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }

        #[link(name = "psapi")]
        extern "system" {
            fn GetProcessMemoryInfo(
                process: isize,
                ppsmem_counters: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }

        use windows::Win32::System::Threading::GetCurrentProcess;
        unsafe {
            let mut pmc = std::mem::zeroed::<ProcessMemoryCounters>();
            pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
            let proc = GetCurrentProcess();
            if GetProcessMemoryInfo(proc.0 as isize, &mut pmc, pmc.cb) != 0 {
                return pmc.working_set_size as f32 / (1024.0 * 1024.0);
            }
        }
        0.0
    }
    #[cfg(not(windows))]
    {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Desktop Source Isolation (mutes other app sessions so ProcessLoopback has
// zero double-audio comb filtering, then restores them cleanly on stop!)
// ---------------------------------------------------------------------------

struct IsolationWatcher {
    stop: Arc<(Mutex<bool>, Condvar)>,
    join: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub struct SourceIsolation {
    enabled: AtomicBool,
    muted_system_sounds: AtomicBool,
    healed_virtual_cables: AtomicBool,
    muted_pids: Mutex<HashSet<u32>>,
    watcher: Mutex<Option<IsolationWatcher>>,
}

static ISOLATION: OnceLock<SourceIsolation> = OnceLock::new();

pub fn isolation() -> &'static SourceIsolation {
    ISOLATION.get_or_init(SourceIsolation::default)
}

impl SourceIsolation {
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, enable: bool) -> u32 {
        if enable {
            self.healed_virtual_cables.store(false, Ordering::Release);
            let count = isolate_other_sessions(self, None);
            self.enabled.store(true, Ordering::Relaxed);
            self.spawn_watcher();
            count
        } else {
            self.enabled.store(false, Ordering::Relaxed);
            self.stop_watcher();
            restore_isolated_sessions(self)
        }
    }

    fn spawn_watcher(&self) {
        if let Ok(mut slot) = self.watcher.lock() {
            if slot.is_some() {
                return;
            }
            let stop = Arc::new((Mutex::new(false), Condvar::new()));
            let stop2 = stop.clone();
            let join = std::thread::Builder::new()
                .name("hkm-v2-isolation".into())
                .spawn(move || {
                    set_current_thread_below_normal();
                    #[cfg(windows)]
                    let cached_enum = create_mta_enumerator();
                    #[cfg(not(windows))]
                    let cached_enum: Option<()> = None;

                    let (lock, cvar) = &*stop2;
                    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while !*g {
                        let (ng, _) = cvar
                            .wait_timeout(g, Duration::from_millis(1500))
                            .unwrap_or_else(|e| e.into_inner());
                        g = ng;
                        if *g {
                            break;
                        }
                        drop(g);
                        let iso = isolation();
                        if iso.is_enabled() {
                            let _ = isolate_other_sessions(iso, cached_enum.as_ref());
                        }
                        g = lock.lock().unwrap_or_else(|e| e.into_inner());
                    }
                })
                .ok();
            *slot = Some(IsolationWatcher { stop, join });
        }
    }

    fn stop_watcher(&self) {
        if let Ok(mut slot) = self.watcher.lock() {
            if let Some(mut w) = slot.take() {
                let (lock, cvar) = &*w.stop;
                if let Ok(mut stopped) = lock.lock() {
                    *stopped = true;
                }
                cvar.notify_all();
                if let Some(j) = w.join.take() {
                    let _ = j.join();
                }
            }
        }
    }
}

#[cfg(windows)]
fn virtual_cable_endpoint_ids() -> HashSet<String> {
    let mut ids = HashSet::new();
    let _ = wasapi::initialize_mta();
    let Ok(enumerator) = wasapi::DeviceEnumerator::new() else {
        return ids;
    };
    let Ok(col) = enumerator.get_device_collection(wasapi::Direction::Render) else {
        return ids;
    };
    let count = col.get_nbr_devices().unwrap_or(0);
    for idx in 0..count {
        let Ok(dev) = col.get_device_at_index(idx) else {
            continue;
        };
        if let (Ok(id), Ok(label)) = (dev.get_id(), dev.get_friendlyname()) {
            if crate::engine::graph::is_virtual_cable_label(&label) {
                ids.insert(id);
            }
        }
    }
    ids
}

#[cfg(windows)]
fn device_id_string(device: &windows::Win32::Media::Audio::IMMDevice) -> Option<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    unsafe {
        let Ok(pwstr) = device.GetId() else {
            return None;
        };
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        s
    }
}

/// Ensures HKM's own Windows Volume Mixer session is never left muted across all
/// active render endpoints, AND self-heals any virtual cable sessions (`CABLE Input`)
/// left muted by earlier aggressive isolation passes.
pub fn ensure_self_sessions_unmuted() {
    #[cfg(windows)]
    {
        use windows::core::Interface;
        use windows::Win32::Media::Audio::{
            IAudioSessionControl2, IAudioSessionManager2, ISimpleAudioVolume,
        };
        use windows::Win32::System::Com::CLSCTX_ALL;

        let Some(enumerator) = create_mta_enumerator() else {
            return;
        };
        let vcab_ids = virtual_cable_endpoint_ids();
        let self_pid = std::process::id();
        unsafe {
            for device in active_render_devices(&enumerator) {
                let is_vcab = device_id_string(&device)
                    .map(|id| vcab_ids.contains(&id))
                    .unwrap_or(false);
                let Ok(mgr): Result<IAudioSessionManager2, _> = device.Activate(CLSCTX_ALL, None) else {
                    continue;
                };
                let Ok(list) = mgr.GetSessionEnumerator() else {
                    continue;
                };
                let count = list.GetCount().unwrap_or(0);
                for i in 0..count {
                    let Ok(ctrl) = list.GetSession(i) else {
                        continue;
                    };
                    let Ok(ctrl2): Result<IAudioSessionControl2, _> = ctrl.cast() else {
                        continue;
                    };
                    let pid = ctrl2.GetProcessId().unwrap_or(0);
                    if !is_vcab && pid != self_pid {
                        continue;
                    }
                    if let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() {
                        if vol.GetMute().map(|b| b.as_bool()).unwrap_or(false) {
                            let _ = vol.SetMute(false, std::ptr::null());
                        }
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
fn create_mta_enumerator() -> Option<windows::Win32::Media::Audio::IMMDeviceEnumerator> {
    use windows::Win32::Media::Audio::MMDeviceEnumerator;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()
    }
}

#[cfg(windows)]
fn active_render_devices(
    enumerator: &windows::Win32::Media::Audio::IMMDeviceEnumerator,
) -> Vec<windows::Win32::Media::Audio::IMMDevice> {
    use windows::Win32::Media::Audio::{eConsole, eRender, DEVICE_STATE_ACTIVE};
    let mut out = Vec::new();
    unsafe {
        if let Ok(col) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
            let count = col.GetCount().unwrap_or(0);
            for i in 0..count {
                if let Ok(dev) = col.Item(i) {
                    out.push(dev);
                }
            }
        }
        if out.is_empty() {
            if let Ok(def) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
                out.push(def);
            }
        }
    }
    out
}

#[cfg(windows)]
fn isolate_other_sessions(
    iso: &SourceIsolation,
    cached: Option<&windows::Win32::Media::Audio::IMMDeviceEnumerator>,
) -> u32 {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        IAudioSessionControl2, IAudioSessionManager2, ISimpleAudioVolume,
    };

    let owned_enum;
    let enumerator = match cached {
        Some(e) => e,
        None => match create_mta_enumerator() {
            Some(e) => {
                owned_enum = e;
                &owned_enum
            }
            None => return 0,
        },
    };

    let vcab_ids = virtual_cable_endpoint_ids();
    let heal_vcab = !iso.healed_virtual_cables.swap(true, Ordering::AcqRel);
    let mut muted_count = 0u32;
    let self_pid = std::process::id();
    unsafe {
        for device in active_render_devices(enumerator) {
            let is_vcab = device_id_string(&device)
                .map(|id| vcab_ids.contains(&id))
                .unwrap_or(false);
            let Ok(mgr): Result<IAudioSessionManager2, _> = device.Activate(
                windows::Win32::System::Com::CLSCTX_ALL,
                None,
            ) else {
                continue;
            };
            let Ok(list) = mgr.GetSessionEnumerator() else {
                continue;
            };
            let count = list.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(ctrl) = list.GetSession(i) else {
                    continue;
                };
                let Ok(ctrl2): Result<IAudioSessionControl2, _> = ctrl.cast() else {
                    continue;
                };
                let pid = ctrl2.GetProcessId().unwrap_or(0);
                let Ok(vol): Result<ISimpleAudioVolume, _> = ctrl.cast() else {
                    continue;
                };
                if is_vcab {
                    // Virtual cables (`CABLE Input`, VoiceMeeter) act as app inputs into HKM.
                    // NEVER mute apps feeding them, and self-heal once on activation!
                    if heal_vcab && vol.GetMute().map(|b| b.as_bool()).unwrap_or(false) {
                        let _ = vol.SetMute(false, std::ptr::null());
                    }
                    continue;
                }
                if pid == self_pid {
                    // Guarantee HKM's own playback session is NEVER muted!
                    if vol.GetMute().map(|b| b.as_bool()).unwrap_or(false) {
                        let _ = vol.SetMute(false, std::ptr::null());
                    }
                    continue;
                }
                let already_muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                if !already_muted && vol.SetMute(true, std::ptr::null()).is_ok() {
                    if pid == 0 {
                        // Track Windows System Sounds separately so charger chimes & OS beeps
                        // stay silenced while live, and restore cleanly on stop!
                        iso.muted_system_sounds.store(true, Ordering::Release);
                    } else if let Ok(mut set) = iso.muted_pids.lock() {
                        set.insert(pid);
                    }
                    muted_count += 1;
                }
            }
        }
    }
    muted_count
}

#[cfg(windows)]
fn restore_isolated_sessions(iso: &SourceIsolation) -> u32 {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        IAudioSessionControl2, IAudioSessionManager2, ISimpleAudioVolume,
    };

    let restore_sys = iso.muted_system_sounds.swap(false, Ordering::AcqRel);
    let targets: HashSet<u32> = iso
        .muted_pids
        .lock()
        .map(|mut s| std::mem::take(&mut *s))
        .unwrap_or_default();
    if targets.is_empty() && !restore_sys {
        return 0;
    }

    let Some(enumerator) = create_mta_enumerator() else {
        return 0;
    };
    let mut restored = 0u32;
    unsafe {
        for device in active_render_devices(&enumerator) {
            let Ok(mgr): Result<IAudioSessionManager2, _> = device.Activate(
                windows::Win32::System::Com::CLSCTX_ALL,
                None,
            ) else {
                continue;
            };
            let Ok(list) = mgr.GetSessionEnumerator() else {
                continue;
            };
            let count = list.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(ctrl) = list.GetSession(i) else {
                    continue;
                };
                let Ok(ctrl2): Result<IAudioSessionControl2, _> = ctrl.cast() else {
                    continue;
                };
                let pid = ctrl2.GetProcessId().unwrap_or(0);
                let should_restore = if pid == 0 {
                    restore_sys
                } else {
                    targets.contains(&pid)
                };
                if !should_restore {
                    continue;
                }
                let Ok(vol): Result<ISimpleAudioVolume, _> = ctrl.cast() else {
                    continue;
                };
                if vol.SetMute(false, std::ptr::null()).is_ok() {
                    restored += 1;
                }
            }
        }
    }
    restored
}

#[cfg(not(windows))]
fn isolate_other_sessions(_iso: &SourceIsolation, _cached: Option<&()>) -> u32 {
    0
}

#[cfg(not(windows))]
fn restore_isolated_sessions(_iso: &SourceIsolation) -> u32 {
    0
}
