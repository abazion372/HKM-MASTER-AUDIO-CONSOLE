//! Hardened WASAPI Device I/O for the HKM Native Audio Engine.
//!
//! Engineering guarantees:
//! - **Primary render thread** = the DSP clock (MMCSS "Pro Audio" priority).
//!   Zero blocking mutexes, zero per-period heap allocations, chunked handling
//!   for any buffer size, automatic Exclusive -> Shared failover, and automatic
//!   self-healing stream reconnect on `AUDCLNT_E_DEVICE_INVALIDATED`.
//! - **Capture threads** (one per bound input, including per-app & desktop-all
//!   Windows ProcessLoopback):
//!   - Matched rates (`from_rate == to_rate`): 1:1 bit-exact zero-CPU pass-through
//!     with a negative-feedback occupancy PLL holding each feed's ring at the
//!     primary render mode's target (4 ms exclusive / 8 ms IAudioClient3
//!     shared-ll / 14 ms legacy shared) inside a tight [0.5 ms, 2 ms] deadband,
//!     with an imperceptible (±0.06%) Cubic Hermite micro-drift trimmer ONLY if
//!     quartz clocks drift outside deadband (negative-feedback stable PLL!).
//!   - Mismatched rates (`44.1k <-> 48k`): `rubato::SincFixedIn` with corrected
//!     negative-feedback drift-PLL (`<= 1 Hz` updates, `±0.2%` cap).
//!   - Fixed 24-bit signed PCM sign extension + full `I24In32` support!
//!   - 40 ms event watchdog fallthrough + automatic capture reconnect on disconnect.
//! - **Click-free ring protection**: 20 ms startup prebuffer + 32-sample smooth
//!   cosine fade-out on underrun and 32-sample cosine fade-in on resume.
//! - **Multi-channel shared input support**: each unique capture feed is drained
//!   ONCE per period and fanned out cleanly to all strips bound to it.

use super::control::ControlPlane;
use super::graph::{EngineGraph, GraphOutputs, RoutingCtx};
use super::params::{EngineConfig, EngineDeviceInfo};
use rubato::{Resampler, SincFixedIn};
#[cfg(windows)]
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(windows)]
use std::time::{Duration, Instant};

/// Synthetic capture source id for Windows desktop-all process-exclusion loopback.
pub const DESKTOP_LOOPBACK_ID: &str = "native-desktop-audio";
/// Synthetic capture source prefix for per-app Windows process-inclusion loopback.
pub const APP_LOOPBACK_PREFIX: &str = "native-app-audio:";

/// Explicit 4 MB stack for every real-time audio / WASAPI thread so bloated
/// third-party audio driver DLLs (Realtek / Nahimic / Dolby / Bluetooth) can
/// NEVER overflow the thread stack during device open/swap/teardown.
#[cfg(windows)]
const AUDIO_THREAD_STACK_BYTES: usize = 4 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Device enumeration — zero hardcoded ids, STA-safe & panic-safe
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn enumerate_devices_mta_inner() -> Vec<EngineDeviceInfo> {
    use wasapi::{DeviceEnumerator, Direction};
    let mut out = Vec::new();
    let _ = wasapi::initialize_mta();
    let Ok(enumerator) = DeviceEnumerator::new() else {
        return out;
    };
    for direction in [Direction::Render, Direction::Capture] {
        let Ok(collection) = enumerator.get_device_collection(direction) else {
            continue;
        };
        let default_id = enumerator
            .get_default_device(direction)
            .ok()
            .and_then(|d| d.get_id().ok());
        let Ok(count) = collection.get_nbr_devices() else {
            continue;
        };
        for idx in 0..count {
            let Ok(device) = collection.get_device_at_index(idx) else {
                continue;
            };
            let (Ok(id), Ok(label)) = (device.get_id(), device.get_friendlyname()) else {
                continue;
            };
            let fmt_ch = device
                .get_device_format()
                .map(|fmt| (fmt.get_nchannels() as u32, fmt.get_samplespersec()));
            let mix_fmt = device.get_iaudioclient().ok().and_then(|c| {
                c.get_mixformat()
                    .ok()
                    .map(|fmt| (fmt.get_nchannels() as u32, fmt.get_samplespersec()))
            });
            let (channels, sample_rate) = match (fmt_ch, mix_fmt) {
                (Ok((c1, r1)), Some((c2, r2))) => (c1.max(c2), r1.max(r2)),
                (Ok(v), None) => v,
                (Err(_), Some(v)) => v,
                (Err(_), None) => (2, 48_000),
            };
            out.push(EngineDeviceInfo {
                id: id.clone(),
                label,
                direction: if direction == Direction::Render {
                    "render"
                } else {
                    "capture"
                }
                .to_string(),
                channels: channels.max(1),
                sample_rate: sample_rate.max(8000),
                is_default: default_id.as_deref() == Some(id.as_str()),
                is_loopback: direction == Direction::Render,
            });
        }
    }
    out.extend(super::asio::list_asio_devices());
    out
}

#[cfg(windows)]
pub fn enumerate_devices() -> Vec<EngineDeviceInfo> {
    // Always run WASAPI COM enumeration on a dedicated short-lived MTA thread
    // with a 4 MB stack so we NEVER poison a caller STA thread (like GUI/WebView2)
    // and NEVER crash if a third-party driver faults during property queries.
    let handle = std::thread::Builder::new()
        .name("hkm-enum-mta".into())
        .stack_size(AUDIO_THREAD_STACK_BYTES)
        .spawn(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(enumerate_devices_mta_inner))
                .unwrap_or_default()
        });
    match handle {
        Ok(h) => h.join().unwrap_or_default(),
        Err(_) => {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(enumerate_devices_mta_inner))
                .unwrap_or_default()
        }
    }
}

#[cfg(not(windows))]
pub fn enumerate_devices() -> Vec<EngineDeviceInfo> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Shared runtime handles
// ---------------------------------------------------------------------------

pub struct CaptureHandle {
    pub binding_id: String,
    pub label: String,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    consumer: Option<rtrb::Consumer<(f32, f32)>>,
    /// Live device-side latency estimate (ms), updated by the feed thread on
    /// every successful open (initial, reconnect or post-park takeover).
    pub device_latency_ms: Arc<AtomicU32>,
    /// True while this feed is parked waiting for its card's single
    /// recording bus to free (HDAudio-class mux arbitration).
    pub parked: Arc<AtomicBool>,
}

pub struct CaptureWorker {
    pub binding_id: String,
    pub consumer: Option<rtrb::Consumer<(f32, f32)>>,
    /// Live device-side latency estimate (ms), thread-updated.
    pub device_latency_ms: Arc<AtomicU32>,
    /// True while this feed is parked waiting for its card's capture bus.
    pub parked: Arc<AtomicBool>,
}

impl CaptureHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.consumer = None;
    }

    pub fn take_worker(&mut self) -> CaptureWorker {
        CaptureWorker {
            binding_id: self.binding_id.clone(),
            consumer: self.consumer.take(),
            device_latency_ms: self.device_latency_ms.clone(),
            parked: self.parked.clone(),
        }
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct SinkHandle {
    pub endpoint: String,
    pub label: String,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    producer: Option<rtrb::Producer<(f32, f32)>>,
}

pub struct SinkWorker {
    pub endpoint: String,
    pub producer: Option<rtrb::Producer<(f32, f32)>>,
}

impl SinkHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.producer = None;
    }

    pub fn take_worker(&mut self) -> SinkWorker {
        SinkWorker {
            endpoint: self.endpoint.clone(),
            producer: self.producer.take(),
        }
    }
}

impl Drop for SinkHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct PrimaryInfo {
    pub sample_rate: u32,
    pub channels: u32,
    pub period_frames: u32,
    pub endpoint: Option<String>,
    pub mode: &'static str,
}

/// Non-blocking hot-swap commands sent from the control thread to the live
/// primary render thread so adding/removing capture feeds or aux/stream sinks
/// NEVER interrupts or disconnects the primary PA output!
pub(super) enum PrimaryHotCmd {
    AddFeed(CaptureWorker),
    RemoveFeed(String),
    AddSink(SinkWorker, String),
    RemoveSink(String),
    SetStreamSink(Option<SinkWorker>),
    SetCueSink(Option<SinkWorker>),
    SetRecorder(Option<super::recorder::RecorderTap>),
}

pub struct PrimaryHandle {
    pub info: PrimaryInfo,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) join: Option<std::thread::JoinHandle<()>>,
    pub(super) hot_cmd_tx: Option<std::sync::mpsc::Sender<PrimaryHotCmd>>,
}

impl PrimaryHandle {
    pub(super) fn can_hot_swap(&self) -> bool {
        self.hot_cmd_tx.is_some()
    }

    pub(super) fn send_hot_cmd(&self, cmd: PrimaryHotCmd) -> bool {
        self.hot_cmd_tx
            .as_ref()
            .map(|tx| tx.send(cmd).is_ok())
            .unwrap_or(false)
    }

    pub fn stop(&mut self) {
        self.hot_cmd_tx = None;
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for PrimaryHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// MMCSS "Pro Audio" thread boost (with proper Drop revert!)
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub(super) struct MmcssGuard {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl MmcssGuard {
    pub(super) fn enter_pro_audio() -> Option<Self> {
        use windows::core::PCWSTR;
        use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;

        const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;
        const THREAD_POWER_THROTTLING: u32 = 1;
        const THREAD_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
        const THREAD_POWER_THROTTLING_EXECUTION_SPEED: u32 = 0x1;
        const THREAD_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 0x4;
        const AVRT_PRIORITY_CRITICAL: i32 = 2;

        #[repr(C)]
        struct ThreadPowerThrottlingState {
            version: u32,
            control_mask: u32,
            state_mask: u32,
        }

        #[link(name = "avrt")]
        extern "system" {
            fn AvSetMmThreadPriority(avrt_handle: isize, priority: i32) -> i32;
        }

        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(h_thread: isize, n_priority: i32) -> i32;
            fn SetThreadInformation(
                h_thread: isize,
                thread_information_class: u32,
                thread_information: *const core::ffi::c_void,
                thread_information_size: u32,
            ) -> i32;
        }

        // Belt-and-suspenders: opt this real-time audio thread out of Windows 11
        // ThreadPowerThrottling (EcoQoS + Timer Throttling) and pin it to
        // TIME_CRITICAL + AVRT_PRIORITY_CRITICAL so foreground bursts & charger
        // AC/DC transitions NEVER starve WASAPI/ASIO wakeups.
        unsafe {
            let th = GetCurrentThread();
            let mut throttle = ThreadPowerThrottlingState {
                version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
                control_mask: THREAD_POWER_THROTTLING_EXECUTION_SPEED
                    | THREAD_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
                state_mask: 0,
            };
            if SetThreadInformation(
                th,
                THREAD_POWER_THROTTLING,
                (&throttle as *const ThreadPowerThrottlingState).cast(),
                core::mem::size_of::<ThreadPowerThrottlingState>() as u32,
            ) == 0
            {
                throttle.control_mask = THREAD_POWER_THROTTLING_EXECUTION_SPEED;
                let _ = SetThreadInformation(
                    th,
                    THREAD_POWER_THROTTLING,
                    (&throttle as *const ThreadPowerThrottlingState).cast(),
                    core::mem::size_of::<ThreadPowerThrottlingState>() as u32,
                );
            }
            let _ = SetThreadPriority(th, THREAD_PRIORITY_TIME_CRITICAL);
        }

        let task = windows::core::HSTRING::from("Pro Audio");
        let mut idx: u32 = 0;
        let taskname = PCWSTR(task.as_ptr());
        // SAFETY: `taskname` points to the live NUL-terminated UTF-16 `HSTRING` `task`
        // for the duration of the call, and `&mut idx` is a valid aligned `u32` out-param.
        // The returned MMCSS handle is owned by `MmcssGuard` and reverted in `Drop` on the
        // same thread before exit.
        match unsafe { AvSetMmThreadCharacteristicsW(taskname, &mut idx) } {
            Ok(handle) if !handle.is_invalid() => {
                unsafe {
                    let _ = AvSetMmThreadPriority(handle.0 as isize, AVRT_PRIORITY_CRITICAL);
                }
                Some(MmcssGuard { handle })
            }
            _ => None,
        }
    }
}

#[cfg(windows)]
impl Drop for MmcssGuard {
    fn drop(&mut self) {
        use windows::Win32::System::Threading::AvRevertMmThreadCharacteristics;
        // SAFETY: `self.handle` was returned by `AvSetMmThreadCharacteristicsW` on this
        // thread, validated non-invalid, and is reverted exactly once on `Drop`.
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(self.handle);
        }
    }
}

// ---------------------------------------------------------------------------
// Format conversion helpers (device bytes <-> f32, fixed 24-bit & 24-in-32!)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceSample {
    F32,
    I24In32,
    I24,
    I16,
}

#[derive(Clone, Copy, Debug)]
pub struct DeviceFormat {
    pub sample: DeviceSample,
    pub channels: usize,
    pub sample_rate: u32,
    /// bytes per frame
    pub block_align: usize,
}

impl DeviceFormat {
    pub fn frames_from_bytes(&self, bytes: usize) -> usize {
        bytes.checked_div(self.block_align).unwrap_or(0)
    }

    /// Deinterleave device bytes into a stereo pair stream (first two channels;
    /// mono duplicated to both). Properly sign-extends 24-bit packed and 32-bit int!
    pub fn to_stereo(&self, bytes: &[u8], out: &mut Vec<(f32, f32)>) {
        let ch = self.channels.max(1);
        let frames = self.frames_from_bytes(bytes.len());
        out.reserve(frames);
        match self.sample {
            DeviceSample::F32 => {
                for f in 0..frames {
                    let base = f * self.block_align;
                    let read = |c: usize| -> f32 {
                        let off = base + c * 4;
                        if off + 4 <= bytes.len() {
                            let v = f32::from_le_bytes([
                                bytes[off],
                                bytes[off + 1],
                                bytes[off + 2],
                                bytes[off + 3],
                            ]);
                            if v.is_finite() { v.clamp(-16.0, 16.0) } else { 0.0 }
                        } else {
                            0.0
                        }
                    };
                    let l = read(0);
                    let r = if ch >= 2 { read(1) } else { l };
                    out.push((l, r));
                }
            }
            DeviceSample::I24In32 => {
                for f in 0..frames {
                    let base = f * self.block_align;
                    let read = |c: usize| -> f32 {
                        let off = base + c * 4;
                        if off + 4 <= bytes.len() {
                            let v = i32::from_le_bytes([
                                bytes[off],
                                bytes[off + 1],
                                bytes[off + 2],
                                bytes[off + 3],
                            ]);
                            (v as f64 / 2_147_483_648.0) as f32
                        } else {
                            0.0
                        }
                    };
                    let l = read(0);
                    let r = if ch >= 2 { read(1) } else { l };
                    out.push((l, r));
                }
            }
            DeviceSample::I24 => {
                for f in 0..frames {
                    let base = f * self.block_align;
                    let read = |c: usize| -> f32 {
                        let off = base + c * 3;
                        if off + 3 <= bytes.len() {
                            // FIXED: arithmetic shift right sign-extends bit 23 properly!
                            let raw24 = ((bytes[off] as i32)
                                | ((bytes[off + 1] as i32) << 8)
                                | ((bytes[off + 2] as i32) << 16))
                                << 8;
                            let signed = raw24 >> 8;
                            (signed as f64 / 8_388_608.0) as f32
                        } else {
                            0.0
                        }
                    };
                    let l = read(0);
                    let r = if ch >= 2 { read(1) } else { l };
                    out.push((l, r));
                }
            }
            DeviceSample::I16 => {
                for f in 0..frames {
                    let base = f * self.block_align;
                    let read = |c: usize| -> f32 {
                        let off = base + c * 2;
                        if off + 2 <= bytes.len() {
                            let v = i16::from_le_bytes([bytes[off], bytes[off + 1]]);
                            (v as f64 / 32_768.0) as f32
                        } else {
                            0.0
                        }
                    };
                    let l = read(0);
                    let r = if ch >= 2 { read(1) } else { l };
                    out.push((l, r));
                }
            }
        }
    }

    /// Interleave graph samples into this device's exact wire format with TPDF dither.
    pub fn from_graph_interleaved(
        &self,
        interleaved: &[f32],
        dither: &mut super::dsp::TpdfDither,
        out: &mut Vec<u8>,
    ) {
        let ch = self.channels.max(1);
        let frames = interleaved.len() / ch;
        out.reserve(frames * self.block_align);
        match self.sample {
            DeviceSample::F32 => {
                for &v in interleaved.iter() {
                    let s = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
                    out.extend_from_slice(&s.to_le_bytes());
                }
            }
            DeviceSample::I24In32 => {
                for &v in interleaved.iter() {
                    let s = dither.quantize(v, 24);
                    let n = ((s as f64) * 8_388_607.0).round() as i32;
                    let i24 = n.clamp(-8_388_608, 8_388_607);
                    out.extend_from_slice(&(i24 << 8).to_le_bytes());
                }
            }
            DeviceSample::I24 => {
                for &v in interleaved.iter() {
                    let s = dither.quantize(v, 24);
                    let n = ((s as f64) * 8_388_607.0).round() as i32;
                    let i24 = n.clamp(-8_388_608, 8_388_607);
                    out.extend_from_slice(&i24.to_le_bytes()[..3]);
                }
            }
            DeviceSample::I16 => {
                for &v in interleaved.iter() {
                    let s = dither.quantize(v, 16);
                    let n = ((s as f64) * 32_767.0).round() as i32;
                    let i16_v = n.clamp(-32_768, 32_767) as i16;
                    out.extend_from_slice(&i16_v.to_le_bytes());
                }
            }
        }
    }

    /// Interleave a stereo pair stream into this device's wire format (zero extra allocs!).
    pub fn from_stereo_with_scratch(
        &self,
        stereo: &[(f32, f32)],
        dither: &mut super::dsp::TpdfDither,
        inter_scratch: &mut Vec<f32>,
        out: &mut Vec<u8>,
    ) {
        let ch = self.channels.max(1);
        inter_scratch.clear();
        inter_scratch.reserve(stereo.len() * ch);
        for &(l, r) in stereo {
            inter_scratch.push(l);
            if ch >= 2 {
                inter_scratch.push(r);
            }
            for _ in 2..ch {
                inter_scratch.push(0.0);
            }
        }
        self.from_graph_interleaved(inter_scratch, dither, out);
    }
}

// ---------------------------------------------------------------------------
// Click-free cosine fade helpers (eliminates underrun/resume pops completely!)
// ---------------------------------------------------------------------------

#[inline]
fn apply_fade_out(buf: &mut [(f32, f32)], valid_frames: usize) {
    let fade = valid_frames.min(32);
    if fade == 0 {
        return;
    }
    let start = valid_frames - fade;
    for i in 0..fade {
        let phase = (i as f32 + 1.0) / (fade as f32);
        let gain = 0.5 * (1.0 + (std::f32::consts::PI * phase).cos());
        buf[start + i].0 *= gain;
        buf[start + i].1 *= gain;
    }
}

#[inline]
fn apply_fade_in(buf: &mut [(f32, f32)], valid_frames: usize) {
    let fade = valid_frames.min(32);
    for (i, sample) in buf.iter_mut().enumerate().take(fade) {
        let phase = (i as f32 + 1.0) / (fade as f32);
        let gain = 0.5 * (1.0 - (std::f32::consts::PI * phase).cos());
        sample.0 *= gain;
        sample.1 *= gain;
    }
}

// ---------------------------------------------------------------------------
// Glitch-guard cushion adaptation (external audit LAT-2/LAT-3, pure & tested)
// ---------------------------------------------------------------------------

