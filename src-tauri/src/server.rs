//! Embedded Next.js standalone server lifecycle.
//!
//! In development (`cargo tauri dev`), `beforeDevCommand` runs `npm run dev` on
//! `http://localhost:3900` and Tauri points the webview at `devUrl` directly —
//! nothing here spawns.
//!
//! In production, the NSIS installer lays down:
//! - `<resources>/next-server/server.js` (Next.js standalone output + `.next/static` + `public`)
//! - `<resources>/binaries/hkm-server.exe` (self-contained bun runtime, x64-baseline for all CPUs)
//!
//! On startup [`ensure_server`] picks a free loopback port (preferring `37741`),
//! spawns `<runtime> server.js` with `PORT=<port> HOSTNAME=127.0.0.1`, polls the root
//! URL until it responds (up to 60 seconds for slow HDDs / dual-core PCs, while
//! checking `child.try_wait()` so an early crash is detected and retried immediately),
//! starts a background self-healing watchdog thread, and hands the live base URL back.

use std::fs::OpenOptions;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::chrono_local_timestamp;
use tauri::{AppHandle, Manager};

const DEFAULT_PORT: u16 = 37741;
const DEV_URL: &str = "http://localhost:3900";
const HEALTH_TIMEOUT: Duration = Duration::from_secs(60);
const HEALTH_POLL: Duration = Duration::from_millis(200);

#[derive(Clone)]
struct ServerSpawnConfig {
    runtime: PathBuf,
    server_js: PathBuf,
    work_dir: PathBuf,
    log_path: PathBuf,
    port: u16,
    desktop_secret: String,
}

#[derive(Default)]
pub struct ManagedServer {
    child: Arc<Mutex<Option<Child>>>,
    config: Arc<Mutex<Option<ServerSpawnConfig>>>,
    shutting_down: Arc<std::sync::atomic::AtomicBool>,
    base_url: Mutex<Option<String>>,
    desktop_secret: Mutex<Option<String>>,
}

fn generate_desktop_secret_hex() -> String {
    let mut buf = [0u8; 32];
    #[cfg(windows)]
    {
        extern "system" {
            fn SystemFunction036(random_buffer: *mut u8, random_buffer_length: u32) -> u8;
        }
        // SAFETY: `buf` is a 32-byte writable stack slice; RtlGenRandom (`SystemFunction036`) fills it synchronously.
        let ok = unsafe { SystemFunction036(buf.as_mut_ptr(), buf.len() as u32) } != 0;
        if ok {
            return buf.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::with_capacity(64);
    for round in 0..4u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(round);
        h.write_u32(std::process::id());
        let val = h.finish();
        out.push_str(&format!("{val:016x}"));
    }
    out
}

impl ManagedServer {
    pub fn ensure_desktop_secret(&self) -> String {
        if let Ok(mut guard) = self.desktop_secret.lock() {
            if let Some(s) = guard.as_ref() {
                return s.clone();
            }
            let s = std::env::var("HKM_DESKTOP_SECRET")
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(generate_desktop_secret_hex);
            *guard = Some(s.clone());
            return s;
        }
        generate_desktop_secret_hex()
    }

    pub fn desktop_secret(&self) -> Option<String> {
        self.desktop_secret.lock().ok().and_then(|g| g.clone())
    }

    pub fn set_base_url(&self, url: String) {
        if let Ok(mut guard) = self.base_url.lock() {
            *guard = Some(url);
        }
    }

    pub fn base_url(&self) -> Option<String> {
        self.base_url.lock().ok().and_then(|g| g.clone())
    }

    pub fn shutdown(&self) {
        self.shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for ManagedServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Ensures the console HTTP server is up and returns its base URL.
pub async fn ensure_server(app: &AppHandle) -> Result<String, String> {
    let state = app.state::<ManagedServer>();

    if cfg!(debug_assertions) {
        if let Ok(url) = std::env::var("HKM_DEV_SERVER_URL") {
            state.set_base_url(url.clone());
            return Ok(url);
        }
        // If Next.js dev server is listening on port 3900, wait up to 12 seconds for
        // its cold Turbopack compile instead of timing out at 800 ms and falling back
        // to an older standalone bundle!
        if is_dev_server_ready(DEV_URL) {
            state.set_base_url(DEV_URL.to_string());
            return Ok(DEV_URL.to_string());
        }
    }

    // Kill any leftover orphaned `hkm-server.exe` from a previous crashed session or update
    // before choosing our loopback port, and pause briefly so Windows releases the socket.
    kill_stale_server_processes();

    let server_js = locate_server_js(app).ok_or_else(|| {
        "Console server bundle (next-server/server.js) was not found inside the application \
         resources. Reinstall HKM Audio System using the official Setup installer."
            .to_string()
    })?;
    let work_dir = server_js
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "Invalid next-server path.".to_string())?;

    let candidates = locate_runtime_candidates(app);
    if candidates.is_empty() {
        return Err(
            "No JavaScript runtime found to launch the console server. Expected bundled \
             binaries/hkm-server.exe or a system `node`/`bun` installation on PATH."
                .to_string(),
        );
    }

    let port = pick_free_port(DEFAULT_PORT);
    let url = format!("http://127.0.0.1:{}", port);
    let desktop_secret = state.ensure_desktop_secret();
    let log_path = std::env::temp_dir().join("hkm-audio-system-server-boot.log");

    let mut last_errors: Vec<String> = Vec::new();

    for runtime in candidates {
        let cfg = ServerSpawnConfig {
            runtime: runtime.clone(),
            server_js: server_js.clone(),
            work_dir: work_dir.clone(),
            log_path: log_path.clone(),
            port,
            desktop_secret: desktop_secret.clone(),
        };

        let mut child = match spawn_server_child(&cfg) {
            Ok(c) => c,
            Err(e) => {
                last_errors.push(format!("{} failed to spawn: {}", runtime.display(), e));
                continue;
            }
        };

        match wait_healthy_with_child(&url, &mut child, HEALTH_TIMEOUT) {
            Ok(()) => {
                if let Ok(mut guard) = state.child.lock() {
                    *guard = Some(child);
                }
                if let Ok(mut cfg_guard) = state.config.lock() {
                    *cfg_guard = Some(cfg);
                }
                state.set_base_url(url.clone());
                start_server_watchdog(
                    state.child.clone(),
                    state.config.clone(),
                    state.shutting_down.clone(),
                    url.clone(),
                );
                return Ok(url);
            }
            Err(reason) => {
                let _ = child.kill();
                let _ = child.wait();
                let boot_log = std::fs::read_to_string(&log_path)
                    .unwrap_or_default()
                    .lines()
                    .rev()
                    .take(10)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" | ");
                last_errors.push(format!(
                    "{}: {} (log: {})",
                    runtime.display(),
                    reason,
                    if boot_log.is_empty() { "empty" } else { &boot_log }
                ));
            }
        }
    }

    Err(format!(
        "Console server did not become ready on {}. Attempts: {}",
        url,
        last_errors.join(" ; ")
    ))
}

fn spawn_server_child(cfg: &ServerSpawnConfig) -> Result<Child, String> {
    let mut cmd = Command::new(&cfg.runtime);
    cmd.arg(&cfg.server_js)
        .current_dir(&cfg.work_dir)
        .env("NODE_ENV", "production")
        .env("PORT", cfg.port.to_string())
        .env("HOSTNAME", "127.0.0.1")
        .env("HKM_DESKTOP_SECRET", &cfg.desktop_secret)
        .env("NEXT_TELEMETRY_DISABLED", "1")
        // Lower memory ceiling for low-RAM PCs (2GB-4GB RAM systems)
        .env("BUN_JSC_forceRAMSize", "536870912")
        .stdin(Stdio::null());

    if let Ok(log_file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&cfg.log_path)
    {
        // Rotate by size so a crash-looping server cannot grow the boot log
        // unbounded across respawns: past 256 KB, restart the file fresh.
        // Appending (not truncating) means a respawn keeps the evidence of
        // WHY the previous child died — the old truncate(true) erased it.
        if log_file.metadata().map(|m| m.len() > 256 * 1024).unwrap_or(false) {
            let _ = std::fs::write(
                &cfg.log_path,
                format!(
                    "---- rotated {} (previous boot log exceeded 256 KB) ----\n",
                    chrono_local_timestamp()
                ),
            );
        }
        let mut log_file = log_file;
        let _ = writeln!(log_file, "---- server spawn @ {} ----", chrono_local_timestamp());
        let err_file = log_file.try_clone().ok();
        cmd.stdout(Stdio::from(log_file));
        if let Some(err) = err_file {
            cmd.stderr(Stdio::from(err));
        } else {
            cmd.stderr(Stdio::null());
        }
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd.spawn().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    attach_child_to_kill_on_close_job(&child);
    Ok(child)
}

// ---------------------------------------------------------------------------
// Win32 Job Object — guarantees `hkm-server.exe` can NEVER be orphaned even
// if `hkm-audio-system.exe` is force-killed via Task Manager / Stop-Process!
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::OnceLock;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    pub(super) struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(
            lp_job_attributes: *const c_void,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn SetInformationJobObject(
            h_job: *mut c_void,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: *mut c_void, h_process: *mut c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    pub(super) struct KillOnCloseJob {
        handle: *mut c_void,
    }

    // SAFETY: Win32 kernel Job Object handles are process-global kernel handles
    // safe to share across threads for `AssignProcessToJobObject`.
    unsafe impl Send for KillOnCloseJob {}
    unsafe impl Sync for KillOnCloseJob {}

    impl KillOnCloseJob {
        pub(super) fn create() -> Option<Self> {
            // SAFETY: null security attributes and null name create an anonymous
            // private Job Object owned by this process.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return None;
            }
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `handle` is valid and `info` has exact Win32 ABI layout/size.
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    (&info as *const JobObjectExtendedLimitInformation).cast::<c_void>(),
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                )
            };
            if ok == 0 {
                // SAFETY: `handle` is non-null and not yet owned elsewhere.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return None;
            }
            Some(KillOnCloseJob { handle })
        }

        pub(super) fn assign(&self, child: &Child) -> bool {
            let proc_handle = child.as_raw_handle();
            if proc_handle.is_null() {
                return false;
            }
            // SAFETY: Both `self.handle` and `child`'s process handle are live kernel handles.
            unsafe { AssignProcessToJobObject(self.handle, proc_handle) != 0 }
        }
    }

    impl Drop for KillOnCloseJob {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` is closed exactly once on Drop, causing Windows
                // to immediately terminate every process assigned to this Job Object.
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
                self.handle = std::ptr::null_mut();
            }
        }
    }

    static PROCESS_JOB: OnceLock<Option<KillOnCloseJob>> = OnceLock::new();

    pub(super) fn attach_child(child: &Child) {
        if let Some(job) = PROCESS_JOB.get_or_init(KillOnCloseJob::create).as_ref() {
            let _ = job.assign(child);
        }
    }
}

#[cfg(windows)]
fn attach_child_to_kill_on_close_job(child: &Child) {
    win_job::attach_child(child);
}

#[cfg(all(test, windows))]
mod tests {
    use super::win_job::{JobObjectExtendedLimitInformation, KillOnCloseJob};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[test]
    fn win32_job_object_terminates_child_immediately_on_close() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<JobObjectExtendedLimitInformation>(), 144);

        let job = KillOnCloseJob::create().expect("CreateJobObjectW + KILL_ON_JOB_CLOSE must succeed");
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn dummy child");
        assert!(job.assign(&child), "AssignProcessToJobObject must succeed");

        // Closing the job handle simulates parent process crash / Task Manager End Task!
        drop(job);

        let mut exited = false;
        for _ in 0..30 {
            if let Ok(Some(_)) = child.try_wait() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if !exited {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(
            exited,
            "Child process was NOT terminated when Win32 KillOnCloseJob handle closed!"
        );
    }
}

/// Self-healing watchdog: if `hkm-server.exe` ever crashes or is killed by Windows low-memory
/// killer on a low-spec PC, automatically respawn it on the exact same loopback port.
fn start_server_watchdog(
    child_arc: Arc<Mutex<Option<Child>>>,
    config_arc: Arc<Mutex<Option<ServerSpawnConfig>>>,
    shutting_down: Arc<std::sync::atomic::AtomicBool>,
    url: String,
) {
    std::thread::Builder::new()
        .name("hkm-server-watchdog".to_string())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(4));
                if shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }

                let mut needs_respawn = false;
                if let Ok(mut guard) = child_arc.lock() {
                    if let Some(child) = guard.as_mut() {
                        if let Ok(Some(_status)) = child.try_wait() {
                            needs_respawn = true;
                            *guard = None;
                        }
                    }
                }

                if needs_respawn && !shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                    let cfg_opt = config_arc.lock().ok().and_then(|g| g.clone());
                    if let Some(cfg) = cfg_opt {
                        eprintln!(
                            "[hkm-watchdog] Embedded server on {} exited unexpectedly; respawning...",
                            url
                        );
                        if let Ok(new_child) = spawn_server_child(&cfg) {
                            if let Ok(mut guard) = child_arc.lock() {
                                *guard = Some(new_child);
                            }
                        }
                    }
                }
            }
        })
        .ok();
}

/// Terminates any lingering `hkm-server.exe` processes from a previous abnormal exit
/// so they never hold file locks or stale ports.
fn kill_stale_server_processes() {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(mut child) = Command::new("taskkill")
            .args(["/F", "/T", "/IM", "hkm-server.exe"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            let _ = child.wait();
            // Give the Windows TCP stack 250ms to release TIME_WAIT / bound sockets
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

fn pick_free_port(preferred: u16) -> u16 {
    // Always stay inside the allowlisted local-server capability port range (37741..=37750)
    // so Tauri 2 ACL NEVER blocks IPC commands on an unpermitted ephemeral port!
    for port in preferred..=(preferred + 9) {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    preferred
}

/// Returns true if the configured loopback Next.js dev server is reachable and
/// responds to HTTP within 12 seconds (allowing cold Turbopack compilation).
fn is_dev_server_ready(url: &str) -> bool {
    use std::net::{SocketAddr, TcpStream};
    let Some(authority) = url
        .strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
    else {
        return false;
    };
    let Some((host, port)) = authority.rsplit_once(':') else {
        return false;
    };
    let Ok(port) = port.parse::<u16>() else {
        return false;
    };
    let addrs: Vec<SocketAddr> = match host {
        "localhost" => ["127.0.0.1", "::1"]
            .into_iter()
            .filter_map(|ip| format!("{ip}:{port}").parse().ok())
            .collect(),
        "127.0.0.1" => format!("127.0.0.1:{port}")
            .parse()
            .ok()
            .into_iter()
            .collect(),
        _ => return false,
    };
    let port_open = addrs
        .iter()
        .any(|addr| TcpStream::connect_timeout(addr, Duration::from_millis(250)).is_ok());
    if !port_open {
        return false;
    }
    is_healthy_with_timeout(url, Duration::from_secs(12))
}

/// Fast synchronous TCP + HTTP probe that does not depend on Tokio worker thread scheduling.
fn is_healthy_blocking(url: &str) -> bool {
    is_healthy_with_timeout(url, Duration::from_millis(1500))
}

fn is_healthy_with_timeout(url: &str, read_timeout: Duration) -> bool {
    let parsed = match url.strip_prefix("http://") {
        Some(rest) => rest.split('/').next().unwrap_or("127.0.0.1:37741"),
        None => "127.0.0.1:37741",
    };
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};

    let mut targets: Vec<SocketAddr> = Vec::with_capacity(2);
    if let Ok(a) = parsed.parse::<SocketAddr>() {
        targets.push(a);
    } else if let Some(port) = parsed.strip_prefix("localhost:") {
        if let Ok(v4) = format!("127.0.0.1:{port}").parse() {
            targets.push(v4);
        }
        if let Ok(v6) = format!("[::1]:{port}").parse() {
            targets.push(v6);
        }
    } else {
        return false;
    }

    for addr in targets {
        let mut stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let _ = stream.set_read_timeout(Some(read_timeout));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let req = format!(
            "HEAD / HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            parsed
        );
        if stream.write_all(req.as_bytes()).is_err() {
            continue;
        }
        let mut buf = [0u8; 64];
        if let Ok(n) = stream.read(&mut buf) {
            if n >= 12 {
                let head = String::from_utf8_lossy(&buf[..n]);
                if head.starts_with("HTTP/1.1 ") || head.starts_with("HTTP/1.0 ") {
                    return true;
                }
            }
        }
    }
    false
}

fn wait_healthy_with_child(
    url: &str,
    child: &mut Child,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if is_healthy_blocking(url) {
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("process exited early with status {}", status));
        }
        std::thread::sleep(HEALTH_POLL);
    }
    Err(format!("timed out after {}s", timeout.as_secs()))
}

fn locate_server_js(app: &AppHandle) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    // In debug builds, check the workspace's freshest `.next/standalone/server.js` FIRST
    // so an outdated copy left inside `target/debug/next-server` never shadows a newer build!
    if cfg!(debug_assertions) {
        if let Ok(cwd) = std::env::current_dir() {
            for ancestor in cwd.ancestors().take(4) {
                candidates.push(ancestor.join(".next").join("standalone").join("server.js"));
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            for ancestor in exe.ancestors().take(5) {
                candidates.push(ancestor.join(".next").join("standalone").join("server.js"));
            }
        }
    }
    if let Ok(res) = app.path().resource_dir() {
        candidates.push(res.join("next-server").join("server.js"));
        candidates.push(res.join(".next").join("standalone").join("server.js"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("next-server").join("server.js"));
            candidates.push(dir.join("resources").join("next-server").join("server.js"));
        }
    }
    if !cfg!(debug_assertions) {
        if let Ok(cwd) = std::env::current_dir() {
            for ancestor in cwd.ancestors().take(3) {
                candidates.push(ancestor.join(".next").join("standalone").join("server.js"));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Returns ordered list of JS runtime candidates (bundled `hkm-server.exe` first,
/// followed by system `node` or `bun` so even if a machine blocks or lacks support for
/// one runtime, it transparently falls back to the next).
fn locate_runtime_candidates(app: &AppHandle) -> Vec<PathBuf> {
    let mut bundled: Vec<PathBuf> = Vec::new();
    let exe_name = if cfg!(windows) { "hkm-server.exe" } else { "hkm-server" };

    if let Ok(res) = app.path().resource_dir() {
        bundled.push(res.join("binaries").join(exe_name));
        bundled.push(res.join(exe_name));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            bundled.push(dir.join("binaries").join(exe_name));
            bundled.push(dir.join("resources").join("binaries").join(exe_name));
            bundled.push(dir.join(exe_name));
        }
    }

    let mut out: Vec<PathBuf> = Vec::new();
    for path in bundled {
        if path.is_file() && !out.contains(&path) {
            out.push(path);
        }
    }

    for bin in ["node", "bun"] {
        let probe = if cfg!(windows) {
            Command::new("where")
                .arg(bin)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
        } else {
            Command::new("which")
                .arg(bin)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
        };
        if let Ok(output) = probe {
            if output.status.success() {
                if let Some(first) = String::from_utf8_lossy(&output.stdout).lines().next() {
                    let path = PathBuf::from(first.trim());
                    if path.is_file() && !out.contains(&path) {
                        out.push(path);
                    }
                }
            }
        }
    }
    out
}