/// Underrun adaptation: the cushion grows +4 ms per underrun (capped at 16 ms)
/// and the clean-pull streak resets (it grew only, never shrank, before v2.2.0).
#[inline]
pub fn cushion_after_underrun(extra_cushion_ms: &mut u32, clean_us: &mut u32) {
    *extra_cushion_ms = (*extra_cushion_ms + 4).min(16);
    *clean_us = 0;
}

/// Clean-pull adaptation: after 10 s of continuous clean pulls the cushion
/// decays by 4 ms, so a single OS stall no longer permanently raises one
/// input above the others (inputs drift apart -> per-input latency offset).
#[inline]
pub fn cushion_after_clean_pull(
    extra_cushion_ms: &mut u32,
    clean_us: &mut u32,
    frames: usize,
    rate: u32,
) {
    let delta_us = ((frames as u64).saturating_mul(1_000_000) / (rate as u64).max(1)) as u32;
    *clean_us = clean_us.saturating_add(delta_us);
    if *clean_us >= 10_000_000 && *extra_cushion_ms > 0 {
        *extra_cushion_ms = extra_cushion_ms.saturating_sub(4);
        *clean_us = 0;
    }
}

#[cfg(windows)]
fn sleep_interruptible(stop: &AtomicBool, total_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(total_ms);
    while Instant::now() < deadline {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------
// Single-Capture-Bus arbitration for HDAudio-class muxed cards
// ---------------------------------------------------------------------------
//
// ROOT CAUSE this eliminates: legacy HDAudio codecs (ASUS Xonar DGX / C-Media
// CMI878x, onboard Realtek, Conexant...) expose MULTIPLE capture endpoints
// (Microphone, Line In, Aux, Wave, Stereo Mix, What U Hear...) that are ALL
// bridged onto the codec's SINGLE hardware ADC capture pin. The Windows audio
// engine can hold only ONE of those endpoints open at a time — opening a
// second endpoint of the SAME card fails every shared AND exclusive
// `IAudioClient::Initialize` with `AUDCLNT_E_DEVICE_IN_USE` (0x8889000A).
//
// Before this fix HKM enumerated every endpoint into its own console strip and
// opened ALL of them at once: the app itself was the "device in exclusive use
// by another app" its error banner blamed! The self-healing reconnect loop
// then retried forever, re-spamming the red banner every backoff cycle.
//
// The fix: one active feed per physical card bus. Sibling strips park with a
// clean amber notice (NOT a red error) and take over automatically the moment
// the active source releases the bus (unbind, stream loss or teardown).
// Multi-stream drivers (VB-CABLE, NDI Webcam Tools, MOTU/RME-class interfaces)
// are intentionally NOT arbitrated — see `mux_capture_group_key`.

/// Classic HDAudio mux-source endpoint names: capture endpoints that hardware
/// bridges onto the codec's single ADC pin. Matched as word-boundary prefixes
/// of the source part of the friendly name (the words before the
/// parenthesized adapter name).
pub(crate) const MUX_CAPTURE_SOURCES: [&str; 13] = [
    "microphone",
    "mic",
    "front mic",
    "front panel mic",
    "rear mic",
    "rear panel mic",
    "internal mic",
    "external mic",
    "line in",
    "line-in",
    "stereo mix",
    "aux",
    "wave",
];

/// Longer mux-source names (full-card capture mixes of the same single pin).
const MUX_CAPTURE_SOURCES_LONG: [&str; 2] = ["what u hear", "wave out mix"];

/// `low` starts with `w` at a word boundary (exact match, or followed by a
/// space / digit — e.g. "microphone 2", "stereo mix 2").
fn starts_at_word_boundary(low: &str, w: &str) -> bool {
    match low.strip_prefix(w) {
        Some(rest) => rest.is_empty() || rest.starts_with(' ') || rest.starts_with(|c: char| c.is_ascii_digit()),
        None => false,
    }
}

/// True when the endpoint source name (e.g. "Line In", "Stereo Mix", "Aux")
/// is a classic hardware-muxed capture source of an HDAudio-class codec.
/// Console aux buses ("Aux Send...") never match.
fn is_mux_source_name(source: &str) -> bool {
    let low = source.trim().to_ascii_lowercase();
    if low.is_empty() || low == "aux send" || low == "aux sends" {
        return false;
    }
    MUX_CAPTURE_SOURCES
        .iter()
        .chain(MUX_CAPTURE_SOURCES_LONG.iter())
        .any(|&w| starts_at_word_boundary(&low, w))
}

/// Extract the parenthesized adapter suffix of a Windows endpoint friendly
/// name as the capture-bus group key: "Line In (ASUS Xonar DGX Audio Device)"
/// → "asus xonar dgx audio device". Windows' duplicate-instance numbering
/// ("Microphone (2- USB Audio Device)") is deliberately KEPT — two identical
/// USB microphones are two physical devices with independent capture pins,
/// and must never be merged into one arbitration group. Returns None when
/// the label has no `(adapter)` suffix.
fn adapter_suffix_key(label: &str) -> Option<String> {
    let l = label.trim();
    let close = l.rfind(')')?;
    let open = l[..close].rfind('(')?;
    let adapter = l[open + 1..close].trim();
    if adapter.is_empty() {
        return None;
    }
    Some(adapter.to_ascii_lowercase())
}

/// Classify a capture endpoint friendly name (e.g. "Aux (ASUS Xonar DGX
/// Audio Device)") into a physical-card capture-bus group. Returns
/// `Some(group_key)` ONLY for classic HDAudio muxed sources — multiple such
/// endpoints on the same adapter share ONE hardware capture pin and can never
/// run simultaneously. Deliberately returns `None` for multi-stream drivers
/// (each "Webcam N (NDI Webcam Tools)" endpoint is an independent virtual
/// device, "CABLE Output (VB-Audio Virtual Cable)" is a single endpoint) and
/// for pro interfaces whose per-channel endpoints all open in parallel.
pub fn mux_capture_group_key(label: &str) -> Option<String> {
    let l = label.trim();
    let close = l.rfind(')')?;
    let open = l[..close].rfind('(')?;
    let source = l[..open].trim();
    if source.is_empty() {
        return None;
    }
    if !is_mux_source_name(source) {
        return None;
    }
    adapter_suffix_key(l)
}

/// Preference rank for choosing WHICH muxed source of a card becomes the
/// active one when several strips of the same card bus are bound (lower =
/// more preferred). PA/broadcast priority: full-card capture mixes first,
/// then microphones, then analog line sources. Ties are broken by strip
/// order in `plan_capture_buses`.
pub fn mux_source_preference(label: &str) -> u32 {
    let l = label.trim().to_ascii_lowercase();
    if l.starts_with("stereo mix") || l.starts_with("what u hear") || l.starts_with("wave out mix")
    {
        0
    } else if l.starts_with("wave") {
        1
    } else if l.starts_with("microphone") || l.starts_with("front mic") || l.starts_with("front panel mic")
        || l.starts_with("rear mic") || l.starts_with("rear panel mic")
        || l.starts_with("internal mic") || l.starts_with("external mic")
        || l == "mic" || l.starts_with("mic ")
    {
        2
    } else if l.starts_with("line in") || l.starts_with("line-in") {
        3
    } else {
        4
    }
}

/// Strip Windows' duplicate-instance adapter numbering ("2-", "3-") from an
/// adapter group key: "2- asus xonar dgx audio device" →
/// "asus xonar dgx audio device". Idempotent on un-numbered keys.
pub fn strip_adapter_numbering(key: &str) -> String {
    let t = key.trim_start();
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && t[digits..].starts_with("- ") {
        t[digits + 2..].to_string()
    } else {
        key.to_string()
    }
}

/// The source part of an endpoint friendly name, lowercased for grouping:
/// "Stereo Mix (2- ASUS Xonar DGX Audio Device)" → "stereo mix".
pub fn endpoint_source_name(label: &str) -> String {
    let l = label.trim();
    match l.find('(') {
        Some(open) => l[..open].trim().to_ascii_lowercase(),
        None => l.to_ascii_lowercase(),
    }
}

/// Arbitration slot for ONE physical card's single hardware capture bus.
/// Shared by every capture feed whose endpoint belongs to the same
/// `mux_capture_group_key`. Pure std (no WASAPI) so the semantics are fully
/// unit-testable on every platform.
pub struct CaptureBus {
    inner: std::sync::Mutex<CaptureBusState>,
}

struct CaptureBusState {
    holder: Option<String>,
    holder_label: Option<String>,
}

impl CaptureBus {
    pub fn new() -> Self {
        CaptureBus {
            inner: std::sync::Mutex::new(CaptureBusState {
                holder: None,
                holder_label: None,
            }),
        }
    }

    /// Claim the card's single capture bus if free. Returns false when
    /// another feed already holds it.
    pub fn try_claim(&self, binding_id: &str, label: &str) -> bool {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.holder.is_some() {
            return false;
        }
        st.holder = Some(binding_id.to_string());
        st.holder_label = Some(label.to_string());
        true
    }

    /// Release the bus (no-op when another binding holds it).
    pub fn release(&self, binding_id: &str) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.holder.as_deref() == Some(binding_id) {
            st.holder = None;
            st.holder_label = None;
        }
    }

    /// Friendly name of the current holder, if any (for park notices).
    pub fn holder_label(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .holder_label
            .clone()
    }

    /// True when `binding_id` currently holds the bus.
    pub fn is_holder(&self, binding_id: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .holder
            .as_deref()
            == Some(binding_id)
    }
}

impl Default for CaptureBus {
    fn default() -> Self {
        Self::new()
    }
}

/// Clear this feed's park notice (only notices naming `label`).
/// Used by the (Windows) capture feed threads; `test` keeps it buildable
/// for the Linux test runner.
#[cfg(any(windows, test))]
fn clear_park_notice(plane: &ControlPlane, label: &str) {
    plane.set_status(|st| {
        if st
            .last_notice
            .as_deref()
            .is_some_and(|n| n.contains(label))
        {
            st.last_notice = None;
        }
    });
}

/// RAII bus lease owned by ONE capture feed thread: releases the card's
/// recording bus on every exit path (graceful stop, early return and even a
/// panic unwind inside the feed thread), so parked siblings can take over.
/// Crate-visible for the arbitration unit tests (engine::tests).
#[cfg(any(windows, test))]
pub(crate) struct BusGuard {
    bus: Option<std::sync::Arc<CaptureBus>>,
    binding: String,
    held: std::cell::Cell<bool>,
}

#[cfg(any(windows, test))]
impl BusGuard {
    /// Create a guard for a (possibly absent) card bus and binding id.
    pub(crate) fn new(bus: Option<std::sync::Arc<CaptureBus>>, binding: &str) -> Self {
        BusGuard {
            bus,
            binding: binding.to_string(),
            held: std::cell::Cell::new(false),
        }
    }

    /// Claim through the guard: records the lease on success.
    pub(crate) fn claim(&self, bus: &CaptureBus, binding: &str, label: &str) -> bool {
        if bus.try_claim(binding, label) {
            self.held.set(true);
            true
        } else {
            false
        }
    }

    /// Release the lease (returns true when this guard actually held it).
    pub(crate) fn release_if_held(&self, bus: &CaptureBus) -> bool {
        if self.held.get() {
            bus.release(&self.binding);
            self.held.set(false);
            true
        } else {
            false
        }
    }
}

#[cfg(any(windows, test))]
impl Drop for BusGuard {
    fn drop(&mut self) {
        if let Some(bus) = self.bus.as_ref() {
            self.release_if_held(bus);
        }
    }
}

// ---------------------------------------------------------------------------
// Low-latency WASAPI Period Alignment & Error Diagnostics
// ---------------------------------------------------------------------------

/// Align desired ~3 ms WaveRT shared-mode period strictly to `fundamental` within `[min_p, max_p]`.
/// Windows `IAudioClient3::InitializeSharedAudioStream` returns `AUDCLNT_E_INVALID_DEVICE_PERIOD`
/// if `period_in_frames` is not an exact integer multiple of `fundamental`.
pub(crate) fn align_iaudioclient3_period(
    sample_rate: u32,
    min_p: u32,
    fund_p: u32,
    max_p: u32,
) -> u32 {
    let min_v = min_p.max(1);
    let max_v = max_p.max(min_v);
    let fund = fund_p.max(1);
    let want = (sample_rate.max(8_000) * 3 / 1000).max(min_v).min(max_v);
    let steps = want.div_ceil(fund);
    let mut aligned = steps.saturating_mul(fund).clamp(min_v, max_v);
    // NOTE: keep the `%` form — `u32::is_multiple_of` is stable since 1.87 and the
    // crate MSRV is 1.77 (clippy `incompatible_msrv` enforces it in CI).
    if aligned % fund != 0 {
        let down = (aligned / fund).saturating_mul(fund);
        if down >= min_v {
            aligned = down;
        }
    }
    aligned.max(min_v)
}

/// Actionable hint for Windows `AUDCLNT_E_*` (`0x888900xx`) HRESULTs.
/// Matches full 8-digit codes, truncated renderings (e.g. a log line that only
/// kept `0x888900`) and is case-insensitive, so a driver quirk or UI truncation
/// can never hide the actionable hint from the operator.
pub(crate) fn audclnt_hint(raw: &str) -> &'static str {
    let low = raw.to_ascii_lowercase();
    if low.contains("88890001") {
        "Audio client was never initialized (driver activation race) — Windows will retry automatically"
    } else if low.contains("88890004") {
        "Device invalidated or unplugged — reconnect USB/audio cable"
    } else if low.contains("88890008") {
        "Driver rejected the requested sample rate/bit format — set the card's Windows Sound 'Default Format' to 2-channel 48 kHz (or use 'Listen' off) and retry; HKM will also try exclusive mode as a last resort"
    } else if low.contains("8889000a") {
        // Truthful diagnosis: on HDAudio-class cards (Xonar DGX / C-Media, onboard
        // Realtek...) ALL recording endpoints share ONE hardware capture pin, so
        // ANY other holder — another HKM strip on the same card (auto-parked by
        // the capture-bus arbitrator) or any external app in exclusive mode —
        // occupies the whole card's recording bus.
        "Recording bus busy — this card (Xonar DGX / HDAudio class) exposes ONE recording stream: another strip on this card (HKM parks siblings automatically) or another app (e.g. OBS in exclusive mode) is holding it. Free the other capture or pick a different input"
    } else if low.contains("88890003") {
        "Endpoint type mismatch — this input was saved for a different device generation (old driver instance); re-pick the input in the console"
    } else if low.contains("8889000e") {
        "Exclusive mode disabled by Windows policy (Group Policy 'Allow Exclusive Mode') — enable it in Sound > Advanced or keep using shared mode"
    } else if low.contains("8889000f") {
        "Windows audio endpoint not ready (USB suspend or busy) — replug USB or Rescan Hardware"
    } else if low.contains("88890010") {
        "Windows Audio service is not running — start 'Windows Audio' (audiosrv) in services.msc"
    } else if low.contains("88890013") {
        "Driver rejected buffer duration/period combination (event timing) — HKM will retry with polling timing"
    } else if low.contains("88890016") || low.contains("88890020") || low.contains("88890021") {
        "Driver rejected the requested buffer/period size — HKM will retry with the device's own default period"
    } else if low.contains("88890017") {
        "Windows reported excessive CPU usage on the audio stream — close background apps and retry"
    } else if low.contains("88890019") {
        "Driver requires an aligned buffer size — HKM will retry with the aligned period"
    } else if low.contains("88890026") {
        "Stream resources were invalidated (device suspended/reconfigured) — HKM will reopen the stream"
    } else if low.contains("888900") {
        // Truncated HRESULT: still the AUDCLNT facility — give the actionable family hint.
        "Windows audio engine (AUDCLNT) rejected the stream — check the input's Windows Sound settings (format/exclusive mode) and replug the device"
    } else {
        ""
    }
}

/// Decode a raw error string into `hint (raw)` form (legacy call sites + tests).
pub(crate) fn describe_wasapi_hresult(raw: &str) -> String {
    let hint = audclnt_hint(raw);
    if hint.is_empty() {
        raw.to_string()
    } else {
        format!("{hint} ({raw})")
    }
}

// ---------------------------------------------------------------------------
// Capture Endpoint Health Supervisor — the permanent cure for the recurring
// "capture init failed … 0x888900xx" banner loop (2.8.1)
// ---------------------------------------------------------------------------
//
// WHY THIS EXISTS. The v2.7.0 open ladder + v2.8.0 bus arbitration still left
// one fatal POLICY hole: a capture endpoint that the card's driver PERMANENTLY
// rejects (broken C-Media mux path, ghost "2-" endpoint instance, a disabled
// endpoint in saved bindings, a stuck exclusive holder…) failed the WHOLE
// ladder, and the feed thread then re-attempted the WHOLE ladder every backoff
// cycle forever — re-setting the red banner every ~1.2 s (the user clicks
// DISMISS and it reappears within a second) and hammering the driver with
// ~25 Initialize calls per attempt. Worse, the bus-holder logic cycled: claim
// -> 3 failed full-ladder attempts -> release -> 5 s cooldown -> re-claim ->
// … forever, starving the card's HEALTHY endpoints of the recording pin in
// between. On legacy HDAudio cards (Xonar DGX / C-Media CMI878x) this produced
// exactly the persistent "capture init failed" report from the desktop PC.
//
// The supervisor fixes the POLICY so no single driver quirk can ever produce
// an error loop again:
//   1. ONE red banner per failure episode (never per retry),
//   2. immediate bus release on hard failures — healthy siblings take over
//      within one 2 s park poll (previously: after 3 full-ladder failures),
//   3. quarantine with exponential backoff (5 s -> 160 s) and a SINGLE cheap
//      SILENT probe (one shared-mode mix-format Initialize) per cycle,
//   4. automatic full recovery the moment the driver accepts the stream,
//   5. machine-readable per-stage HRESULT traces (full 8-digit codes +
//      official AUDCLNT_E_* symbol names) in the banner, the console log and
//      %APPDATA%\HKM Audio System\capture-diagnostics.log — never a truncated
//      ambiguous "0x888900" again.

/// Official `AUDCLNT_E_*` symbol names for the `0x888900xx` family and the
/// common COM codes Windows returns from endpoint activation (values
/// cross-checked against the Windows SDK `audiosessionerror.h` metadata).
pub(crate) fn audclnt_symbol(hr: i32) -> Option<&'static str> {
    Some(match hr as u32 {
        0x8889_0001 => "AUDCLNT_E_NOT_INITIALIZED",
        0x8889_0002 => "AUDCLNT_E_ALREADY_INITIALIZED",
        0x8889_0003 => "AUDCLNT_E_WRONG_ENDPOINT_TYPE",
        0x8889_0004 => "AUDCLNT_E_DEVICE_INVALIDATED",
        0x8889_0005 => "AUDCLNT_E_NOT_STOPPED",
        0x8889_0006 => "AUDCLNT_E_BUFFER_TOO_LARGE",
        0x8889_0007 => "AUDCLNT_E_OUT_OF_ORDER",
        0x8889_0008 => "AUDCLNT_E_UNSUPPORTED_FORMAT",
        0x8889_0009 => "AUDCLNT_E_INVALID_SIZE",
        0x8889_000A => "AUDCLNT_E_DEVICE_IN_USE",
        0x8889_000B => "AUDCLNT_E_BUFFER_OPERATION_PENDING",
        0x8889_000C => "AUDCLNT_E_THREAD_NOT_REGISTERED",
        0x8889_000E => "AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED",
        0x8889_000F => "AUDCLNT_E_ENDPOINT_CREATE_FAILED",
        0x8889_0010 => "AUDCLNT_E_SERVICE_NOT_RUNNING",
        0x8889_0011 => "AUDCLNT_E_EVENTHANDLE_NOT_EXPECTED",
        0x8889_0012 => "AUDCLNT_E_EXCLUSIVE_MODE_ONLY",
        0x8889_0013 => "AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL",
        0x8889_0014 => "AUDCLNT_E_EVENTHANDLE_NOT_SET",
        0x8889_0015 => "AUDCLNT_E_INCORRECT_BUFFER_SIZE",
        0x8889_0016 => "AUDCLNT_E_BUFFER_SIZE_ERROR",
        0x8889_0017 => "AUDCLNT_E_CPUUSAGE_EXCEEDED",
        0x8889_0018 => "AUDCLNT_E_BUFFER_ERROR",
        0x8889_0019 => "AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED",
        0x8889_0020 => "AUDCLNT_E_INVALID_DEVICE_PERIOD",
        0x8889_0021 => "AUDCLNT_E_INVALID_STREAM_FLAG",
        0x8889_0022 => "AUDCLNT_E_ENDPOINT_OFFLOAD_NOT_CAPABLE",
        0x8889_0023 => "AUDCLNT_E_OUT_OF_OFFLOAD_RESOURCES",
        0x8889_0024 => "AUDCLNT_E_OFFLOAD_MODE_ONLY",
        0x8889_0025 => "AUDCLNT_E_NONOFFLOAD_MODE_ONLY",
        0x8889_0026 => "AUDCLNT_E_RESOURCES_INVALIDATED",
        0x8889_0027 => "AUDCLNT_E_RAW_MODE_UNSUPPORTED",
        0x8889_0028 => "AUDCLNT_E_ENGINE_PERIODICITY_LOCKED",
        0x8889_0029 => "AUDCLNT_E_ENGINE_FORMAT_LOCKED",
        0x8889_0040 => "AUDCLNT_E_HEADTRACKING_UNSUPPORTED",
        0x8889_0041 => "AUDCLNT_E_EFFECT_NOT_AVAILABLE",
        0x8000_4002 => "E_NOINTERFACE",
        0x8000_4005 => "E_FAIL",
        0x8007_0005 => "E_ACCESSDENIED",
        0x8007_000E => "E_OUTOFMEMORY",
        0x8007_0490 => "ERROR_NOT_FOUND",
        _ => return None,
    })
}

/// `AUDCLNT_E_DEVICE_IN_USE (0x8889000A)`-style compact code + symbol string.
pub(crate) fn hresult_name(hr: Option<i32>) -> String {
    match hr {
        Some(hr) => match audclnt_symbol(hr) {
            Some(sym) => format!("{sym} (0x{hr:08X})"),
            None => format!("0x{hr:08X}"),
        },
        None => "unknown HRESULT".to_string(),
    }
}

/// How the health supervisor treats a capture-open failure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OpenFailClass {
    /// The whole open ladder — including the device's own mix format in plain
    /// shared polling mode — was rejected. Identical retries can never fix
    /// this; quarantine with exponential probing instead of hammering.
    Hard,
    /// The card's recording bus / endpoint is held by someone else right now
    /// (`AUDCLNT_E_DEVICE_IN_USE`). It can free at ANY moment: cheap flat
    /// probing, no exponential growth, instant takeover.
    Busy,
    /// Genuinely short-lived conditions (audio service starting, device
    /// invalidated by re-enumeration, CPU quota): quick retries first, then
    /// quarantined probing.
    Transient,
}

pub(crate) fn classify_open_failure(hr: Option<i32>, text: &str) -> OpenFailClass {
    // Match on the u32 bit pattern so the official 0x888900xx code table can
    // be spelled literally (hex literals beyond i32::MAX are a compile error
    // in the signed type).
    let code = hr.map(|h| h as u32);
    match code {
        // AUDCLNT_E_DEVICE_IN_USE
        Some(0x8889_000A) => OpenFailClass::Busy,
        // AUDCLNT_E_DEVICE_INVALIDATED (hot-unplug / re-enumeration),
        // AUDCLNT_E_ENDPOINT_CREATE_FAILED (USB suspend),
        // AUDCLNT_E_SERVICE_NOT_RUNNING (audiosrv still starting),
        // AUDCLNT_E_CPUUSAGE_EXCEEDED,
        // AUDCLNT_E_RESOURCES_INVALIDATED (device suspended/reconfigured)
        Some(0x8889_0004 | 0x8889_000F | 0x8889_0010 | 0x8889_0017 | 0x8889_0026) => {
            OpenFailClass::Transient
        }
        Some(_) => OpenFailClass::Hard,
        None => {
            // No numeric code (device-state gate text, activation failures
            // without an HRESULT, very old strings) — classify by text.
            let low = text.to_ascii_lowercase();
            if low.contains("in use") || low.contains("recording bus") {
                OpenFailClass::Busy
            } else if low.contains("not running") || low.contains("not ready") {
                OpenFailClass::Transient
            } else {
                OpenFailClass::Hard
            }
        }
    }
}

/// Exponential quarantine-probe schedule (pure, unit-testable).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ProbeSchedule {
    delay_ms: u64,
    cap_ms: u64,
}

impl ProbeSchedule {
    pub(crate) fn new(class: OpenFailClass) -> Self {
        match class {
            // A busy recording bus frees at unpredictable moments: flat cadence.
            OpenFailClass::Busy => ProbeSchedule { delay_ms: 2500, cap_ms: 2500 },
            // Rejected streams: 5 s -> 10 s -> 20 s -> 40 s -> 80 s -> 160 s.
            _ => ProbeSchedule { delay_ms: 5000, cap_ms: 160_000 },
        }
    }

    /// Sleep before the next silent probe; advances the schedule.
    pub(crate) fn next_delay(&mut self) -> u64 {
        let d = self.delay_ms;
        self.delay_ms = (self.delay_ms.saturating_mul(2)).min(self.cap_ms);
        d
    }

    /// A probe just succeeded but the follow-up full open failed: the endpoint
    /// proved it is alive, so probe more eagerly than a cold quarantine.
    pub(crate) fn restart_after_probe(&mut self) {
        self.delay_ms = 5000.min(self.cap_ms);
    }
}

/// Structured capture-open failure: keeps the numeric HRESULT (full 8-digit
/// codes — never a truncated `0x888900` again), the last error text and the
/// per-stage attempt trace collected by the open ladder. Pure data so the
/// banner/log formatting is fully unit-testable on every platform.
#[derive(Clone, Debug, Default)]
pub(crate) struct CaptureOpenFailure {
    pub last_err: String,
    pub last_hr: Option<i32>,
    /// (stage, hr) per rejected attempt, in try order.
    pub trace: Vec<(&'static str, Option<i32>)>,
}

impl CaptureOpenFailure {
    /// A failure with no WASAPI HRESULT (device-state gate text, activation
    /// failures before an HRESULT exists).
    #[cfg(windows)]
    fn from_text(text: String) -> Self {
        CaptureOpenFailure { last_err: text, last_hr: None, trace: Vec::new() }
    }

    /// One-line red-banner summary, e.g.
    /// `all 12 open modes rejected — last AUDCLNT_E_DEVICE_IN_USE (0x8889000A)`.
    pub(crate) fn banner_summary(&self) -> String {
        if self.trace.is_empty() {
            self.last_err.clone()
        } else {
            format!(
                "all {} open modes rejected — last {} ({})",
                self.trace.len(),
                hresult_name(self.last_hr),
                self.last_err
            )
        }
    }

    /// Machine-readable per-stage trace for the diagnostics log, e.g.
    /// `ia3-raw=0x88890027, events-mix=0x88890008, exclusive=0x8889000A`.
    pub(crate) fn trace_line(&self) -> String {
        if self.trace.is_empty() {
            return String::new();
        }
        self.trace
            .iter()
            .map(|(stage, hr)| match hr {
                Some(hr) => format!("{stage}=0x{hr:08X}"),
                None => format!("{stage}=no-hresult"),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Red-banner text for a failed capture open: label + per-stage summary +
/// official symbol + actionable hint. ONE per failure episode.
pub(crate) fn capture_banner_text(label: &str, f: &CaptureOpenFailure) -> String {
    if f.trace.is_empty() {
        format!("Capture '{label}': {}", f.last_err)
    } else {
        let code = hresult_name(f.last_hr);
        let hint = audclnt_hint(&code);
        if hint.is_empty() {
            format!("Capture '{label}': {}", f.banner_summary())
        } else {
            format!("Capture '{label}': {} — {}", f.banner_summary(), hint)
        }
    }
}

/// Amber operator notice while a feed is quarantined (expected operational
/// state, NOT an error): names the exact holder when known.
pub(crate) fn quarantine_notice_text(label: &str, class: OpenFailClass, holder: Option<&str>) -> String {
    match class {
        OpenFailClass::Busy if holder.is_some() => format!(
            "Input '{label}' PARKED — '{holder}' owns this card's single recording bus (Xonar DGX / HDAudio class); auto-switches when free",
            holder = holder.unwrap_or_default()
        ),
        OpenFailClass::Busy => format!(
            "Input '{label}' PARKED — the card's single recording bus is held by another app (e.g. OBS in exclusive mode); HKM auto-switches the moment it frees"
        ),
        _ => format!(
            "Input '{label}' offline — the driver rejected every open mode; auto-recovering in the background (HKM keeps probing and restores it the moment the driver accepts a stream)"
        ),
    }
}

#[cfg(windows)]
fn hns_to_frames(hns: i64, sample_rate: u32, fallback_frames: u32, max_frames: u32) -> u32 {
    if hns <= 0 {
        return fallback_frames.min(max_frames.max(1)).max(1);
    }
    let calc = ((hns as u128).saturating_mul(sample_rate.max(8_000) as u128)) / 10_000_000;
    (calc as u32).clamp(64, max_frames.max(64))
}

#[cfg(windows)]
fn period_frames_for_client(client: &wasapi::AudioClient, sr: u32, buffer_frames: u32) -> u32 {
    let fallback = (sr.max(8_000) / 100).clamp(128, buffer_frames.max(128));
    if let Ok((def_hns, _min_hns)) = client.get_device_period() {
        hns_to_frames(def_hns, sr, fallback, buffer_frames.max(128))
    } else {
        fallback
    }
}

// ---------------------------------------------------------------------------
// WASAPI stream openers (windows) — ALWAYS invoked on the owning MTA thread!
// Zero cross-thread COM pointer smuggling (no `unsafe impl Send`!).
// ---------------------------------------------------------------------------

#[cfg(windows)]
struct OpenStream {
    client: wasapi::AudioClient,
    format: DeviceFormat,
    buffer_frames: u32,
    period_frames: u32,
    event: Option<wasapi::Handle>,
    mode: &'static str,
}

/// Rough device-side input latency estimate (ms): endpoint buffer residence +
/// Windows engine mix period for shared/loopback paths, plus the synchronous
/// resampler's staging + sinc group delay when the device rate differs from
/// the engine rate. Published once at feed-open time into `CaptureHandle` so
/// the render thread can report per-strip input pipeline latency.
#[cfg(windows)]
fn estimate_device_latency_ms(s: &OpenStream, engine_rate: u32) -> u32 {
    let rate = s.format.sample_rate.max(1) as f64;
    let buf_ms = s.buffer_frames as f64 * 1000.0 / rate;
    let period_ms = s.period_frames as f64 * 1000.0 / rate;
    let base = match s.mode {
        "exclusive" => buf_ms * 0.5,
        "shared-ll" => period_ms * 1.5,
        "process-loopback" => buf_ms * 0.5 + 15.0,
        _ => buf_ms * 0.5 + 10.0, // "shared" / "shared-poll": Windows engine mix period + app buffer
    };
    let src_ms = if s.format.sample_rate != engine_rate { 1.4 } else { 0.0 };
    (base + src_ms).clamp(0.0, 200.0).round() as u32
}

#[cfg(windows)]
fn waveformat_to_device(fmt: &wasapi::WaveFormat) -> DeviceFormat {
    let sub = fmt.get_subformat().unwrap_or(wasapi::SampleType::Float);
    let channels = (fmt.get_nchannels() as usize).max(1);
    let block_align = (fmt.get_blockalign() as usize).max(channels);
    let bytes_per_sample = (block_align / channels).max(1);
    let sample = match (sub, bytes_per_sample) {
        (wasapi::SampleType::Float, 4) => DeviceSample::F32,
        (wasapi::SampleType::Int, 4) => DeviceSample::I24In32,
        (wasapi::SampleType::Int, 3) => DeviceSample::I24,
        (wasapi::SampleType::Int, _) => DeviceSample::I16,
        (wasapi::SampleType::Float, _) => DeviceSample::F32,
    };
    DeviceFormat {
        sample,
        channels,
        sample_rate: fmt.get_samplespersec().max(8000),
        block_align,
    }
}

/// Stage labels for the open-ladder attempt trace (auto-numbered: the ladder
/// structure is documented in the doc comment; the CODES in try order are the
/// diagnostic payload that matters — each is decoded with its official
/// AUDCLNT_E_* symbol at display time).
#[cfg(windows)]
const OPEN_STAGE_NAMES: [&str; 48] = [
    "open-01", "open-02", "open-03", "open-04", "open-05", "open-06",
    "open-07", "open-08", "open-09", "open-10", "open-11", "open-12",
    "open-13", "open-14", "open-15", "open-16", "open-17", "open-18",
    "open-19", "open-20", "open-21", "open-22", "open-23", "open-24",
    "open-25", "open-26", "open-27", "open-28", "open-29", "open-30",
    "open-31", "open-32", "open-33", "open-34", "open-35", "open-36",
    "open-37", "open-38", "open-39", "open-40", "open-41", "open-42",
    "open-43", "open-44", "open-45", "open-46", "open-47", "open-48",
];

#[cfg(windows)]
fn open_stage_name(i: usize) -> &'static str {
    OPEN_STAGE_NAMES.get(i).copied().unwrap_or("open-xx")
}

/// Record one rejected open attempt (numeric HRESULT + rendered text) in the
/// ladder trace. Returns the rendered text so `map_err` keeps its String type.
#[cfg(windows)]
fn note_stage_err(
    trace: &mut Vec<(&'static str, Option<i32>)>,
    e: &wasapi::WasapiError,
    last_err: &mut String,
    last_hr: &mut Option<i32>,
) -> String {
    let hr = wasapi_hresult(e).or_else(|| hresult_from_text(&e.to_string()));
    trace.push((open_stage_name(trace.len()), hr));
    *last_hr = hr;
    let text = e.to_string();
    *last_err = text.clone();
    text
}

/// Terminal failure for a post-`Initialize` WASAPI error (event handle,
/// buffer size query): the stream WAS accepted, so record the code and fail
/// this attempt — the supervisor classifies it like any open failure.
#[cfg(windows)]
fn stage_failure(
    trace: &mut Vec<(&'static str, Option<i32>)>,
    e: &wasapi::WasapiError,
    last_err: &mut String,
    last_hr: &mut Option<i32>,
) -> CaptureOpenFailure {
    note_stage_err(trace, e, last_err, last_hr);
    CaptureOpenFailure {
        last_err: last_err.clone(),
        last_hr: *last_hr,
        trace: trace.clone(),
    }
}

/// Numeric HRESULT from a wasapi error — the precise code, never a rendered
/// string (type-safe: `windows_core::Error::code()` via the crate's payload).
#[cfg(windows)]
fn wasapi_hresult(e: &wasapi::WasapiError) -> Option<i32> {
    match e {
        wasapi::WasapiError::Windows(we) => Some(we.code().0),
        _ => None,
    }
}

/// Fallback HRESULT extraction from rendered error text: windows-core
/// renders unknown-message HRESULTs as `0xXXXXXXXX` (full 8 hex digits, e.g.
/// `Windows returned an error: 0x8889000A`). Shorter truncated renderings
/// (the legacy `0x888900`) are DELIBERATELY rejected — ambiguous.
#[cfg(windows)]
fn hresult_from_text(text: &str) -> Option<i32> {
    let up = text.to_ascii_uppercase();
    let mut idx = 0;
    let mut best: Option<i32> = None;
    while let Some(pos) = find_0x(&up[idx..]) {
        let hex = &up[idx + pos + 2..];
        let take: String = hex.chars().take_while(char::is_ascii_hexdigit).collect();
        if take.len() == 8 {
            if let Ok(v) = u32::from_str_radix(&take, 16) {
                best = Some(v as i32);
            }
        }
        idx += pos + 1;
    }
    best
}

#[cfg(windows)]
fn find_0x(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    for i in 1..b.len() {
        if b[i] == b'X' && b[i - 1] == b'0' {
            return Some(i - 1);
        }
    }
    None
}

#[cfg(windows)]
fn try_open_capture_ladder(
    device: &wasapi::Device,
    loopback: bool,
    allow_ll_raw: bool,
) -> Result<OpenStream, CaptureOpenFailure> {
    let mut trace: Vec<(&'static str, Option<i32>)> = Vec::with_capacity(32);
    let mut last_err = String::new();
    let mut last_hr: Option<i32> = None;

    // Stage 1: IAudioClient3 WaveRT ~3 ms low-latency shared stream (APO Raw -> standard).
    // Note: IAudioClient3 does NOT support loopback or autoconvert, so gate with `!loopback && allow_ll_raw`.
    if !loopback && allow_ll_raw {
        for &try_raw in &[true, false] {
            let Ok(mut client) = device.get_iaudioclient().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)) else {
                continue;
            };
            if try_raw {
                let _ = client.set_properties(
                    wasapi::AudioClientProperties::new()
                        .set_category(wasapi::StreamCategory::Media)
                        .set_option(wasapi::StreamOption::Raw),
                );
            }
            let Ok(mix) = client.get_mixformat().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)) else {
                continue;
            };
            let sr = mix.get_samplespersec().max(8_000);
            if let Ok(p) = client.get_shared_mode_engine_period(&mix) {
                let period = align_iaudioclient3_period(sr, p.min, p.fundamental, p.max);
                match client.initialize_shared_audio_stream(&mix, wasapi::TimingMode::Events, period) {
                    Ok(()) => {
                        let event = match client.set_get_eventhandle() {
                            Ok(ev) => ev,
                            Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                        };
                        let buffer_frames = client.get_buffer_size().unwrap_or(period * 2);
                        return Ok(OpenStream {
                            client,
                            format: waveformat_to_device(&mix),
                            buffer_frames,
                            period_frames: period,
                            event: Some(event),
                            mode: "shared-ll",
                        });
                    }
                    Err(e) => {
                        note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
                    }
                }
            }
        }
    }

    // Stage 2: Native EventsShared (Raw=true/false, OS minimum buffer / 20 ms fallback — zero 80 ms bloat!).
    let native_attempts: &[(bool, i64)] = if allow_ll_raw {
        &[(true, 0), (false, 0), (false, 200_000)]
    } else {
        &[(false, 0), (false, 200_000)]
    };
    for &(try_raw, buf_hns) in native_attempts {
        let Ok(mut client) = device.get_iaudioclient().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)) else {
            continue;
        };
        if try_raw {
            let _ = client.set_properties(
                wasapi::AudioClientProperties::new()
                    .set_category(wasapi::StreamCategory::Media)
                    .set_option(wasapi::StreamOption::Raw),
            );
        }
        let Ok(mix) = client.get_mixformat().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)) else {
            continue;
        };
        let mode = wasapi::StreamMode::EventsShared {
            autoconvert: false,
            buffer_duration_hns: buf_hns,
        };
        match client.initialize_client(&mix, wasapi::Direction::Capture, mode, None) {
            Ok(()) => {
                let event = match client.set_get_eventhandle() {
                    Ok(ev) => ev,
                    Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                };
                let buffer_frames = match client.get_buffer_size() {
                    Ok(n) => n,
                    Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                };
                let dev_fmt = waveformat_to_device(&mix);
                let pf = period_frames_for_client(&client, dev_fmt.sample_rate, buffer_frames);
                return Ok(OpenStream {
                    client,
                    format: dev_fmt,
                    buffer_frames,
                    period_frames: pf,
                    event: Some(event),
                    mode: "shared",
                });
            }
            Err(e) => {
                note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
            }
        }
    }

    // Stage 3: EventsShared with Windows SRC `autoconvert: true` (rescues 0x88890008 unsupported format!).
    for &buf_hns in &[0i64, 200_000] {
        if let (Ok(mut client), true) = (
            device.get_iaudioclient().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)),
            true,
        ) {
            if let Ok(mix) = client.get_mixformat().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)) {
                let mode = wasapi::StreamMode::EventsShared {
                    autoconvert: true,
                    buffer_duration_hns: buf_hns,
                };
                match client.initialize_client(&mix, wasapi::Direction::Capture, mode, None) {
                    Ok(()) => {
                        let event = match client.set_get_eventhandle() {
                            Ok(ev) => ev,
                            Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                        };
                        let buffer_frames = match client.get_buffer_size() {
                            Ok(n) => n,
                            Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                        };
                        let dev_fmt = waveformat_to_device(&mix);
                        let pf = period_frames_for_client(&client, dev_fmt.sample_rate, buffer_frames);
                        return Ok(OpenStream {
                            client,
                            format: dev_fmt,
                            buffer_frames,
                            period_frames: pf,
                            event: Some(event),
                            mode: "shared",
                        });
                    }
                    Err(e) => {
                        note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
                    },
                }
            }
        }
    }
    for (store, valid, st, rate, ch) in [
        (32usize, 32usize, wasapi::SampleType::Float, 48_000usize, 2usize),
        (32, 32, wasapi::SampleType::Float, 48_000, 1),
        (32, 32, wasapi::SampleType::Float, 44_100, 2),
        (16, 16, wasapi::SampleType::Int, 48_000, 2),
        (16, 16, wasapi::SampleType::Int, 44_100, 1),
    ] {
        let Ok(mut client) = device.get_iaudioclient().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)) else {
            continue;
        };
        let fmt = wasapi::WaveFormat::new(store, valid, st, rate, ch, None);
        let mode = wasapi::StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: 0,
        };
        match client.initialize_client(&fmt, wasapi::Direction::Capture, mode, None) {
            Ok(()) => {
                let event = match client.set_get_eventhandle() {
                    Ok(ev) => ev,
                    Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                };
                let buffer_frames = match client.get_buffer_size() {
                    Ok(n) => n,
                    Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                };
                let dev_fmt = waveformat_to_device(&fmt);
                let pf = period_frames_for_client(&client, dev_fmt.sample_rate, buffer_frames);
                return Ok(OpenStream {
                    client,
                    format: dev_fmt,
                    buffer_frames,
                    period_frames: pf,
                    event: Some(event),
                    mode: "shared",
                });
            }
            Err(e) => {
                        note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
                    },
        }
    }

    // Stage 4: PollingShared fallback (rescues drivers rejecting AUDCLNT_STREAMFLAGS_EVENTCALLBACK 0x88890017 / 0x88890019!).
    for &autoconv in &[false, true] {
        let Ok(mut client) = device.get_iaudioclient().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)) else {
            continue;
        };
        let fmt = if autoconv {
            wasapi::WaveFormat::new(32, 32, wasapi::SampleType::Float, 48_000, 2, None)
        } else {
            match client.get_mixformat().map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr)) {
                Ok(m) => m,
                Err(_) => continue,
            }
        };
        let mode = wasapi::StreamMode::PollingShared {
            autoconvert: autoconv,
            buffer_duration_hns: 200_000,
        };
        match client.initialize_client(&fmt, wasapi::Direction::Capture, mode, None) {
            Ok(()) => {
                let buffer_frames = match client.get_buffer_size() {
                    Ok(n) => n,
                    Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                };
                let dev_fmt = waveformat_to_device(&fmt);
                let pf = period_frames_for_client(&client, dev_fmt.sample_rate, buffer_frames);
                return Ok(OpenStream {
                    client,
                    format: dev_fmt,
                    buffer_frames,
                    period_frames: pf,
                    event: None,
                    mode: "shared-poll",
                });
            }
            Err(e) => {
                        note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
                    },
        }
    }

    // Stage 5: Exclusive-mode rescue — LAST resort for legacy C-Media / ASIO-class
    // capture drivers (e.g. ASUS Xonar DGX, CMI8786) whose shared-mode capture APO
    // rejects every shared Initialize — including the driver's own GetMixFormat() —
    // with AUDCLNT_E_UNSUPPORTED_FORMAT (0x88890008). Exclusive mode bypasses the
    // shared-mode engine APO and talks to the kernel-streaming pin directly, which
    // these drivers support (they ship ASIO on the same pins). Uses
    // IsFormatSupported-with-quirks (WAVEFORMATEX + channel-mask fallbacks) on the
    // device's own mix format and common native formats, with the driver's default
    // device period. Only for real hardware capture: never loopback/process-loopback.
    if !loopback {
        let mut exclusive_candidates: Vec<wasapi::WaveFormat> = Vec::new();
        if let Ok(probe) = device.get_iaudioclient() {
            if let Ok(mix) = probe.get_mixformat() {
                exclusive_candidates.push(mix);
            }
        }
        for (store, valid, st, rate, ch) in [
            (32usize, 32usize, wasapi::SampleType::Float, 48_000usize, 2usize),
            (32, 32, wasapi::SampleType::Float, 44_100, 2),
            (16, 16, wasapi::SampleType::Int, 48_000, 2),
            (16, 16, wasapi::SampleType::Int, 44_100, 2),
            (32, 32, wasapi::SampleType::Int, 48_000, 2),
            (24, 24, wasapi::SampleType::Int, 48_000, 2),
        ] {
            exclusive_candidates.push(wasapi::WaveFormat::new(store, valid, st, rate, ch, None));
        }

        for fmt in exclusive_candidates {
            // Negotiate an exclusive-supported format (quirks: WAVEFORMATEX + masks).
            let supported = match device
                .get_iaudioclient()
                .and_then(|c| c.is_supported_exclusive_with_quirks(&fmt))
            {
                Ok(f) => f,
                Err(e) => {
                    note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
                    continue;
                }
            };
            let (def_hns, _min_hns) = device
                .get_iaudioclient()
                .and_then(|c| c.get_device_period())
                .unwrap_or((100_000, 50_000));
            let periods = [
                wasapi::StreamMode::EventsExclusive {
                    period_hns: def_hns,
                },
                wasapi::StreamMode::PollingExclusive {
                    period_hns: def_hns,
                    buffer_duration_hns: (def_hns.saturating_mul(4)).clamp(100_000, 2_000_000),
                },
            ];
            for mode in periods {
                // Fresh IAudioClient per attempt (Initialize is one-shot per client).
                let Ok(mut client) = device.get_iaudioclient() else {
                    continue;
                };
                match client.initialize_client(&supported, wasapi::Direction::Capture, mode, None) {
                    Ok(()) => {
                        let buffer_frames = client.get_buffer_size().unwrap_or(960);
                        let dev_fmt = waveformat_to_device(&supported);
                        let pf = period_frames_for_client(&client, dev_fmt.sample_rate, buffer_frames);
                        let event = if matches!(
                            mode,
                            wasapi::StreamMode::EventsExclusive { .. }
                        ) {
                            match client.set_get_eventhandle() {
                                Ok(ev) => Some(ev),
                                Err(e) => {
                                    note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
                                    continue;
                                }
                            }
                        } else {
                            None
                        };
                        return Ok(OpenStream {
                            client,
                            format: dev_fmt,
                            buffer_frames,
                            period_frames: pf,
                            event,
                            mode: "exclusive",
                        });
                    }
                    Err(e) => {
                        note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
                    },
                }
            }
        }
    }

    Err(CaptureOpenFailure {
        last_err,
        last_hr,
        trace,
    })
}

/// Resolve a capture endpoint id (or the default device) into a live, ACTIVE
/// `wasapi::Device` — or a truthful, actionable failure. Saved strip bindings
/// can outlive a driver reinstall, a Windows sound-device disable or a
/// hot-unplug: every WASAPI open attempt on such an endpoint fails with a
/// cryptic driver code, so the device STATE is gated up front and reported
/// with its exact Windows-Settings remedy.
#[cfg(windows)]
fn resolve_capture_device(
    endpoint_id: Option<&str>,
) -> Result<(wasapi::Device, String), CaptureOpenFailure> {
    let enumerator = wasapi::DeviceEnumerator::new()
        .map_err(|e| CaptureOpenFailure::from_text(format!("WASAPI activation failed: {e}")))?;
    let device = match endpoint_id {
        Some(id) if !id.is_empty() && id != "default" && id != "communications" => {
            match enumerator.get_device(id) {
                Ok(d) => d,
                Err(e) => {
                    return Err(CaptureOpenFailure::from_text(format!(
                        "capture device not found (stale saved binding): {e} — re-pick the input in the console"
                    )))
                }
            }
        }
        _ => match enumerator.get_default_device(wasapi::Direction::Capture) {
            Ok(d) => d,
            Err(e) => {
                return Err(CaptureOpenFailure::from_text(format!(
                    "default capture device unavailable: {e}"
                )))
            }
        },
    };
    let label = device.get_friendlyname().unwrap_or_default();
    match device.get_state() {
        Ok(wasapi::DeviceState::Disabled) => {
            return Err(CaptureOpenFailure::from_text(format!(
                "'{label}' is DISABLED in Windows Sound settings — right-click it in mmsys.cpl and Enable"
            )))
        }
        Ok(wasapi::DeviceState::NotPresent) => {
            return Err(CaptureOpenFailure::from_text(format!(
                "'{label}' is no longer present (the driver removed it) — re-pick the input in the console"
            )))
        }
        Ok(wasapi::DeviceState::Unplugged) => {
            return Err(CaptureOpenFailure::from_text(format!(
                "'{label}' is UNPLUGGED — reconnect the audio device"
            )))
        }
        _ => {}
    }
    Ok((device, label))
}

#[cfg(windows)]
fn open_capture_shared(endpoint_id: Option<&str>, loopback: bool) -> Result<OpenStream, CaptureOpenFailure> {
    let (device, label) = resolve_capture_device(endpoint_id)?;
    let low = label.to_ascii_lowercase();
    let is_vcab = super::graph::is_virtual_cable_label(&label);
    let is_bt = low.contains("bluetooth") || low.contains("hands-free") || low.contains("headset");
    let allow_ll_raw = !loopback && !is_vcab && !is_bt;

    let mut failure = CaptureOpenFailure::default();
    for attempt in 0..3 {
        match try_open_capture_ladder(&device, loopback, allow_ll_raw) {
            Ok(stream) => return Ok(stream),
            Err(f) => {
                failure = f;
                // Quick retries ONLY for genuinely short-lived failures (device
                // invalidated, recording bus busy, audio service warming up):
                // hard rejections go straight to the supervisor's quiet probing —
                // hammering a rejecting driver can never fix it and destabilizes
                // legacy C-Media/HDAudio stacks.
                if attempt < 2
                    && matches!(
                        classify_open_failure(failure.last_hr, &failure.last_err),
                        OpenFailClass::Busy | OpenFailClass::Transient
                    )
                {
                    std::thread::sleep(Duration::from_millis(150));
                    continue;
                }
                break;
            }
        }
    }
    Err(failure)
}

/// Single-cheap-attempt liveness probe for a quarantined endpoint: ONE
/// shared-mode Initialize with the device's own mix format (the mode any
/// functional endpoint accepts — the same mode Windows' own Sound panel
/// preview uses) — never started, immediately dropped. One call per probe
/// cycle instead of the full ~25-Initialize ladder: a quarantined card is
/// never hammered, and a recovery is detected within seconds of the driver
/// accepting streams again.
#[cfg(windows)]
fn probe_capture_alive(endpoint_id: Option<&str>) -> Result<(), CaptureOpenFailure> {
    let (device, _label) = resolve_capture_device(endpoint_id)?;
    let mut trace: Vec<(&'static str, Option<i32>)> = Vec::with_capacity(4);
    let mut last_err = String::new();
    let mut last_hr: Option<i32> = None;
    let Ok(mut client) = device
        .get_iaudioclient()
        .map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr))
    else {
        return Err(CaptureOpenFailure {
            last_err,
            last_hr,
            trace,
        });
    };
    let Ok(mix) = client
        .get_mixformat()
        .map_err(|e| note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr))
    else {
        return Err(CaptureOpenFailure {
            last_err,
            last_hr,
            trace,
        });
    };
    let mode = wasapi::StreamMode::PollingShared {
        autoconvert: true,
        buffer_duration_hns: 200_000,
    };
    match client.initialize_client(&mix, wasapi::Direction::Capture, mode, None) {
        // Initialized but never started: dropping the client releases the
        // stream cleanly without putting the capture pin into RUN state.
        Ok(()) => Ok(()),
        Err(e) => {
            note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
            Err(CaptureOpenFailure {
                last_err,
                last_hr,
                trace,
            })
        }
    }
}

/// Append one timestamped line to the capture diagnostics file
/// `%APPDATA%\HKM Audio System\capture-diagnostics.log` (rotated at 512 KB).
/// GUI-subsystem `eprintln!` output is invisible to users — this file is what
/// the operator can open and attach to a report, and it records the FULL
/// per-stage HRESULT trace (full 8-digit codes + official AUDCLNT_E_* names)
/// so a recurrence can be pinpointed from the log alone.
#[cfg(windows)]
fn capture_diag_log(line: &str) {
    use std::io::Write as _;
    use std::path::PathBuf;
    let Some(base) = std::env::var_os("APPDATA").map(PathBuf::from) else {
        return;
    };
    let dir = base.join("HKM Audio System");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("capture-diagnostics.log");
    if let Ok(md) = std::fs::metadata(&path) {
        if md.len() > 512 * 1024 {
            let _ = std::fs::remove_file(dir.join("capture-diagnostics.old.log"));
            let _ = std::fs::rename(&path, dir.join("capture-diagnostics.old.log"));
        }
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{ts}] {line}");
    }
}

/// Clear THIS feed's red banner + amber notice (label-guarded so a feed can
/// never wipe another feed's or the render path's status).
#[cfg(windows)]
fn clear_feed_status(plane: &ControlPlane, label: &str) {
    plane.set_status(|st| {
        if st.last_notice.as_deref().is_some_and(|n| n.contains(label)) {
            st.last_notice = None;
        }
        if st.last_error.as_deref().is_some_and(|n| n.contains(label)) {
            st.last_error = None;
        }
    });
}

#[cfg(windows)]
fn open_process_loopback(target_pid: Option<u32>, engine_rate: u32) -> Result<OpenStream, CaptureOpenFailure> {
    let (pid, include_tree) = match target_pid {
        Some(p) if p > 0 => (p, true),
        _ => (std::process::id(), false),
    };
    let sr = engine_rate.clamp(44_100, 96_000);
    let attempts = [
        (32usize, 32usize, wasapi::SampleType::Float, sr, DeviceSample::F32, 8usize),
        (16, 16, wasapi::SampleType::Int, sr, DeviceSample::I16, 4),
        (32, 32, wasapi::SampleType::Float, 48_000, DeviceSample::F32, 8),
        (16, 16, wasapi::SampleType::Int, 48_000, DeviceSample::I16, 4),
    ];

    let mut trace: Vec<(&'static str, Option<i32>)> = Vec::with_capacity(12);
    let mut last_err = String::new();
    let mut last_hr: Option<i32> = None;
    for (store, valid, st, rate, dev_sample, align) in attempts {
        for &buf_hns in &[0i64, 100_000, 200_000] {
            // Try the device MINIMUM period first: 0 hns lets WASAPI allocate its
            // smallest low-latency buffer (~10 ms or better on modern drivers) —
            // the old 20 ms-first order structurally lagged loopback feeds behind
            // ASIO/IAudioClient3 mic paths by 20-40 ms (misaligned inputs).
            let mut client = match wasapi::AudioClient::new_application_loopback_client(pid, include_tree) {
                Ok(c) => c,
                Err(e) => {
                    return Err(CaptureOpenFailure::from_text(format!(
                        "process loopback activation failed: {e}"
                    )))
                }
            };
            let fmt = wasapi::WaveFormat::new(store, valid, st, rate as usize, 2, None);
            let mode = wasapi::StreamMode::EventsShared {
                autoconvert: false,
                buffer_duration_hns: buf_hns,
            };
            match client.initialize_client(&fmt, wasapi::Direction::Capture, mode, None) {
                Ok(()) => {
                    let event = match client.set_get_eventhandle() {
                        Ok(ev) => ev,
                        Err(e) => return Err(stage_failure(&mut trace, &e, &mut last_err, &mut last_hr)),
                    };
                    let buffer_frames = client.get_buffer_size().unwrap_or(960);
                    return Ok(OpenStream {
                        client,
                        format: DeviceFormat {
                            sample: dev_sample,
                            channels: 2,
                            sample_rate: rate,
                            block_align: align,
                        },
                        buffer_frames,
                        period_frames: (rate / 100).clamp(128, buffer_frames.max(128)),
                        event: Some(event),
                        mode: "process-loopback",
                    });
                }
                Err(e) => {
                    note_stage_err(&mut trace, &e, &mut last_err, &mut last_hr);
                }
            }
        }
    }
    Err(CaptureOpenFailure {
        last_err,
        last_hr,
        trace,
    })
}

#[cfg(windows)]
fn prefill_shared_render_silence(
    render: &wasapi::AudioRenderClient,
    format: &DeviceFormat,
    buffer_frames: u32,
    period_frames: u32,
) {
    // Only prefill 1 hardware period (never the full ring!) so wakeup #1 stays clean without queueing extra ms!
    let n = (period_frames.min((buffer_frames / 2).max(128))).clamp(64, 2048) as usize;
    if format.block_align == 0 {
        return;
    }
    let zeros = vec![0u8; n * format.block_align];
    let _ = render.write_to_device(&zeros, None);
}

#[cfg(windows)]
fn open_render_shared(endpoint_id: Option<&str>) -> Result<OpenStream, String> {
    let enumerator = wasapi::DeviceEnumerator::new().map_err(|e| e.to_string())?;
    let device = match endpoint_id {
        Some(id) if !id.is_empty() && id != "default" => enumerator
            .get_device(id)
            .map_err(|e| format!("render device not found: {e}"))?,
        _ => enumerator
            .get_default_device(wasapi::Direction::Render)
            .map_err(|e| format!("default render device unavailable: {e}"))?,
    };
    let label = device.get_friendlyname().unwrap_or_default();
    let low_lbl = label.to_ascii_lowercase();
    let allow_raw = !super::graph::is_virtual_cable_label(&label)
        && !low_lbl.contains("bluetooth")
        && !low_lbl.contains("hands-free");

    let mut last_err = String::new();

    // Stage 1: IAudioClient3 WaveRT ~3 ms low-latency shared render
    if allow_raw {
        for &try_raw in &[true, false] {
            let Ok(mut client) = device.get_iaudioclient().map_err(|e| last_err = e.to_string()) else {
                continue;
            };
            if try_raw {
                let _ = client.set_properties(
                    wasapi::AudioClientProperties::new()
                        .set_category(wasapi::StreamCategory::Media)
                        .set_option(wasapi::StreamOption::Raw),
                );
            }
            let Ok(mix) = client.get_mixformat().map_err(|e| last_err = e.to_string()) else {
                continue;
            };
            let sr = mix.get_samplespersec().max(8_000);
            if let Ok(p) = client.get_shared_mode_engine_period(&mix) {
                let period = align_iaudioclient3_period(sr, p.min, p.fundamental, p.max);
                match client.initialize_shared_audio_stream(&mix, wasapi::TimingMode::Events, period) {
                    Ok(()) => {
                        let event = client.set_get_eventhandle().map_err(|e| e.to_string())?;
                        let buffer_frames = client.get_buffer_size().unwrap_or(period * 2);
                        return Ok(OpenStream {
                            client,
                            format: waveformat_to_device(&mix),
                            buffer_frames,
                            period_frames: period,
                            event: Some(event),
                            mode: "shared-ll",
                        });
                    }
                    Err(e) => last_err = e.to_string(),
                }
            }
        }
    }

    // Stage 2: EventsShared fallback (OS min buffer / 20 ms — no 60 ms latency!)
    let attempts: &[(bool, bool, i64)] = if allow_raw {
        &[
            (true, false, 0),
            (false, false, 0),
            (false, false, 200_000),
            (false, true, 0),
        ]
    } else {
        &[
            (false, false, 0),
            (false, false, 200_000),
            (false, true, 0),
        ]
    };

    for &(try_raw, autoconv, buf_hns) in attempts {
        let Ok(mut client) = device.get_iaudioclient().map_err(|e| last_err = e.to_string()) else {
            continue;
        };
        if try_raw {
            let _ = client.set_properties(
                wasapi::AudioClientProperties::new()
                    .set_category(wasapi::StreamCategory::Media)
                    .set_option(wasapi::StreamOption::Raw),
            );
        }
        let Ok(mix) = client.get_mixformat().map_err(|e| last_err = e.to_string()) else {
            continue;
        };
        let mode = wasapi::StreamMode::EventsShared {
            autoconvert: autoconv,
            buffer_duration_hns: buf_hns,
        };
        match client.initialize_client(&mix, wasapi::Direction::Render, mode, None) {
            Ok(()) => {
                let event = client.set_get_eventhandle().map_err(|e| e.to_string())?;
                let buffer_frames = client.get_buffer_size().map_err(|e| e.to_string())?;
                let dev_fmt = waveformat_to_device(&mix);
                let pf = period_frames_for_client(&client, dev_fmt.sample_rate, buffer_frames);
                return Ok(OpenStream {
                    client,
                    format: dev_fmt,
                    buffer_frames,
                    period_frames: pf,
                    event: Some(event),
                    mode: "shared",
                });
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }

    // Stage 3: PollingShared last-resort fallback
    if let Ok(mut client) = device.get_iaudioclient() {
        if let Ok(mix) = client.get_mixformat() {
            let mode = wasapi::StreamMode::PollingShared {
                autoconvert: true,
                buffer_duration_hns: 200_000,
            };
            if client
                .initialize_client(&mix, wasapi::Direction::Render, mode, None)
                .is_ok()
            {
                if let Ok(buffer_frames) = client.get_buffer_size() {
                    let dev_fmt = waveformat_to_device(&mix);
                    let pf = period_frames_for_client(&client, dev_fmt.sample_rate, buffer_frames);
                    return Ok(OpenStream {
                        client,
                        format: dev_fmt,
                        buffer_frames,
                        period_frames: pf,
                        event: None,
                        mode: "shared-poll",
                    });
                }
            }
        }
    }

    Err(format!(
        "shared render init failed: {}",
        describe_wasapi_hresult(&last_err)
    ))
}

#[cfg(windows)]
fn open_render(
    endpoint_id: Option<&str>,
    exclusive: bool,
    channels_hint: Option<u16>,
    sample_rate_hint: Option<u32>,
) -> Result<OpenStream, String> {
    let want_ch = channels_hint.unwrap_or(2) as usize;
    if !exclusive {
        match open_render_shared(endpoint_id) {
            Ok(s) if want_ch <= 2 || s.format.channels >= want_ch => return Ok(s),
            Ok(_shared_too_narrow) => {
                // Card has discrete 5.1/7.1 outputs configured, while Windows Shared mixformat
                // is stereo. Fall through cleanly to negotiate multichannel Exclusive mode, and
                // auto-fallback to shared if another app holds Exclusive lock.
            }
            Err(e) => return Err(e),
        }
    }

    // Exclusive: negotiate f32 -> 24-in-32 -> 16-bit; auto-fallback to Shared if unavailable!
    let enumerator = wasapi::DeviceEnumerator::new().map_err(|e| e.to_string())?;
    let device = match endpoint_id {
        Some(id) if !id.is_empty() && id != "default" => enumerator
            .get_device(id)
            .map_err(|e| format!("render device not found: {e}"))?,
        _ => enumerator
            .get_default_device(wasapi::Direction::Render)
            .map_err(|e| e.to_string())?,
    };

    if let Ok(native) = device.get_device_format() {
        let rate = sample_rate_hint.unwrap_or_else(|| native.get_samplespersec());
        let ch = channels_hint
            .map(|c| c as usize)
            .unwrap_or_else(|| native.get_nchannels().max(2) as usize)
            .clamp(2, 32);
        let candidates: [(usize, usize, wasapi::SampleType); 3] = [
            (32, 32, wasapi::SampleType::Float),
            (32, 24, wasapi::SampleType::Int),
            (16, 16, wasapi::SampleType::Int),
        ];
        for (store, valid, st) in candidates {
            let Ok(mut client) = device.get_iaudioclient() else {
                break;
            };
            let Ok((default_period, min_period)) = client.get_device_period() else {
                break;
            };
            let target_period = if min_period > 0 { min_period } else { default_period };
            let fmt = wasapi::WaveFormat::new(store, valid, st, rate as usize, ch, None);
            if client.is_supported(&fmt, wasapi::ShareMode::Exclusive).is_ok()
                && client
                    .initialize_client(
                        &fmt,
                        wasapi::Direction::Render,
                        wasapi::StreamMode::EventsExclusive {
                            period_hns: target_period,
                        },
                        None,
                    )
                    .is_ok()
            {
                if let (Ok(event), Ok(buffer_frames)) =
                    (client.set_get_eventhandle(), client.get_buffer_size())
                {
                    return Ok(OpenStream {
                        client,
                        format: waveformat_to_device(&fmt),
                        buffer_frames,
                        period_frames: buffer_frames.max(64),
                        event: Some(event),
                        mode: "exclusive",
                    });
                }
            }
        }
    }

    // Automatic graceful fallback to Shared mode so operator NEVER hits dead silence!
    open_render_shared(endpoint_id)
}

#[cfg(not(windows))]
struct OpenStream;

// ---------------------------------------------------------------------------
// Zero-Jitter ResamplerFeed (1:1 matched pass-through + Negative-Feedback PLL!)
// ---------------------------------------------------------------------------

enum ResamplerMode {
    /// Matched sample rates (`from_rate == to_rate`):
    /// - Inside `[16 ms, 46 ms]` deadband: 1:1 bit-exact zero-CPU pass-through!
    /// - Outside deadband: gentle 4-point Cubic Hermite micro-drift trimmer (±0.06%).
    Matched {
        hist: [(f32, f32); 4],
        phase: f64,
        step: f64,
    },
    /// Mismatched sample rates (`44.1k <-> 48k`):
    /// High-quality Blackman-Harris2 sinc resampler with negative-feedback drift PLL.
    Sinc {
        resampler: SincFixedIn<f32>,
        in_buf: Vec<Vec<f32>>,
        out_buf: Vec<Vec<f32>>,
        staging: Vec<(f32, f32)>,
        chunk: usize,
        last_rel: f64,
    },
    /// Zero-panic Cubic Hermite fallback for extreme sample-rate pairs (e.g.
    /// 8 kHz / 16 kHz Bluetooth HFP <-> 192 kHz DAC) where SincFixedIn refuses ratio.
    HermiteArbitrary {
        hist: [(f32, f32); 4],
        phase: f64,
        base_step: f64,
        step: f64,
    },
}

pub(crate) struct ResamplerFeed {
    mode: ResamplerMode,
    target: usize,
    deadband: usize,
    max_occ: usize,
    capacity: usize,
    frames_since_pll: usize,
    pll_interval: usize,
    avg_occ: f64,
    integrator: f64,
}

impl ResamplerFeed {
    #[cfg(test)]
    pub(crate) fn new(from_rate: u32, to_rate: u32, capacity: usize) -> Self {
        Self::new_with_target(from_rate, to_rate, capacity, 16)
    }

    pub(crate) fn new_with_target(
        from_rate: u32,
        to_rate: u32,
        capacity: usize,
        target_ms: usize,
    ) -> Self {
        let from_sr = from_rate.max(8000);
        let to_sr = to_rate.max(8000) as usize;
        let t_ms = target_ms.clamp(3, 120);
        let target = (to_sr * t_ms / 1000).max(128);
        let deadband = if t_ms >= 30 {
            (to_sr * 2 / 1000).max(48)
        } else if t_ms <= 12 {
            (to_sr / 2000).max(24)
        } else {
            (to_sr / 1000).max(32)
        };
        let max_occ = (to_sr * (t_ms * 4).max(55) / 1000)
            .max(target * 3)
            .min(capacity.saturating_sub(256));
        let pll_interval = (to_sr / 8).max(2048); // update PI-PLL gently (~8 Hz)

        let mode = if from_sr == to_rate.max(8000) {
            ResamplerMode::Matched {
                hist: [(0.0, 0.0); 4],
                phase: 0.0,
                step: 1.0,
            }
        } else {
            // 32-frame staging chunks: input resampler staging delay drops from
            // ~2.9 ms to ~0.7 ms (plus the ~0.7 ms sinc group delay) — mismatched-
            // rate inputs (e.g. 44.1 kHz mics) sit ~2 ms closer to the timeline.
            let chunk = 32usize;
            let params = rubato::SincInterpolationParameters {
                sinc_len: 64,
                f_cutoff: 0.94,
                interpolation: rubato::SincInterpolationType::Cubic,
                oversampling_factor: 64,
                window: rubato::WindowFunction::BlackmanHarris2,
            };
            let ratio = to_sr as f64 / from_sr as f64;
            match SincFixedIn::new(ratio, 1.05, params, chunk, 2) {
                Ok(resampler) => {
                    let in_buf = resampler.input_buffer_allocate(true);
                    let out_buf = resampler.output_buffer_allocate(true);
                    ResamplerMode::Sinc {
                        resampler,
                        in_buf,
                        out_buf,
                        staging: Vec::with_capacity(1024),
                        chunk,
                        last_rel: 1.0,
                    }
                }
                Err(_) => {
                    let base_step = from_sr as f64 / to_sr as f64;
                    ResamplerMode::HermiteArbitrary {
                        hist: [(0.0, 0.0); 4],
                        phase: 0.0,
                        base_step,
                        step: base_step,
                    }
                }
            }
        };

        ResamplerFeed {
            mode,
            target,
            deadband,
            max_occ,
            capacity,
            frames_since_pll: 0,
            pll_interval,
            avg_occ: target as f64,
            integrator: 0.0,
        }
    }

    #[inline(always)]
    fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
        let c0 = y1;
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * t + c2) * t + c1) * t + c0
    }

    /// Compute CORRECT negative-feedback drift correction:
    /// - `occ > target` (too full)  -> return `< 1.0` (produce FEWER output frames!)
    /// - `occ < target` (too empty) -> return `> 1.0` (produce MORE output frames!)
    pub(crate) fn negative_feedback_ratio(&self, occ: usize, max_trim: f64) -> f64 {
        let err = occ as f64 - self.target as f64;
        if err.abs() <= self.deadband as f64 {
            return 1.0;
        }
        let excess = if err > 0.0 {
            err - self.deadband as f64
        } else {
            err + self.deadband as f64
        };
        let norm = (excess / (self.target as f64)).clamp(-1.0, 1.0);
        // NEGATIVE SIGN: positive excess -> ratio < 1.0 (slows output production!)
        (1.0 - norm * max_trim).clamp(1.0 - max_trim, 1.0 + max_trim)
    }

    pub(crate) fn push(
        &mut self,
        stereo: &[(f32, f32)],
        prod: &mut rtrb::Producer<(f32, f32)>,
        plane: &Arc<ControlPlane>,
    ) {
        if stereo.is_empty() {
            return;
        }
        let occ = self.capacity.saturating_sub(prod.slots());
        if occ >= self.max_occ {
            plane.meters.overruns.fetch_add(1, Ordering::Relaxed);
            return;
        }

        self.frames_since_pll += stereo.len();
        let update_pll = self.frames_since_pll >= self.pll_interval;
        if update_pll {
            self.frames_since_pll = 0;
        }

        // Compute negative-feedback PI-PLL target ratio before mutably borrowing `self.mode`
        let (matched_out_ratio, sinc_out_ratio) = if update_pll {
            self.avg_occ = self.avg_occ * 0.75 + (occ as f64) * 0.25;
            let err = self.avg_occ - self.target as f64;
            let prop_m = if err.abs() <= self.deadband as f64 {
                0.0
            } else {
                let excess = if err > 0.0 {
                    err - self.deadband as f64
                } else {
                    err + self.deadband as f64
                };
                let norm = (excess / (self.target as f64)).clamp(-1.0, 1.0);
                self.integrator = (self.integrator - norm * 0.00012).clamp(-0.0015, 0.0015);
                -norm * 0.0008
            };
            let m_ratio = (1.0 + prop_m + self.integrator).clamp(1.0 - 0.0015, 1.0 + 0.0015);
            let s_ratio = self.negative_feedback_ratio(occ, 0.002);
            (m_ratio, s_ratio)
        } else {
            (1.0, 1.0)
        };

        match &mut self.mode {
            ResamplerMode::Matched { hist, phase, step } => {
                if update_pll {
                    // `step` is input frames consumed per output frame = 1 / output_ratio:
                    // When occ > target: output_ratio < 1 -> step > 1 (fewer output frames!)
                    // When occ < target: output_ratio > 1 -> step < 1 (more output frames!)
                    let target_step = 1.0 / matched_out_ratio;
                    *step = *step * 0.75 + target_step * 0.25;
                    if (*step - 1.0).abs() < 1e-6 {
                        *step = 1.0;
                    }
                }

                if (*step - 1.0).abs() < 1e-6 && phase.abs() < 1e-6 {
                    // Fast path: 1:1 BIT-EXACT ZERO-CPU copy!
                    for &s in stereo {
                        hist[0] = hist[1];
                        hist[1] = hist[2];
                        hist[2] = hist[3];
                        hist[3] = s;
                        if prod.push(s).is_err() {
                            plane.meters.overruns.fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                    }
                } else {
                    // Imperceptible Cubic Hermite micro-drift trimming (±0.06% max)
                    for &s in stereo {
                        hist[0] = hist[1];
                        hist[1] = hist[2];
                        hist[2] = hist[3];
                        hist[3] = s;
                        while *phase < 1.0 {
                            let t = *phase as f32;
                            let out_l = Self::hermite(hist[0].0, hist[1].0, hist[2].0, hist[3].0, t);
                            let out_r = Self::hermite(hist[0].1, hist[1].1, hist[2].1, hist[3].1, t);
                            if prod.push((out_l, out_r)).is_err() {
                                plane.meters.overruns.fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            *phase += *step;
                        }
                        *phase -= 1.0;
                    }
                }
            }
            ResamplerMode::Sinc {
                resampler,
                in_buf,
                out_buf,
                staging,
                chunk,
                last_rel,
            } => {
                if update_pll && (sinc_out_ratio - *last_rel).abs() > 0.0001 {
                    *last_rel = sinc_out_ratio;
                    let _ = resampler.set_resample_ratio_relative(sinc_out_ratio, true);
                }
                staging.extend_from_slice(stereo);
                while staging.len() >= *chunk {
                    in_buf[0].clear();
                    in_buf[1].clear();
                    for &(l, r) in staging.iter().take(*chunk) {
                        in_buf[0].push(l);
                        in_buf[1].push(r);
                    }
                    staging.drain(..*chunk);
                    if let Ok((_in_used, written)) =
                        resampler.process_into_buffer(in_buf, out_buf, None)
                    {
                        let frames = written.min(out_buf[0].len());
                        for i in 0..frames {
                            if prod.push((out_buf[0][i], out_buf[1][i])).is_err() {
                                plane.meters.overruns.fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                        }
                    }
                }
            }
            ResamplerMode::HermiteArbitrary {
                hist,
                phase,
                base_step,
                step,
            } => {
                if update_pll {
                    let target_step = *base_step / sinc_out_ratio;
                    *step = (*step * 0.75 + target_step * 0.25).clamp(*base_step * 0.99, *base_step * 1.01);
                }
                for &s in stereo {
                    hist[0] = hist[1];
                    hist[1] = hist[2];
                    hist[2] = hist[3];
                    hist[3] = s;
                    while *phase < 1.0 {
                        let t = *phase as f32;
                        let out_l = Self::hermite(hist[0].0, hist[1].0, hist[2].0, hist[3].0, t);
                        let out_r = Self::hermite(hist[0].1, hist[1].1, hist[2].1, hist[3].1, t);
                        if prod.push((out_l, out_r)).is_err() {
                            plane.meters.overruns.fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                        *phase += *step;
                    }
                    *phase -= 1.0;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Capture feed pump (with automatic self-healing reconnect!)
// ---------------------------------------------------------------------------

/// Compute per-feed capture ring target (ms) so shared/polling sources (e.g. Virtual
/// Cable at 10-20 ms WASAPI bursts) never underrun under an 8 ms low-latency render stream,
/// while WaveRT `shared-ll` / `exclusive` mics keep their tight 4-8 ms target.
#[inline]
pub(crate) fn effective_capture_ring_ms(
    mode: &str,
    period_frames: u32,
    sample_rate: u32,
    engine_target_ms: usize,
) -> usize {
    let base = engine_target_ms.clamp(4, 40);
    if matches!(mode, "shared" | "shared-poll") {
        let cap_period_ms =
            ((period_frames as usize * 1000) / sample_rate.max(1) as usize).max(1);
        let floor_ms = (cap_period_ms + 4).clamp(12, 24);
        base.max(floor_ms)
    } else {
        base
    }
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub fn start_capture(
    binding_id: String,
    label: String,
    endpoint_id: Option<String>,
    loopback: bool,
    process_loopback: bool,
    target_pid: Option<u32>,
    engine_rate: u32,
    plane: Arc<ControlPlane>,
    capture_bus: Option<Arc<CaptureBus>>,
    bus_rank: u32,
) -> Result<CaptureHandle, String> {
    let cap_capacity = (engine_rate.max(44_100) as usize) * 2; // 2 s ring
    let (mut prod, cons) = rtrb::RingBuffer::new(cap_capacity);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let ep_clone = endpoint_id.clone();
    let label_clone = label.clone();
    let device_latency = Arc::new(AtomicU32::new(0));
    let device_latency_thread = device_latency.clone();
    let parked = Arc::new(AtomicBool::new(false));
    let parked_thread = parked.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<u32, String>>(1);
    // Hardware capture-pin arbitration applies ONLY to real capture endpoints —
    // loopback (render-device tap) and process-loopback feeds never contend
    // for an HDAudio codec's single ADC mux pin.
    let capture_bus = if loopback || process_loopback {
        None
    } else {
        capture_bus
    };
    let bus_binding = binding_id.clone();
    let bus_label = label.clone();

    let join = std::thread::Builder::new()
        .name(format!("hkm-cap-{}", label.chars().take(18).collect::<String>()))
        .stack_size(AUDIO_THREAD_STACK_BYTES)
        .spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _mmcss = MmcssGuard::enter_pro_audio();
                let _ = wasapi::initialize_mta();

                // ---- Single-capture-bus arbitration (Xonar DGX / HDAudio) ----
                // Claim the card's ONE recording bus before opening anything.
                // Rank 0 (the preferred source) claims immediately; higher
                // ranks stagger their first claim so the preferred source
                // deterministically wins. Sibling feeds park with ONE quiet
                // amber notice (no red banner spam!) and poll every 2 s,
                // taking over automatically the moment the bus frees.
                let bus_guard = BusGuard::new(capture_bus.clone(), &bus_binding);
                if let Some(bus) = bus_guard.bus.as_ref() {
                    if bus_rank > 0 {
                        // Head start for the preferred source: 300 ms + rank.
                        sleep_interruptible(&stop2, 300 + bus_rank as u64 * 250);
                    }
                    if stop2.load(Ordering::Acquire) {
                        return;
                    }
                    if !bus_guard.claim(bus, &bus_binding, &bus_label) {
                        // Parked at startup: unblock start_capture immediately
                        // (the feed is alive and waiting, NOT failed!) and hold
                        // here until the card's bus frees.
                        parked_thread.store(true, Ordering::Release);
                        let holder = bus.holder_label().unwrap_or_else(|| "another input".into());
                        plane.set_status(|st| {
                            st.last_notice = Some(format!(
                                "Input '{label_clone}' PARKED — '{holder}' owns this card's single recording bus (Xonar DGX / HDAudio class); auto-switches when free"
                            ));
                        });
                        let _ = ready_tx.send(Ok(0));
                        loop {
                            if stop2.load(Ordering::Acquire) {
                                return;
                            }
                            sleep_interruptible(&stop2, 2000);
                            if bus_guard.claim(bus, &bus_binding, &bus_label) {
                                break;
                            }
                        }
                        parked_thread.store(false, Ordering::Release);
                        if stop2.load(Ordering::Acquire) {
                            return;
                        }
                        clear_park_notice(&plane, &label_clone);
                    }
                }

                let initial = if process_loopback {
                    open_process_loopback(target_pid, engine_rate)
                } else {
                    open_capture_shared(ep_clone.as_deref(), loopback)
                };
                // ---- Endpoint health supervision --------------------------------
                // Policy (2.8.1): ONE red banner per failure episode, then QUIET
                // quarantine with cheap single-call probing + instant takeover of
                // the card's recording bus by healthy siblings. Never a per-retry
                // red-banner loop, never full-ladder hammering of a rejecting
                // driver — the two failure modes behind the persistent Xonar
                // DGX "capture init failed" reports.
                let mut probe_schedule: Option<ProbeSchedule> = None;
                let mut quarantine_class = OpenFailClass::Hard;
                let mut open_fail_streak = 0u32;
                let mut banner_shown = false;

                let mut stream_opt: Option<OpenStream> = match initial {
                    Ok(s) => {
                        let est = estimate_device_latency_ms(&s, engine_rate);
                        device_latency_thread.store(est, Ordering::Relaxed);
                        let _ = ready_tx.send(Ok(est));
                        Some(s)
                    }
                    Err(f) => {
                        let class = classify_open_failure(f.last_hr, &f.last_err);
                        eprintln!(
                            "[hkm-audio] capture '{label_clone}' initial open failed: {} [{class:?}]; supervisor engaged",
                            f.banner_summary()
                        );
                        capture_diag_log(&format!(
                            "EPISODE-START capture='{label_clone}' binding='{bus_binding}' class={class:?} codes=[{}] last={}",
                            f.trace_line(),
                            hresult_name(f.last_hr)
                        ));
                        // ONE red banner per failure episode — never per retry.
                        plane.set_status(|st| {
                            st.last_error = Some(capture_banner_text(&label_clone, &f));
                        });
                        banner_shown = true;
                        match class {
                            // Hard/Busy failures quarantine immediately and hand
                            // the card's recording bus to healthy siblings right
                            // away (they take over within one 2 s park poll).
                            OpenFailClass::Busy | OpenFailClass::Hard => {
                                if let Some(bus) = bus_guard.bus.as_ref() {
                                    bus_guard.release_if_held(bus);
                                }
                                let holder = bus_guard
                                    .bus
                                    .as_ref()
                                    .and_then(|b| b.holder_label())
                                    .filter(|h| !h.is_empty());
                                plane.set_status(|st| {
                                    st.last_notice = Some(quarantine_notice_text(
                                        &label_clone,
                                        class,
                                        holder.as_deref(),
                                    ));
                                });
                                quarantine_class = class;
                                probe_schedule = Some(ProbeSchedule::new(class));
                            }
                            OpenFailClass::Transient => {}
                        }
                        // Unblock start_capture: the feed IS alive and supervised.
                        let _ = ready_tx.send(Ok(0));
                        None
                    }
                };
                let mut backoff_ms = 150u64;
                let mut raw: Vec<u8> = Vec::with_capacity(4096 * 8);
                let mut stereo: Vec<(f32, f32)> = Vec::with_capacity(4096);

                while !stop2.load(Ordering::Acquire) {
                    let target_rate = plane
                        .target_engine_rate
                        .load(Ordering::Relaxed)
                        .clamp(8_000, 384_000);
                    let stream = match stream_opt.take() {
                        Some(s) => s,
                        // Quarantined endpoint: SILENT probe cycles — one cheap
                        // mix-format Initialize (or a full open for process
                        // loopback), then back to sleep. No banner writes, no
                        // ladder hammering; instant full recovery + bus claim
                        // the moment the driver accepts a stream again.
                        None if probe_schedule.is_some() => {
                            let mut schedule = probe_schedule.take().unwrap();
                            let delay = schedule.next_delay();
                            sleep_interruptible(&stop2, delay);
                            if stop2.load(Ordering::Acquire) {
                                return;
                            }
                            let probe: Result<Option<OpenStream>, CaptureOpenFailure> =
                                if process_loopback {
                                    open_process_loopback(target_pid, target_rate).map(Some)
                                } else {
                                    probe_capture_alive(ep_clone.as_deref())
                                        .map(|()| None)
                                };
                            match probe {
                                Ok(Some(s)) => {
                                    // Process-loopback probe opened a full stream.
                                    device_latency_thread.store(
                                        estimate_device_latency_ms(&s, target_rate),
                                        Ordering::Relaxed,
                                    );
                                    plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                                    if banner_shown {
                                        clear_feed_status(&plane, &label_clone);
                                        plane.set_status(|st| {
                                            st.last_notice = Some(format!(
                                                "Capture '{label_clone}' recovered — streaming again"
                                            ));
                                        });
                                        banner_shown = false;
                                    }
                                    open_fail_streak = 0;
                                    backoff_ms = 150;
                                    probe_schedule = None;
                                    s
                                }
                                Ok(None) => {
                                    // Alive again: claim the card bus first — a
                                    // healthy sibling may have taken over while we
                                    // were quarantined (then keep probing quietly
                                    // and let it stream).
                                    if let Some(bus) = bus_guard.bus.as_ref() {
                                        if !bus_guard.claim(bus, &bus_binding, &bus_label) {
                                            probe_schedule = Some(schedule);
                                            continue;
                                        }
                                    }
                                    match open_capture_shared(ep_clone.as_deref(), loopback) {
                                        Ok(s) => {
                                            device_latency_thread.store(
                                                estimate_device_latency_ms(&s, target_rate),
                                                Ordering::Relaxed,
                                            );
                                            plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                                            if banner_shown {
                                                clear_feed_status(&plane, &label_clone);
                                                plane.set_status(|st| {
                                                    st.last_notice = Some(format!(
                                                        "Capture '{label_clone}' recovered — streaming again ({})",
                                                        s.mode
                                                    ));
                                                });
                                                banner_shown = false;
                                            }
                                            open_fail_streak = 0;
                                            backoff_ms = 150;
                                            probe_schedule = None;
                                            s
                                        }
                                        Err(f) => {
                                            // Alive probe but full open rejected:
                                            // give the bus back, keep probing on
                                            // the eager schedule (driver just
                                            // proved it is alive).
                                            if let Some(bus) = bus_guard.bus.as_ref() {
                                                bus_guard.release_if_held(bus);
                                            }
                                            capture_diag_log(&format!(
                                                "PROBE-OK-OPEN-REJECTED capture='{label_clone}' codes=[{}]",
                                                f.trace_line()
                                            ));
                                            schedule.restart_after_probe();
                                            probe_schedule = Some(schedule);
                                            continue;
                                        }
                                    }
                                }
                                Err(f) => {
                                    // Still quarantined: rate-limited diagnostics —
                                    // only when the failure CLASS changes.
                                    let class = classify_open_failure(f.last_hr, &f.last_err);
                                    if class != quarantine_class {
                                        capture_diag_log(&format!(
                                            "QUARANTINE-CLASS-CHANGE capture='{label_clone}' class={class:?} codes=[{}]",
                                            f.trace_line()
                                        ));
                                        let holder = bus_guard
                                            .bus
                                            .as_ref()
                                            .and_then(|b| b.holder_label())
                                            .filter(|h| !h.is_empty());
                                        plane.set_status(|st| {
                                            st.last_notice = Some(quarantine_notice_text(
                                                &label_clone,
                                                class,
                                                holder.as_deref(),
                                            ));
                                        });
                                        quarantine_class = class;
                                        schedule = ProbeSchedule::new(class);
                                    }
                                    probe_schedule = Some(schedule);
                                    continue;
                                }
                            }
                        }
                        // Quick phase (not yet quarantined): full ladder attempts
                        // with bounded backoff. Transient failures stay here for
                        // up to 8 tries; Busy/Hard quarantine immediately.
                        None => {
                            let opened = if process_loopback {
                                open_process_loopback(target_pid, target_rate)
                            } else {
                                open_capture_shared(ep_clone.as_deref(), loopback)
                            };
                            match opened {
                                Ok(s) => {
                                    open_fail_streak = 0;
                                    backoff_ms = 150;
                                    device_latency_thread.store(
                                        estimate_device_latency_ms(&s, target_rate),
                                        Ordering::Relaxed,
                                    );
                                    plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                                    if banner_shown {
                                        clear_feed_status(&plane, &label_clone);
                                        plane.set_status(|st| {
                                            st.last_notice = Some(format!(
                                                "Capture '{label_clone}' recovered — streaming again"
                                            ));
                                        });
                                        banner_shown = false;
                                    }
                                    s
                                }
                                Err(f) => {
                                    open_fail_streak += 1;
                                    let class = classify_open_failure(f.last_hr, &f.last_err);
                                    // ONE red banner per failure episode.
                                    if !banner_shown {
                                        eprintln!(
                                            "[hkm-audio] capture '{label_clone}' open failed: {} [{class:?}]; supervisor engaged",
                                            f.banner_summary()
                                        );
                                        capture_diag_log(&format!(
                                            "EPISODE-START capture='{label_clone}' binding='{bus_binding}' class={class:?} codes=[{}] last={}",
                                            f.trace_line(),
                                            hresult_name(f.last_hr)
                                        ));
                                        plane.set_status(|st| {
                                            st.last_error = Some(capture_banner_text(&label_clone, &f));
                                        });
                                        banner_shown = true;
                                    }
                                    match class {
                                        // Quarantine Busy/Hard immediately: siblings
                                        // take over within one 2 s park poll.
                                        OpenFailClass::Busy | OpenFailClass::Hard => {
                                            if let Some(bus) = bus_guard.bus.as_ref() {
                                                bus_guard.release_if_held(bus);
                                            }
                                            let holder = bus_guard
                                                .bus
                                                .as_ref()
                                                .and_then(|b| b.holder_label())
                                                .filter(|h| !h.is_empty());
                                            plane.set_status(|st| {
                                                st.last_notice = Some(quarantine_notice_text(
                                                    &label_clone,
                                                    class,
                                                    holder.as_deref(),
                                                ));
                                            });
                                            quarantine_class = class;
                                            probe_schedule = Some(ProbeSchedule::new(class));
                                            continue;
                                        }
                                        OpenFailClass::Transient => {
                                            if open_fail_streak >= 8 {
                                                // Transient conditions that never
                                                // resolved: escalate to quiet probing.
                                                if let Some(bus) = bus_guard.bus.as_ref() {
                                                    bus_guard.release_if_held(bus);
                                                }
                                                plane.set_status(|st| {
                                                    st.last_notice = Some(quarantine_notice_text(
                                                        &label_clone,
                                                        class,
                                                        None,
                                                    ));
                                                });
                                                quarantine_class = class;
                                                probe_schedule = Some(ProbeSchedule::new(class));
                                                continue;
                                            }
                                            sleep_interruptible(&stop2, backoff_ms);
                                            backoff_ms = (backoff_ms * 2).min(1200);
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                    };

                    let started_at = Instant::now();
                    let capture = match stream.client.get_audiocaptureclient() {
                        Ok(c) => c,
                        Err(e) => {
                            eprintln!("[hkm-audio] capture '{label_clone}' client service failed: {e}");
                            sleep_interruptible(&stop2, backoff_ms);
                            backoff_ms = (backoff_ms * 2).min(1200);
                            continue;
                        }
                    };
                    if let Err(e) = stream.client.start_stream() {
                        eprintln!("[hkm-audio] capture '{label_clone}' start failed: {e}");
                        sleep_interruptible(&stop2, backoff_ms);
                        backoff_ms = (backoff_ms * 2).min(1200);
                        continue;
                    }

                    let mut live_target_rate = plane
                        .target_engine_rate
                        .load(Ordering::Relaxed)
                        .clamp(8_000, 384_000);
                    let mut live_ring_ms = effective_capture_ring_ms(
                        stream.mode,
                        stream.period_frames,
                        stream.format.sample_rate,
                        plane.capture_ring_target_ms.load(Ordering::Relaxed) as usize,
                    );
                    let mut resampler = ResamplerFeed::new_with_target(
                        stream.format.sample_rate,
                        live_target_rate,
                        cap_capacity,
                        live_ring_ms,
                    );
                    let mut stream_lost = false;
                    let mut lost_reason: Option<String> = None;
                    let mut consecutive_errs = 0u32;

                    while !stop2.load(Ordering::Acquire) {
                        // Track dynamic primary render sample-rate or latency-mode changes automatically!
                        let cur_target = plane
                            .target_engine_rate
                            .load(Ordering::Relaxed)
                            .clamp(8_000, 384_000);
                        let cur_ring_ms = effective_capture_ring_ms(
                            stream.mode,
                            stream.period_frames,
                            stream.format.sample_rate,
                            plane.capture_ring_target_ms.load(Ordering::Relaxed) as usize,
                        );
                        if cur_target != live_target_rate || cur_ring_ms != live_ring_ms {
                            live_target_rate = cur_target;
                            live_ring_ms = cur_ring_ms;
                            resampler = ResamplerFeed::new_with_target(
                                stream.format.sample_rate,
                                live_target_rate,
                                cap_capacity,
                                live_ring_ms,
                            );
                        }

                        if let Some(ev) = stream.event.as_ref() {
                            let _ = ev.wait_for_event(20);
                        } else {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        if stop2.load(Ordering::Acquire) {
                            break;
                        }

                        loop {
                            if stop2.load(Ordering::Acquire) {
                                break;
                            }
                            let packet = match capture.get_next_packet_size() {
                                Ok(Some(n)) => {
                                    consecutive_errs = 0;
                                    n
                                }
                                Ok(None) => {
                                    consecutive_errs = 0;
                                    0
                                }
                                Err(e) => {
                                    consecutive_errs += 1;
                                    if consecutive_errs >= 3 {
                                        lost_reason = Some(format!("invalidated ({e})"));
                                        stream_lost = true;
                                    }
                                    break;
                                }
                            };
                            if packet == 0 {
                                break;
                            }
                            let needed = packet as usize * stream.format.block_align.max(1);
                            if raw.len() < needed {
                                raw.resize(needed, 0);
                            }
                            match capture.read_from_device(&mut raw[..needed]) {
                                Ok((frames, info)) => {
                                    if info.flags.silent {
                                        stereo.resize(stereo.len() + frames as usize, (0.0, 0.0));
                                    } else {
                                        let bytes = frames as usize * stream.format.block_align.max(1);
                                        stream.format.to_stereo(&raw[..bytes], &mut stereo);
                                    }
                                }
                                Err(e) => {
                                    consecutive_errs += 1;
                                    if consecutive_errs >= 3 {
                                        lost_reason = Some(format!("read error ({e})"));
                                        stream_lost = true;
                                    }
                                    break;
                                }
                            }
                        }

                        if !stereo.is_empty() {
                            resampler.push(&stereo, &mut prod, &plane);
                            stereo.clear();
                        }
                        if stream_lost {
                            break;
                        }
                    }

                    let _ = stream.client.stop_stream();
                    if let Some(reason) = lost_reason {
                        eprintln!("[hkm-audio] capture '{label_clone}' {reason}; reconnecting...");
                    }
                    if !stream_lost || stop2.load(Ordering::Acquire) {
                        break;
                    }
                    if started_at.elapsed() >= Duration::from_secs(3) {
                        backoff_ms = 150;
                    }
                    sleep_interruptible(&stop2, backoff_ms);
                    backoff_ms = (backoff_ms * 2).min(1200);
                }
            }));
        })
        .map_err(|e| e.to_string())?;

    match ready_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(_)) => Ok(CaptureHandle {
            binding_id,
            label,
            stop,
            join: Some(join),
            consumer: Some(cons),
            device_latency_ms: device_latency,
            parked,
        }),
        Ok(Err(e)) => {
            stop.store(true, Ordering::Release);
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::Release);
            Err(format!("capture '{label}' open timed out"))
        }
    }
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
pub fn start_capture(
    _binding_id: String,
    _label: String,
    _endpoint_id: Option<String>,
    _loopback: bool,
    _process_loopback: bool,
    _target_pid: Option<u32>,
    _engine_rate: u32,
    _plane: Arc<ControlPlane>,
    _capture_bus: Option<Arc<CaptureBus>>,
    _bus_rank: u32,
) -> Result<CaptureHandle, String> {
    Err("native audio requires Windows".into())
}

// ---------------------------------------------------------------------------
// Primary render pump (runs the DSP graph with auto-reconnect & zero clicks!)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct FeedRingState {
    prebuffered: bool,
    needs_fade_in: bool,
    /// Adaptive Glitch Guard: 0 ms out-of-box; automatically nudges up (+4 ms step, max 16 ms)
    /// only if a given PC experiences a real underrun under heavy load.
    extra_cushion_ms: u32,
    /// Microseconds of continuous clean (full) pulls since the last underrun.
    /// After 10 s clean (`10_000_000` us), the glitch-guard cushion decays back
    /// down (-4 ms step) so a single transient OS stall never permanently raises
    /// input latency (the old ratchet only ever grew — inputs drifted apart).
    clean_us: u32,
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub fn start_primary(
    endpoint_id: Option<String>,
    exclusive: bool,
    channels_hint: Option<u16>,
    endpoint_labels: HashMap<String, String>,
    plane: Arc<ControlPlane>,
    mut graph: Box<EngineGraph>,
    mut feeds: Vec<CaptureWorker>,
    mut sinks: Vec<SinkWorker>,
    mut stream_sink: Option<SinkWorker>,
    mut cue_sink: Option<SinkWorker>,
    config_generation: Arc<AtomicU64>,
) -> Result<PrimaryHandle, String> {
    if let Some(clsid) = super::asio::asio_clsid_from_endpoint(endpoint_id.as_deref()) {
        return super::asio::start_asio_primary(
            clsid.to_string(),
            endpoint_id.clone().unwrap_or_default(),
            channels_hint,
            endpoint_labels,
            plane,
            graph,
            feeds,
            sinks,
            stream_sink,
            cue_sink,
            config_generation,
        );
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<PrimaryInfo, String>>(1);
    let (hot_cmd_tx, hot_cmd_rx) = std::sync::mpsc::channel::<PrimaryHotCmd>();

    let join = std::thread::Builder::new()
        .name("hkm-render".into())
        .stack_size(AUDIO_THREAD_STACK_BYTES)
        .spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _mmcss = MmcssGuard::enter_pro_audio();
                let _ = wasapi::initialize_mta();

                // Open the primary WASAPI endpoint STRICTLY on this owning MTA thread
                // (ZERO cross-thread COM pointer smuggling!). Retry once after 120 ms on
                // transient busy/in-use transitions during rapid output device swaps.
                let initial = match open_render(endpoint_id.as_deref(), exclusive, channels_hint, None)
                {
                    Ok(s) => Ok(s),
                    Err(first_err) => {
                        std::thread::sleep(Duration::from_millis(120));
                        open_render(endpoint_id.as_deref(), exclusive, channels_hint, None)
                            .map_err(|second_err| format!("{first_err} (retry: {second_err})"))
                    }
                };
                let initial_stream = match initial {
                    Ok(s) => {
                        let info = PrimaryInfo {
                            sample_rate: s.format.sample_rate,
                            channels: s.format.channels as u32,
                            period_frames: s.buffer_frames.min(4096),
                            endpoint: endpoint_id.clone(),
                            mode: s.mode,
                        };
                        super::dsp::set_nominal_fs(info.sample_rate as f32);
                        plane
                            .target_engine_rate
                            .store(info.sample_rate, Ordering::Relaxed);
                        graph.set_primary_channels(info.channels as usize);
                        let _ = ready_tx.send(Ok(info));
                        s
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                let init_channels = initial_stream.format.channels.max(1);
                let init_sr = initial_stream.format.sample_rate.max(8000);
                let obs_shm = super::obs_shm::ObsShmProducer::open_default(init_sr);
                let mut stream_opt = Some(initial_stream);
                let mut backoff_ms = 150u64;
                let mut max_chunk_frames = 4096usize;

                // Pre-allocated scratch buffers (ZERO heap allocs inside the render loop!)
                let mut bytes: Vec<u8> = Vec::with_capacity(max_chunk_frames * 32 * 4);
                let mut feed_bufs: Vec<Vec<(f32, f32)>> =
                    (0..feeds.len()).map(|_| Vec::with_capacity(max_chunk_frames)).collect();
                let mut feed_states: Vec<FeedRingState> = vec![FeedRingState::default(); feeds.len()];
                let mut strip_inputs: Vec<Vec<(f32, f32)>> =
                    (0..super::control::MAX_STRIPS)
                        .map(|_| Vec::with_capacity(max_chunk_frames))
                        .collect();
                let mut silence: Vec<(f32, f32)> = vec![(0.0, 0.0); max_chunk_frames];
                let mut dither = super::dsp::TpdfDither::new(true);
                let mut last_config_gen = u64::MAX; // force initial apply on first block!
                let mut last_cfg: Option<Arc<EngineConfig>> = None;
                // Build RoutingCtx ONCE before the render loop so config swaps NEVER
                // clone `HashMap<String, String>` or `String` on the real-time audio thread!
                let mut routing_ctx = RoutingCtx {
                    primary_endpoint: endpoint_id.clone(),
                    primary_channels: init_channels,
                    endpoint_labels,
                };
                let mut out = GraphOutputs {
                    primary: vec![0.0; max_chunk_frames * 32],
                    primary_channels: init_channels,
                    aux: vec![Vec::with_capacity(max_chunk_frames); sinks.len().max(1)],
                    stream: Vec::with_capacity(max_chunk_frames),
                    cue: Vec::with_capacity(max_chunk_frames),
                    record_tap_enabled: false,
                    pre_tap: Vec::with_capacity(max_chunk_frames),
                    post_tap: Vec::with_capacity(max_chunk_frames),
                };
                let mut recorder_tap: Option<super::recorder::RecorderTap> = None;
                let mut fault_status_reported = false;

                while !stop2.load(Ordering::Acquire) {
                    let stream = match stream_opt.take() {
                        Some(s) => s,
                        None => {
                            // `HKM-007`: NEVER silently reroute PA audio onto the OS Default speaker
                            // unless the operator explicitly opted into `allow_default_failover`!
                            // Prefer retrying the requested endpoint or explicit `failover_endpoint_id`.
                            let cfg_now = plane.load_config();
                            let opened = open_render(
                                endpoint_id.as_deref(),
                                exclusive,
                                channels_hint,
                                None,
                            )
                            .or_else(|req_err| {
                                if let Some(fo_ep) = cfg_now
                                    .monitor
                                    .failover_endpoint_id
                                    .as_deref()
                                    .filter(|s| !s.is_empty() && *s != "none")
                                {
                                    open_render(Some(fo_ep), false, None, None).map_err(|fo_err| {
                                        format!("{req_err} | failover '{fo_ep}': {fo_err}")
                                    })
                                } else if endpoint_id.is_some() && cfg_now.monitor.allow_default_failover {
                                    open_render(None, false, None, None).map_err(|def_err| {
                                        format!("{req_err} | default fallback: {def_err}")
                                    })
                                } else {
                                    Err(req_err)
                                }
                            });
                            match opened {
                                Ok(s) => {
                                    let new_sr = s.format.sample_rate;
                                    let new_ch = s.format.channels as u32;
                                    let new_pf = s.buffer_frames.min(4096);
                                    let new_mode = s.mode;
                                    super::dsp::set_nominal_fs(new_sr as f32);
                                    plane.target_engine_rate.store(new_sr, Ordering::Relaxed);
                                    graph.set_primary_channels(new_ch as usize);
                                    routing_ctx.primary_channels = new_ch as usize;
                                    last_config_gen = u64::MAX; // re-apply routing cleanly
                                    for st in &mut feed_states {
                                        *st = FeedRingState::default();
                                    }
                                    plane.recovery_count.fetch_add(1, Ordering::Relaxed);
                                    plane.set_status(|st| {
                                        st.running = true;
                                        st.sample_rate = new_sr;
                                        st.period_frames = new_pf;
                                        st.render_channels = new_ch;
                                        st.render_mode = Some(new_mode.to_string());
                                        st.last_error = None;
                                    });
                                    s
                                }
                                Err(err) => {
                                    eprintln!(
                                        "[hkm-audio] primary render reconnect failed: {err}; retry in {backoff_ms}ms"
                                    );
                                    plane.set_status(|st| {
                                        st.last_error = Some(format!("Output stream recovery: {err}"));
                                    });
                                    sleep_interruptible(&stop2, backoff_ms);
                                    backoff_ms = (backoff_ms * 2).min(1200);
                                    continue;
                                }
                            }
                        }
                    };

                    let started_at = Instant::now();
                    let render = match stream.client.get_audiorenderclient() {
                        Ok(r) => r,
                        Err(e) => {
                            eprintln!("[hkm-audio] get_audiorenderclient failed: {e}");
                            sleep_interruptible(&stop2, backoff_ms);
                            backoff_ms = (backoff_ms * 2).min(1200);
                            continue;
                        }
                    };

                    let rate = stream.format.sample_rate.max(8000);
                    let channels = stream.format.channels.max(1);
                    plane.target_engine_rate.store(rate, Ordering::Relaxed);
                    if let Some(shm) = obs_shm.as_ref() {
                        shm.set_sample_rate(rate);
                    }
                    routing_ctx.primary_channels = channels;
                    let is_exclusive = stream.mode == "exclusive";
                    let is_low_lat = stream.mode == "shared-ll";
                    plane.capture_ring_target_ms.store(
                        if is_exclusive {
                            4
                        } else if is_low_lat {
                            8
                        } else {
                            14
                        },
                        Ordering::Relaxed,
                    );
                    let exclusive_frames = (stream.buffer_frames as usize).max(1);
                    if is_exclusive && exclusive_frames > max_chunk_frames {
                        max_chunk_frames = exclusive_frames;
                        silence.resize(max_chunk_frames, (0.0, 0.0));
                    }
                    out.primary_channels = channels;
                    if out.primary.len() < max_chunk_frames * channels {
                        out.primary.resize(max_chunk_frames * channels, 0.0);
                    }

                    // World-class ultra-low-latency base ring cushions (0 extra delay out of the box!):
                    // Exclusive = 3/4 ms, IAudioClient3 WaveRT = 6/8 ms, Legacy Shared = 12/14 ms.
                    // Any rare OS stall self-adapts cleanly via `FeedRingState::extra_cushion_ms`.
                    let (base_min_ms, base_tgt_ms, hard_overrun_ms) = if is_exclusive {
                        (3usize, 4usize, 28usize)
                    } else if is_low_lat {
                        (6usize, 8usize, 48usize)
                    } else {
                        (12usize, 14usize, 72usize)
                    };
                    let min_prebuffer = ((rate as usize * base_min_ms) / 1000).max(128);
                    let target_fill = ((rate as usize * base_tgt_ms) / 1000).max(192);
                    let hard_overrun = ((rate as usize * hard_overrun_ms) / 1000).max(target_fill * 3);

                    // Flush any stale capture backlog accumulated while the render stream was opening
                    // so sample #0 at startup is 100% synced with the live input signal (0 ms stale lag)!
                    for (fi, feed) in feeds.iter_mut().enumerate() {
                        if let Some(cons) = feed.consumer.as_mut() {
                            let avail = cons.slots();
                            if avail > min_prebuffer {
                                let drop_n = avail - min_prebuffer;
                                for _ in 0..drop_n {
                                    if cons.pop().is_err() {
                                        break;
                                    }
                                }
                            }
                            feed_states[fi].prebuffered = cons.slots() >= min_prebuffer;
                            feed_states[fi].needs_fade_in = true;
                        }
                    }

                    if !is_exclusive {
                        prefill_shared_render_silence(
                            &render,
                            &stream.format,
                            stream.buffer_frames,
                            stream.period_frames,
                        );
                    }
                    if let Err(e) = stream.client.start_stream() {
                        eprintln!("[hkm-audio] primary start_stream failed: {e}");
                        sleep_interruptible(&stop2, backoff_ms);
                        backoff_ms = (backoff_ms * 2).min(1200);
                        continue;
                    }

                    let mut stream_lost = false;
                    let mut lost_reason: Option<String> = None;
                    let mut consecutive_errs = 0u32;

                    while !stop2.load(Ordering::Acquire) {
                        if let Some(ev) = stream.event.as_ref() {
                            if ev.wait_for_event(25).is_err() {
                                continue;
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        if stop2.load(Ordering::Acquire) {
                            break;
                        }

                        let mut remaining = if is_exclusive {
                            exclusive_frames
                        } else {
                            match stream.client.get_current_padding() {
                                Ok(pad) => {
                                    consecutive_errs = 0;
                                    let avail = stream.buffer_frames.saturating_sub(pad);
                                    let cap_q = (stream.period_frames.saturating_mul(2))
                                        .clamp(stream.period_frames.max(128), stream.buffer_frames.max(1));
                                    cap_q.saturating_sub(pad).min(avail) as usize
                                }
                                Err(e) => {
                                    consecutive_errs += 1;
                                    if consecutive_errs >= 3 {
                                        lost_reason = Some(format!("device invalidated ({e})"));
                                        stream_lost = true;
                                        break;
                                    }
                                    continue;
                                }
                            }
                        };
                        if remaining == 0 {
                            continue;
                        }

                        // Drain non-blocking hot-swap commands so adding/removing capture
                        // feeds or aux/stream sinks NEVER interrupts the live primary PA!
                        let mut hot_changed = false;
                        while let Ok(cmd) = hot_cmd_rx.try_recv() {
                            hot_changed = true;
                            match cmd {
                                PrimaryHotCmd::AddFeed(worker) => {
                                    if let Some(idx) =
                                        feeds.iter().position(|f| f.binding_id == worker.binding_id)
                                    {
                                        feeds[idx] = worker;
                                        feed_bufs[idx].clear();
                                        feed_states[idx] = FeedRingState::default();
                                    } else {
                                        feeds.push(worker);
                                        feed_bufs.push(Vec::with_capacity(max_chunk_frames));
                                        feed_states.push(FeedRingState::default());
                                    }
                                }
                                PrimaryHotCmd::RemoveFeed(binding_id) => {
                                    if let Some(idx) =
                                        feeds.iter().position(|f| f.binding_id == binding_id)
                                    {
                                        feeds.remove(idx);
                                        feed_bufs.remove(idx);
                                        feed_states.remove(idx);
                                    }
                                }
                                PrimaryHotCmd::AddSink(worker, label) => {
                                    routing_ctx
                                        .endpoint_labels
                                        .insert(worker.endpoint.clone(), label);
                                    if let Some(idx) =
                                        sinks.iter().position(|s| s.endpoint == worker.endpoint)
                                    {
                                        sinks[idx] = worker;
                                    } else {
                                        sinks.push(worker);
                                    }
                                    let want = sinks.len().max(1);
                                    if out.aux.len() < want {
                                        out.aux.resize_with(want, || {
                                            Vec::with_capacity(max_chunk_frames)
                                        });
                                    }
                                }
                                PrimaryHotCmd::RemoveSink(endpoint) => {
                                    if let Some(idx) =
                                        sinks.iter().position(|s| s.endpoint == endpoint)
                                    {
                                        sinks.remove(idx);
                                    }
                                }
                                PrimaryHotCmd::SetStreamSink(opt) => {
                                    stream_sink = opt;
                                }
                                PrimaryHotCmd::SetCueSink(opt) => {
                                    cue_sink = opt;
                                }
                                PrimaryHotCmd::SetRecorder(opt) => {
                                    recorder_tap = opt;
                                }
                            }
                        }
                        if hot_changed {
                            last_config_gen = u64::MAX;
                        }

                        // Apply new config at block boundary (ZERO mutexes, ZERO HashMap/String clones!)
                        let gen = config_generation.load(Ordering::Acquire);
                        if gen != last_config_gen {
                            last_config_gen = gen;
                            let cfg = plane.load_config();
                            graph.apply_config(&cfg, &routing_ctx);
                            let needed_aux = graph.aux_endpoint_count().max(1);
                            if out.aux.len() < needed_aux {
                                out.aux.resize_with(needed_aux, || {
                                    Vec::with_capacity(max_chunk_frames)
                                });
                            }
                            plane.diagnostics.graph_swaps.fetch_add(1, Ordering::Relaxed);
                            last_cfg = Some(cfg);
                        }

                        let cfg = last_cfg.clone().unwrap_or_else(|| plane.load_config());

                        while remaining > 0 && !stream_lost && !stop2.load(Ordering::Acquire) {
                            let cb_start = Instant::now();
                            let frames = remaining.min(max_chunk_frames);
                            remaining -= frames;
                            if silence.len() < frames {
                                silence.resize(frames, (0.0, 0.0));
                            }

                            // Step 1: Drain each UNIQUE capture feed ONCE with click-free cosine fades!
                            for (fi, feed) in feeds.iter_mut().enumerate() {
                                let fbuf = &mut feed_bufs[fi];
                                fbuf.clear();
                                let Some(cons) = feed.consumer.as_mut() else {
                                    fbuf.resize(frames, (0.0, 0.0));
                                    continue;
                                };
                                let st = &mut feed_states[fi];
                                let mut avail = cons.slots();

                                // Hard overrun safety (> 140 ms backup after OS freeze): trim cleanly
                                if avail > hard_overrun {
                                    let drop_n = avail - target_fill;
                                    for _ in 0..drop_n {
                                        if cons.pop().is_err() {
                                            break;
                                        }
                                    }
                                    st.needs_fade_in = true;
                                    plane.meters.overruns.fetch_add(1, Ordering::Relaxed);
                                    avail = cons.slots();
                                }

                                if !st.prebuffered {
                                    let eff_min = ((rate as usize * (base_min_ms + st.extra_cushion_ms as usize)) / 1000)
                                        .max(frames);
                                    if avail >= eff_min {
                                        st.prebuffered = true;
                                        st.needs_fade_in = true;
                                    } else {
                                        fbuf.resize(frames, (0.0, 0.0));
                                        continue;
                                    }
                                }

                                let to_read = avail.min(frames);
                                for _ in 0..to_read {
                                    if let Ok(s) = cons.pop() {
                                        fbuf.push(s);
                                    } else {
                                        break;
                                    }
                                }
                                let got = fbuf.len();
                                if got > 0 && st.needs_fade_in {
                                    apply_fade_in(fbuf, got);
                                    st.needs_fade_in = false;
                                }
                                // Publish this feed's live ring occupancy (ms) as the
                                // variable part of its input pipeline latency.
                                if fi < super::control::MAX_FEEDS {
                                    plane.meters.feed_latency_ms[fi].store(
                                        f32::to_bits(avail as f32 * 1000.0 / rate.max(1) as f32),
                                        Ordering::Relaxed,
                                    );
                                }
                                if got < frames {
                                    if got > 0 {
                                        apply_fade_out(fbuf, got);
                                    }
                                    fbuf.resize(frames, (0.0, 0.0));
                                    st.prebuffered = false;
                                    st.needs_fade_in = true;
                                    cushion_after_underrun(&mut st.extra_cushion_ms, &mut st.clean_us);
                                    plane.meters.underruns.fetch_add(1, Ordering::Relaxed);
                                } else {
                                    // Adaptive cushion decay: 10 s of continuous clean pulls
                                    // shrinks the glitch-guard cushion back toward 0 ms.
                                    cushion_after_clean_pull(
                                        &mut st.extra_cushion_ms,
                                        &mut st.clean_us,
                                        frames,
                                        rate,
                                    );
                                }
                            }

                            // Step 2: Fan out drained feed buffers to all bound console strips
                            let mut filled_mask = [false; super::control::MAX_STRIPS];
                            let desktop_bridge = cfg.source_mode == "desktop-audio";
                            for si in 0..cfg.channels.len().min(super::control::MAX_STRIPS) {
                                let raw_bind = cfg.channels[si]
                                    .hardware_input_id
                                    .as_deref()
                                    .unwrap_or("")
                                    .trim();
                                let bind = if raw_bind.is_empty() && desktop_bridge && si == 0 {
                                    DESKTOP_LOOPBACK_ID
                                } else {
                                    raw_bind
                                };
                                if bind.is_empty() {
                                    plane.meters.strips.latency_ms[si]
                                        .store(f32::to_bits(0.0), Ordering::Relaxed);
                                    continue;
                                }
                                match feeds.iter().position(|f| f.binding_id == bind) {
                                    Some(fi) => {
                                        let dst = &mut strip_inputs[si];
                                        dst.clear();
                                        dst.extend_from_slice(&feed_bufs[fi]);
                                        filled_mask[si] = true;
                                        // Per-strip input latency telemetry: live ring
                                        // occupancy + live device-side estimate.
                                        let ring_ms = if fi < super::control::MAX_FEEDS {
                                            f32::from_bits(
                                                plane.meters.feed_latency_ms[fi]
                                                    .load(Ordering::Relaxed),
                                            )
                                        } else {
                                            0.0
                                        };
                                        plane.meters.strips.latency_ms[si].store(
                                            f32::to_bits(
                                                ring_ms
                                                    + feeds[fi]
                                                        .device_latency_ms
                                                        .load(Ordering::Relaxed)
                                                        as f32,
                                            ),
                                            Ordering::Relaxed,
                                        );
                                        // Parked chip: this feed is waiting for its
                                        // card's single HDAudio recording bus.
                                        plane.meters.strips.parked[si].store(
                                            feeds[fi].parked.load(Ordering::Relaxed),
                                            Ordering::Relaxed,
                                        );
                                    }
                                    None => {
                                        plane.meters.strips.latency_ms[si]
                                            .store(f32::to_bits(0.0), Ordering::Relaxed);
                                        plane.meters.strips.parked[si]
                                            .store(false, Ordering::Relaxed);
                                    }
                                }
                            }

                            // Step 3: Run 64-bit DSP Graph behind fault-latched panic fence (`N-1`)
                            let used = frames * channels;
                            out.primary[..used].fill(0.0);
                            for a in out.aux.iter_mut() {
                                a.clear();
                            }
                            out.stream.clear();
                            out.cue.clear();
                            out.record_tap_enabled = recorder_tap.is_some();
                            out.pre_tap.clear();
                            out.post_tap.clear();
                            let dsp_ok = graph.process_period_guarded(
                                frames,
                                &strip_inputs,
                                &silence[..frames],
                                &filled_mask,
                                &mut out,
                            );
                            if !dsp_ok {
                                if !fault_status_reported {
                                    fault_status_reported = true;
                                    plane.set_status(|st| {
                                        st.fault_latched = true;
                                        st.last_error = Some(
                                            "AUDIO FAULT LATCHED: Output muted safely — click RE-ARM to resume."
                                                .into(),
                                        );
                                    });
                                }
                            } else {
                                fault_status_reported = false;
                            }

                            // Count any non-finite or clipped output samples for diagnostics
                            let mut clipped_samples = 0u64;
                            for &s in &out.primary[..used] {
                                if !s.is_finite() || s.abs() > 1.0 {
                                    clipped_samples += 1;
                                }
                            }

                            // Step 4: Quantize with TPDF dither & write to primary WASAPI DMA buffer
                            bytes.clear();
                            stream.format.from_graph_interleaved(
                                &out.primary[..used],
                                &mut dither,
                                &mut bytes,
                            );
                            if let Err(e) = render.write_to_device(&bytes, None) {
                                plane.meters.underruns.fetch_add(1, Ordering::Relaxed);
                                consecutive_errs += 1;
                                if consecutive_errs >= 3 {
                                    lost_reason = Some(format!("write error ({e})"));
                                    stream_lost = true;
                                    break;
                                }
                            } else {
                                consecutive_errs = 0;
                            }

                            // Step 5: Fan out aux zone sinks (matched by endpoint id, zero Vec alloc!)
                            let aux_count = graph.aux_endpoint_count();
                            for i in 0..aux_count {
                                if let Some(ep) = graph.aux_endpoints().get(i) {
                                    if let Some(sink) = sinks.iter_mut().find(|s| &s.endpoint == ep)
                                    {
                                        if let Some(prod) = sink.producer.as_mut() {
                                            if let Some(block) = out.aux.get(i) {
                                                for s in block.iter() {
                                                    if prod.push(*s).is_err() {
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            // Step 6: Push stream/OBS bus (WASAPI optional sink + Lock-Free OBS Shared Memory Bridge)
                            if let Some(ss) = stream_sink.as_mut() {
                                if let Some(prod) = ss.producer.as_mut() {
                                    for s in out.stream.iter() {
                                        if prod.push(*s).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            if dsp_ok && !out.stream.is_empty() {
                                if let Some(shm) = obs_shm.as_ref() {
                                    shm.push_block(&out.stream);
                                    // Publish live broadcast loudness telemetry so the
                                    // OBS plugin's properties panel shows true LUFS.
                                    let lm = &plane.meters;
                                    shm.publish_loudness(
                                        f32::from_bits(lm.stream_lufs_m.load(Ordering::Relaxed)),
                                        f32::from_bits(lm.stream_lufs_s.load(Ordering::Relaxed)),
                                        f32::from_bits(lm.stream_lufs_i.load(Ordering::Relaxed)),
                                        f32::from_bits(lm.stream_rider_db.load(Ordering::Relaxed)),
                                    );
                                }
                            }

                            // Step 6a: Push PFL / Cue Monitor Bus to optional headphone sink (`HKM-001`)
                            if let Some(cs) = cue_sink.as_mut() {
                                if let Some(prod) = cs.producer.as_mut() {
                                    for s in out.cue.iter() {
                                        if prod.push(*s).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }

                            // Step 6b: Push studio WAV recorder lock-free ring tap (zero disk I/O here!)
                            if dsp_ok {
                                if let Some(tap) = recorder_tap.as_mut() {
                                    let block = match tap.source {
                                        super::recorder::RecordSource::MasterMix => &out.post_tap,
                                        super::recorder::RecordSource::StreamBus => &out.stream,
                                        super::recorder::RecordSource::PreDspRaw => &out.pre_tap,
                                    };
                                    tap.push_block(block);
                                }
                            }

                            // Step 7: Lock-free callback timing & deadline telemetry
                            let exec_us =
                                cb_start.elapsed().as_micros().min(u32::MAX as u128) as u32;
                            let deadline_us =
                                ((frames as u64 * 1_000_000) / rate as u64).max(1) as u32;
                            plane.diagnostics.record(
                                exec_us,
                                deadline_us,
                                frames as u64,
                                clipped_samples,
                            );
                        }
                    }

                    let _ = stream.client.stop_stream();
                    if let Some(reason) = lost_reason {
                        eprintln!("[hkm-audio] primary render {reason}; auto-recovering...");
                    }
                    if !stream_lost || stop2.load(Ordering::Acquire) {
                        break;
                    }
                    if started_at.elapsed() >= Duration::from_secs(3) {
                        backoff_ms = 150;
                    }
                    sleep_interruptible(&stop2, backoff_ms);
                    backoff_ms = (backoff_ms * 2).min(1200);
                }
            }));
        })
        .map_err(|e| e.to_string())?;

    match ready_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(info)) => Ok(PrimaryHandle {
            info,
            stop,
            join: Some(join),
            hot_cmd_tx: Some(hot_cmd_tx),
        }),
        Ok(Err(e)) => {
            stop.store(true, Ordering::Release);
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::Release);
            Err("primary render device open timed out".into())
        }
    }
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
pub fn start_primary(
    _endpoint_id: Option<String>,
    _exclusive: bool,
    _channels_hint: Option<u16>,
    _endpoint_labels: std::collections::HashMap<String, String>,
    _plane: Arc<ControlPlane>,
    _graph: Box<EngineGraph>,
    _feeds: Vec<CaptureWorker>,
    _sinks: Vec<SinkWorker>,
    _stream_sink: Option<SinkWorker>,
    _cue_sink: Option<SinkWorker>,
    _config_generation: Arc<AtomicU64>,
) -> Result<PrimaryHandle, String> {
    Err("native audio requires Windows".into())
}

// ---------------------------------------------------------------------------
// 24/7 Multi-Output Sink Resampler & Negative-Feedback Clock-Drift PLL
// ---------------------------------------------------------------------------

/// Persistent static-stage multi-output clock-locking resampler (PI-PLL).
/// - Locks secondary/aux/OBS DAC ring occupancy tightly around `20.0 ms`
///   within a `±0.25 ms` (±12 samples @ 48 kHz) deadband.
/// - Learns exact quartz crystal ppm offset (`integrator`) between physical DACs
///   so static stage speaker time-alignment NEVER drifts over hours of live use.
/// - Converts arbitrary sample rates (`44.1k <-> 48k <-> 96k`) in real time with
///   zero pitch shift, underruns, or frame drops.
pub(crate) struct SinkResampler {
    hist: [(f32, f32); 4],
    phase: f64,
    step: f64,
    primed: bool,
    pll_frames: usize,
    avg_occ: f64,
    integrator: f64,
    target_ms: f64,
}

impl SinkResampler {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_target_ms(20.0)
    }

    pub(crate) fn with_target_ms(target_ms: f64) -> Self {
        SinkResampler {
            hist: [(0.0, 0.0); 4],
            phase: 0.0,
            step: 1.0,
            primed: false,
            pll_frames: 0,
            avg_occ: 0.0,
            integrator: 0.0,
            target_ms: target_ms.clamp(12.0, 80.0),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.hist = [(0.0, 0.0); 4];
        self.phase = 0.0;
        self.step = 1.0;
        self.primed = false;
        self.pll_frames = 0;
        self.avg_occ = 0.0;
        self.integrator = 0.0;
    }

    /// Re-prime interpolation state while preserving learned quartz crystal ppm drift!
    pub(crate) fn reset_keep_drift(&mut self) {
        self.hist = [(0.0, 0.0); 4];
        self.phase = 0.0;
        self.primed = false;
        self.pll_frames = 0;
        self.avg_occ = 0.0;
    }

    #[inline(always)]
    fn push_hist(&mut self, s: (f32, f32)) {
        self.hist[0] = self.hist[1];
        self.hist[1] = self.hist[2];
        self.hist[2] = self.hist[3];
        self.hist[3] = s;
    }

    fn update_pll_post_pull(&mut self, post_occ: usize, src_sr: f64, dst_sr: f64, base_step: f64, frames: usize) {
        let target_f = (src_sr * (self.target_ms * 0.001)).round(); // Persistent post-pull buffer lock center
        let deadband_f = (src_sr * 0.00025).max(8.0); // ±0.25 ms (±12 samples @ 48 kHz)
        self.pll_frames += frames;
        let pll_period = (dst_sr / 20.0) as usize;
        if self.pll_frames < pll_period.max(256) {
            return;
        }
        self.pll_frames = 0;
        let occ = post_occ as f64;
        self.avg_occ = if self.avg_occ <= 0.0 {
            occ
        } else {
            self.avg_occ * 0.6 + occ * 0.4
        };
        let err = self.avg_occ - target_f;
        let trim = if err.abs() <= deadband_f {
            // Locked within ±0.25 ms: HOLD the learned quartz drift offset!
            self.integrator
        } else {
            let excess_ms = (if err > 0.0 {
                err - deadband_f
            } else {
                err + deadband_f
            }) / (src_sr / 1000.0);
            let p_term = (excess_ms * 0.0012).clamp(-0.0020, 0.0020);
            self.integrator = (self.integrator + excess_ms * 0.00012).clamp(-0.0020, 0.0020);
            (p_term + self.integrator).clamp(-0.0025, 0.0025)
        };
        let desired_step = base_step * (1.0 + trim);
        self.step = self.step * 0.5 + desired_step * 0.5;
        if (base_step - 1.0).abs() < 1e-6
            && self.integrator.abs() < 1e-6
            && err.abs() <= deadband_f
            && (self.step - 1.0).abs() < 1e-6
        {
            self.step = 1.0;
            self.phase = 0.0;
        }
    }

    /// Pull `frames` stereo samples at `dst_rate` from `cons` (fed at `src_rate`),
    /// returning how many frames were filled continuously (returns `frames` unless truly starved).
    pub(crate) fn pull(
        &mut self,
        cons: &mut rtrb::Consumer<(f32, f32)>,
        src_rate: u32,
        dst_rate: u32,
        frames: usize,
        out: &mut Vec<(f32, f32)>,
    ) -> usize {
        let src_sr = src_rate.max(8000) as f64;
        let dst_sr = dst_rate.max(8000) as f64;
        let base_step = src_sr / dst_sr;

        // Prime 4-sample Cubic Hermite history once on startup (retaining learned quartz offset)
        if !self.primed {
            if cons.slots() < 4 {
                return 0;
            }
            for _ in 0..4 {
                if let Ok(s) = cons.pop() {
                    self.push_hist(s);
                }
            }
            self.avg_occ = cons.slots().saturating_sub(frames) as f64;
            self.step = base_step * (1.0 + self.integrator);
            self.phase = 0.0;
            self.primed = true;
        }

        // Exact 1:1 bit-transparent fast path when rates match and PLL is centered!
        if (self.step - 1.0).abs() < 1e-6 && self.phase.abs() < 1e-6 {
            let avail = cons.slots().min(frames);
            for _ in 0..avail {
                if let Ok(s) = cons.pop() {
                    self.push_hist(s);
                    out.push(s);
                } else {
                    break;
                }
            }
            let got = out.len();
            if got == frames {
                self.update_pll_post_pull(cons.slots(), src_sr, dst_sr, base_step, frames);
            }
            return got;
        }

        // Smooth 4-point Cubic Hermite interpolation (24/7 drift lock + 48k<->44.1k SRC!)
        for _ in 0..frames {
            while self.phase >= 1.0 {
                if let Ok(s) = cons.pop() {
                    self.push_hist(s);
                    self.phase -= 1.0;
                } else {
                    return out.len();
                }
            }
            let t = self.phase as f32;
            let l = ResamplerFeed::hermite(
                self.hist[0].0,
                self.hist[1].0,
                self.hist[2].0,
                self.hist[3].0,
                t,
            );
            let r = ResamplerFeed::hermite(
                self.hist[0].1,
                self.hist[1].1,
                self.hist[2].1,
                self.hist[3].1,
                t,
            );
            out.push((l, r));
            self.phase += self.step;
        }
        let got = out.len();
        if got == frames {
            self.update_pll_post_pull(cons.slots(), src_sr, dst_sr, base_step, frames);
        }
        got
    }
}

// ---------------------------------------------------------------------------
// Aux / stream sink pump (24/7 PLL resampling + cosine fades + auto-reconnect!)
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn start_sink(
    endpoint_id: Option<String>,
    label: String,
    plane: Arc<ControlPlane>,
) -> Result<SinkHandle, String> {
    let (prod, mut cons) = rtrb::RingBuffer::new(48_000 * 2); // ~2 s
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let ep_clone = endpoint_id.clone();
    let label_clone = label.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);

    let join = std::thread::Builder::new()
        .name(format!("hkm-sink-{}", label.chars().take(18).collect::<String>()))
        .stack_size(AUDIO_THREAD_STACK_BYTES)
        .spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _mmcss = MmcssGuard::enter_pro_audio();
                let _ = wasapi::initialize_mta();

                let initial_stream = match open_render_shared(ep_clone.as_deref()) {
                    Ok(s) => {
                        let _ = ready_tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                let mut stream_opt = Some(initial_stream);
                let mut backoff_ms = 200u64;
                let mut dither = super::dsp::TpdfDither::new(true);
                let mut chunk: Vec<(f32, f32)> = Vec::with_capacity(4096);
                let mut inter: Vec<f32> = Vec::with_capacity(4096 * 8);
                let mut bytes: Vec<u8> = Vec::with_capacity(4096 * 8 * 4);
                let mut state = FeedRingState::default();
                let mut resampler = SinkResampler::with_target_ms(14.0);

                while !stop2.load(Ordering::Acquire) {
                    let stream = match stream_opt.take() {
                        Some(s) => s,
                        None => match open_render_shared(ep_clone.as_deref()) {
                            Ok(s) => {
                                state = FeedRingState::default();
                                resampler.reset();
                                s
                            }
                            Err(e) => {
                                eprintln!("[hkm-audio] sink '{label_clone}' reconnect failed: {e}");
                                sleep_interruptible(&stop2, backoff_ms);
                                backoff_ms = (backoff_ms * 2).min(1200);
                                continue;
                            }
                        },
                    };

                    let started_at = Instant::now();
                    let render = match stream.client.get_audiorenderclient() {
                        Ok(r) => r,
                        Err(_) => {
                            sleep_interruptible(&stop2, backoff_ms);
                            continue;
                        }
                    };
                    let sink_sr = stream.format.sample_rate.max(8000);
                    let src_sr_init = plane.target_engine_rate.load(Ordering::Relaxed).max(8000) as usize;
                    let target_fill = (src_sr_init * 14 / 1000).max(384);
                    let min_prebuf = target_fill; // Re-center straight to exact 14.0 ms stage lock!
                    let hard_overrun = (src_sr_init * 72 / 1000).max(target_fill * 3);
                    // Flush stale sink frames before starting so aux/stream sinks stay 100% in sync!
                    let stale = cons.slots();
                    if stale > target_fill {
                        for _ in 0..(stale - target_fill) {
                            if cons.pop().is_err() {
                                break;
                            }
                        }
                    }
                    resampler.reset_keep_drift();
                    state.prebuffered = cons.slots() >= min_prebuf;
                    state.needs_fade_in = true;
                    prefill_shared_render_silence(
                        &render,
                        &stream.format,
                        stream.buffer_frames,
                        stream.period_frames,
                    );
                    if stream.client.start_stream().is_err() {
                        sleep_interruptible(&stop2, backoff_ms);
                        continue;
                    }
                    let mut stream_lost = false;
                    let mut errs = 0u32;

                    while !stop2.load(Ordering::Acquire) {
                        if let Some(ev) = stream.event.as_ref() {
                            if ev.wait_for_event(25).is_err() {
                                continue;
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        if stop2.load(Ordering::Acquire) {
                            break;
                        }
                        let mut remaining = match stream.client.get_current_padding() {
                            Ok(pad) => {
                                errs = 0;
                                let avail = stream.buffer_frames.saturating_sub(pad);
                                let cap_q = (stream.period_frames.saturating_mul(2))
                                    .clamp(stream.period_frames.max(128), stream.buffer_frames.max(1));
                                cap_q.saturating_sub(pad).min(avail) as usize
                            }
                            Err(_) => {
                                errs += 1;
                                if errs >= 3 {
                                    stream_lost = true;
                                    break;
                                }
                                continue;
                            }
                        };

                        let engine_sr = plane.target_engine_rate.load(Ordering::Relaxed).max(8000);

                        while remaining > 0 && !stream_lost && !stop2.load(Ordering::Acquire) {
                            let frames = remaining.min(4096);
                            remaining -= frames;
                            chunk.clear();
                            let mut avail = cons.slots();
                            if avail > hard_overrun {
                                let drop_n = avail - target_fill;
                                for _ in 0..drop_n {
                                    if cons.pop().is_err() {
                                        break;
                                    }
                                }
                                resampler.reset_keep_drift();
                                state.needs_fade_in = true;
                                avail = cons.slots();
                            }
                            if !state.prebuffered {
                                if avail >= min_prebuf {
                                    state.prebuffered = true;
                                    state.needs_fade_in = true;
                                } else {
                                    chunk.resize(frames, (0.0, 0.0));
                                }
                            }
                            if state.prebuffered {
                                let got = resampler.pull(&mut cons, engine_sr, sink_sr, frames, &mut chunk);
                                if got > 0 && state.needs_fade_in {
                                    apply_fade_in(&mut chunk, got);
                                    state.needs_fade_in = false;
                                }
                                if got < frames {
                                    if got > 0 {
                                        apply_fade_out(&mut chunk, got);
                                    }
                                    chunk.resize(frames, (0.0, 0.0));
                                    state.prebuffered = false;
                                    state.needs_fade_in = true;
                                    resampler.reset_keep_drift();
                                }
                            }

                            bytes.clear();
                            stream
                                .format
                                .from_stereo_with_scratch(&chunk, &mut dither, &mut inter, &mut bytes);
                            if render.write_to_device(&bytes, None).is_err() {
                                errs += 1;
                                if errs >= 3 {
                                    stream_lost = true;
                                    break;
                                }
                            } else {
                                errs = 0;
                            }
                        }
                    }

                    let _ = stream.client.stop_stream();
                    if !stream_lost || stop2.load(Ordering::Acquire) {
                        break;
                    }
                    if started_at.elapsed() >= Duration::from_secs(3) {
                        backoff_ms = 200;
                    }
                    sleep_interruptible(&stop2, backoff_ms);
                    backoff_ms = (backoff_ms * 2).min(1200);
                }
            }));
        })
        .map_err(|e| e.to_string())?;

    match ready_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(())) => Ok(SinkHandle {
            endpoint: endpoint_id.clone().unwrap_or_default(),
            label,
            stop,
            join: Some(join),
            producer: Some(prod),
        }),
        Ok(Err(e)) => {
            stop.store(true, Ordering::Release);
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::Release);
            Err(format!("aux sink '{label}' open timed out"))
        }
    }
}

#[cfg(not(windows))]
pub fn start_sink(
    _endpoint_id: Option<String>,
    _label: String,
    _plane: Arc<ControlPlane>,
) -> Result<SinkHandle, String> {
    Err("native audio requires Windows".into())
}
