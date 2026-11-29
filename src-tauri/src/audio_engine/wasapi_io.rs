//! Native Windows WASAPI Real-Time Audio Backend (`wasapi_io.rs`).
//!
//! Zero browser/Chromium `getUserMedia`, zero WebAudio, zero Windows Speaker APOs:
//! - **MMCSS `"Pro Audio"` Thread Priority**: elevates both render and capture threads
//!   via `avrt.dll!AvSetMmThreadCharacteristicsW` so the Windows kernel schedules HKM
//!   ahead of browsers, UI, and OS background tasks.
//! - **Output Render Ladder**:
//!   1. **WASAPI Exclusive Event-Driven** (`AUDCLNT_SHAREMODE_EXCLUSIVE` +
//!      `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`): tries `Float32` → `24-in-32 PCM + TPDF` →
//!      `24-bit Packed PCM + TPDF` → `16-bit PCM + TPDF`, at 5 ms → 10 ms → device period.
//!      100% bypasses Windows mixer, `CAudioLimiter`, resampler, and OEM laptop APOs!
//!   2. **WASAPI Shared RAW Event-Driven** (`AUDCLNT_STREAMOPTIONS_RAW` via
//!      `IAudioClient2::SetClientProperties`): automatic failover if another app holds
//!      exclusive lock — STILL bypasses OEM laptop speaker APOs!
//! - **Input Capture Workers**:
//!   - Physical mics / USB interfaces / VB-Audio Virtual Cable opened via **WASAPI RAW**
//!     (`AUDCLNT_STREAMOPTIONS_RAW` — bypasses Windows Voice/Communications APOs!).
//!   - System Desktop Audio & Per-App Capture via native Windows Process-Exclusion Loopback
//!     feeding **directly into lock-free `rtrb` ring buffers** (zero IPC hop!).
//!   - Asynchronous clock-drift synchronization via **`StereoSincResampler` (`rubato`,
//!     >120 dB SNR)** with gentle PI fill-level tracking (zero dropped packets, zero clicks!).
//! - **Zero-Restart Self-Healing**: both render and capture threads automatically
//!   reconnect on `AUDCLNT_E_DEVICE_INVALIDATED` (USB replug, sample-rate switch, sleep/wake).

#![allow(clippy::missing_safety_doc)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer};

use super::core::{AudioEngineCore, EngineCommand, FftSamplePair, MeterFrame, RealtimeCounters};
use super::dsp::TpdfDither;
use super::params::{NativeAudioDeviceInfo, MAX_CHANNELS};
use super::resampler::StereoSincResampler;

/// Live runtime metadata updated by the active WASAPI render stream.
#[derive(Clone, Debug)]
pub struct ActiveStreamMeta {
    pub backend: String,
    pub exclusive_mode: bool,
    pub raw_mode: bool,
    pub sample_rate: u32,
    pub buffer_frames: u32,
    pub bit_depth: u16,
    pub output_channels: u16,
    pub round_trip_latency_ms: f64,
    pub output_device_name: String,
    pub last_error: Option<String>,
}

impl Default for ActiveStreamMeta {
    fn default() -> Self {
        Self {
            backend: "Idle".to_string(),
            exclusive_mode: false,
            raw_mode: false,
            sample_rate: 48_000,
            buffer_frames: 480,
            bit_depth: 32,
            output_channels: 2,
            round_trip_latency_ms: 0.0,
            output_device_name: "None".to_string(),
            last_error: None,
        }
    }
}

/// Handle for a running native capture worker feeding one channel strip.
pub struct CaptureWorkerHandle {
    pub target_key: String,
    pub label: String,
    pub stop: Arc<AtomicBool>,
    pub join: Option<JoinHandle<()>>,
}

impl CaptureWorkerHandle {
    pub fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Slot holding an input ring consumer for a channel strip (swapped atomically/briefly
/// ONLY when the user adds/changes a hardware input device — never locked per sample).
pub type StripInputSlot = Arc<Mutex<Option<Consumer<f32>>>>;

// ---------------------------------------------------------------------------
// Windows Implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use windows::core::{Interface, GUID, PCSTR, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::{
        eCapture, eConsole, eRender, AudioCategory_Media, AudioClientProperties,
        IAudioCaptureClient, IAudioClient, IAudioClient2, IAudioRenderClient, IMMDevice,
        IMMDeviceCollection, IMMDeviceEnumerator, MMDeviceEnumerator,
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
        AUDCLNT_STREAMOPTIONS_RAW, DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
        WAVEFORMATEXTENSIBLE_0,
    };
    use windows::Win32::Media::KernelStreaming::{
        KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    const WAVE_FORMAT_PCM_TAG: u16 = 1;
    const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
    const AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED: u32 = 0x8889_0019;
    const AUDCLNT_E_DEVICE_INVALIDATED: u32 = 0x8889_0004;

    // -----------------------------------------------------------------------
    // MMCSS "Pro Audio" Real-Time Thread Priority Guard (via avrt.dll)
    // -----------------------------------------------------------------------

    type AvSetMmThreadCharacteristicsWFn =
        unsafe extern "system" fn(PCWSTR, *mut u32) -> HANDLE;
    type AvRevertMmThreadCharacteristicsFn = unsafe extern "system" fn(HANDLE) -> BOOL;

    struct AvrtFns {
        set: AvSetMmThreadCharacteristicsWFn,
        revert: AvRevertMmThreadCharacteristicsFn,
    }

    fn load_avrt() -> Option<&'static AvrtFns> {
        static AVRT: OnceLock<Option<AvrtFns>> = OnceLock::new();
        AVRT.get_or_init(|| unsafe {
            let dll: Vec<u16> = "avrt.dll\0".encode_utf16().collect();
            let hmod = LoadLibraryW(PCWSTR(dll.as_ptr())).ok()?;
            let set_ptr =
                GetProcAddress(hmod, PCSTR(b"AvSetMmThreadCharacteristicsW\0".as_ptr()))?;
            let rev_ptr =
                GetProcAddress(hmod, PCSTR(b"AvRevertMmThreadCharacteristics\0".as_ptr()))?;
            Some(AvrtFns {
                set: std::mem::transmute::<_, AvSetMmThreadCharacteristicsWFn>(set_ptr),
                revert: std::mem::transmute::<_, AvRevertMmThreadCharacteristicsFn>(rev_ptr),
            })
        })
        .as_ref()
    }

    pub struct MmcssGuard {
        handle: HANDLE,
    }

    impl MmcssGuard {
        pub fn enter_pro_audio() -> Self {
            if let Some(avrt) = load_avrt() {
                let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
                let mut idx: u32 = 0;
                let h = unsafe { (avrt.set)(PCWSTR(task.as_ptr()), &mut idx) };
                if !h.is_invalid() && !h.0.is_null() {
                    return Self { handle: h };
                }
            }
            Self {
                handle: HANDLE(std::ptr::null_mut()),
            }
        }
    }

    impl Drop for MmcssGuard {
        fn drop(&mut self) {
            if !self.handle.0.is_null() {
                if let Some(avrt) = load_avrt() {
                    unsafe {
                        let _ = (avrt.revert)(self.handle);
                    }
                }
            }
        }
    }

    fn init_com_mta() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }

    fn read_endpoint_friendly_name(device: &IMMDevice, flow_is_capture: bool) -> String {
        let raw_id = unsafe {
            device
                .GetId()
                .ok()
                .and_then(|p| {
                    let s = p.to_string().ok();
                    CoTaskMemFree(Some(p.0 as *const c_void));
                    s
                })
                .unwrap_or_default()
        };
        let guid = raw_id
            .rsplit('.')
            .next()
            .unwrap_or(&raw_id);
        let sub = if flow_is_capture { "Capture" } else { "Render" };
        let path = format!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{}\{}\Properties",
            sub, guid
        );
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        if let Ok(props) = hklm.open_subkey(&path) {
            // Device description + adapter friendly name form Windows' full friendly name
            let dev_desc = props
                .get_value::<String, _>(r"{a45c254e-df1c-4efd-8020-67d146a850e0},2")
                .ok();
            let iface_name = props
                .get_value::<String, _>(r"{b3f8fa53-0004-438e-9003-51a46e139bfc},6")
                .ok();
            match (dev_desc, iface_name) {
                (Some(d), Some(i)) if !d.is_empty() && !i.is_empty() => {
                    return format!("{} ({})", d, i);
                }
                (Some(d), _) if !d.is_empty() => return d,
                _ => {}
            }
        }
        raw_id
    }

    fn read_device_id(device: &IMMDevice) -> String {
        unsafe {
            device
                .GetId()
                .ok()
                .and_then(|p| {
                    let s = p.to_string().ok();
                    CoTaskMemFree(Some(p.0 as *const c_void));
                    s
                })
                .unwrap_or_default()
        }
    }

    fn normalize_label(s: &str) -> String {
        let mut t = s.trim().to_ascii_lowercase();
        for prefix in ["default - ", "communications - "] {
            if let Some(rest) = t.strip_prefix(prefix) {
                t = rest.trim().to_string();
            }
        }
        t
    }

    /// Request `AUDCLNT_STREAMOPTIONS_RAW` via `IAudioClient2::SetClientProperties`
    /// so Windows bypasses hidden OEM laptop speaker/mic APOs even in Shared Mode!
    fn try_enable_raw_mode(client: &IAudioClient) -> bool {
        let Ok(client2) = client.cast::<IAudioClient2>() else {
            return false;
        };
        let props = AudioClientProperties {
            cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
            bIsOffload: BOOL(0),
            eCategory: AudioCategory_Media,
            Options: AUDCLNT_STREAMOPTIONS_RAW,
        };
        unsafe { client2.SetClientProperties(&props).is_ok() }
    }

    /// Enumerate all active Windows WASAPI Capture & Render endpoints.
    pub fn list_wasapi_devices() -> Vec<NativeAudioDeviceInfo> {
        init_com_mta();
        let mut out = Vec::new();
        let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
            (unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) })
        else {
            return out;
        };

        for (flow, is_cap, kind_str) in [
            (eCapture, true, "input"),
            (eRender, false, "output"),
        ] {
            let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
                .ok()
                .map(|d| read_device_id(&d))
                .unwrap_or_default();

            let Ok(coll): Result<IMMDeviceCollection, _> =
                (unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) })
            else {
                continue;
            };
            let count = unsafe { coll.GetCount().unwrap_or(0) };
            for i in 0..count {
                let Ok(dev) = (unsafe { coll.Item(i) }) else {
                    continue;
                };
                let id = read_device_id(&dev);
                let name = read_endpoint_friendly_name(&dev, is_cap);
                let mut channels = 2u16;
                let mut sample_rate = 48_000u32;
                if let Ok(client) = unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None) } {
                    if let Ok(mix_ptr) = unsafe { client.GetMixFormat() } {
                        if !mix_ptr.is_null() {
                            let wf = unsafe { *mix_ptr };
                            channels = wf.nChannels.max(1);
                            sample_rate = wf.nSamplesPerSec.max(8000);
                            unsafe { CoTaskMemFree(Some(mix_ptr as *const c_void)) };
                        }
                    }
                }
                out.push(NativeAudioDeviceInfo {
                    is_default: !default_id.is_empty() && id == default_id,
                    id,
                    name,
                    kind: kind_str.to_string(),
                    channels,
                    sample_rate,
                    backend: "WASAPI".to_string(),
                });
            }
        }
        out
    }

    fn resolve_device(
        flow_is_capture: bool,
        id_hint: Option<&str>,
        label_hint: Option<&str>,
    ) -> Result<(IMMDevice, String), String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator) failed: {}", e))?;
        let flow = if flow_is_capture { eCapture } else { eRender };

        // 1. Direct Windows MMDevice ID lookup (e.g. "{0.0.0.00000000}.{guid}")
        if let Some(id) = id_hint {
            let trimmed = id.trim();
            if trimmed.starts_with("{0.0.") {
                let wide: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
                if let Ok(dev) = unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) } {
                    let name = read_endpoint_friendly_name(&dev, flow_is_capture);
                    return Ok((dev, name));
                }
            }
        }

        // 2. Match by normalized friendly name (bridges browser MediaDeviceInfo.label seamlessly!)
        let norm_label = label_hint
            .map(normalize_label)
            .filter(|s| !s.is_empty() && s != "default" && s != "system default output");
        if let Some(target) = norm_label {
            if let Ok(coll) = unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) } {
                let count = unsafe { coll.GetCount().unwrap_or(0) };
                let mut partial_match: Option<(IMMDevice, String)> = None;
                for i in 0..count {
                    if let Ok(dev) = unsafe { coll.Item(i) } {
                        let name = read_endpoint_friendly_name(&dev, flow_is_capture);
                        let norm_name = normalize_label(&name);
                        if norm_name == target {
                            return Ok((dev, name));
                        }
                        if partial_match.is_none()
                            && (norm_name.contains(&target) || target.contains(&norm_name))
                        {
                            partial_match = Some((dev, name));
                        }
                    }
                }
                if let Some(found) = partial_match {
                    return Ok(found);
                }
            }
        }

        // 3. Fallback to OS Console Default endpoint
        let dev = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
            .map_err(|e| format!("GetDefaultAudioEndpoint failed: {}", e))?;
        let name = read_endpoint_friendly_name(&dev, flow_is_capture);
        Ok((dev, name))
    }

    // -----------------------------------------------------------------------
    // Sample Format Encoding / Decoding (Zero-Allocation)
    // -----------------------------------------------------------------------

    #[derive(Clone, Copy, Debug)]
    enum OutputFormat {
        Float32,
        Int24In32,
        Int24Packed,
        Int16,
    }

    impl OutputFormat {
        fn bit_depth(self) -> u16 {
            match self {
                Self::Float32 => 32,
                Self::Int24In32 | Self::Int24Packed => 24,
                Self::Int16 => 16,
            }
        }

        fn container_bytes(self) -> usize {
            match self {
                Self::Float32 | Self::Int24In32 => 4,
                Self::Int24Packed => 3,
                Self::Int16 => 2,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Float32 => "32-bit Float",
                Self::Int24In32 => "24-bit PCM (in 32)",
                Self::Int24Packed => "24-bit PCM",
                Self::Int16 => "16-bit PCM",
            }
        }
    }

    fn speaker_mask_for_channels(ch: u16) -> u32 {
        match ch {
            1 => 0x4,       // FC
            2 => 0x3,       // FL | FR
            4 => 0x33,      // FL | FR | BL | BR
            6 => 0x3F,      // 5.1
            8 => 0x63F,     // 7.1
            _ => 0,         // generic direct channel assignment
        }
    }

    fn build_wave_format(channels: u16, sample_rate: u32, fmt: OutputFormat) -> WAVEFORMATEXTENSIBLE {
        let (bits_container, valid_bits, subformat): (u16, u16, GUID) = match fmt {
            OutputFormat::Float32 => (32, 32, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
            OutputFormat::Int24In32 => (32, 24, KSDATAFORMAT_SUBTYPE_PCM),
            OutputFormat::Int24Packed => (24, 24, KSDATAFORMAT_SUBTYPE_PCM),
            OutputFormat::Int16 => (16, 16, KSDATAFORMAT_SUBTYPE_PCM),
        };
        let block_align = channels * (bits_container / 8);
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: channels,
                nSamplesPerSec: sample_rate,
                nAvgBytesPerSec: sample_rate * block_align as u32,
                nBlockAlign: block_align,
                wBitsPerSample: bits_container,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: valid_bits,
            },
            dwChannelMask: speaker_mask_for_channels(channels),
            SubFormat: subformat,
        }
    }

    /// Write 64-bit interleaved samples directly to WASAPI render buffer with TPDF dither
    /// on all integer DAC formats.
    unsafe fn write_output_samples(
        dst_ptr: *mut u8,
        samples_f64: &[f64],
        fmt: OutputFormat,
        dither: &mut TpdfDither,
    ) {
        match fmt {
            OutputFormat::Float32 => {
                let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut f32, samples_f64.len());
                for (d, &s) in dst.iter_mut().zip(samples_f64.iter()) {
                    *d = s.clamp(-1.0, 1.0) as f32;
                }
            }
            OutputFormat::Int24In32 => {
                let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut i32, samples_f64.len());
                for (d, &s) in dst.iter_mut().zip(samples_f64.iter()) {
                    *d = dither.quantize_i24_in_i32(s);
                }
            }
            OutputFormat::Int24Packed => {
                let dst = std::slice::from_raw_parts_mut(dst_ptr, samples_f64.len() * 3);
                for (i, &s) in samples_f64.iter().enumerate() {
                    let b = dither.quantize_i24_le(s);
                    let off = i * 3;
                    dst[off] = b[0];
                    dst[off + 1] = b[1];
                    dst[off + 2] = b[2];
                }
            }
            OutputFormat::Int16 => {
                let dst = std::slice::from_raw_parts_mut(dst_ptr as *mut i16, samples_f64.len());
                for (d, &s) in dst.iter_mut().zip(samples_f64.iter()) {
                    *d = dither.quantize_i16(s);
                }
            }
        }
    }

    #[derive(Clone, Copy)]
    struct CaptureFormat {
        channels: usize,
        sample_rate: u32,
        bits_per_sample: u16,
        is_float: bool,
    }

    unsafe fn parse_wave_format(wf: *const WAVEFORMATEX) -> CaptureFormat {
        let base = *wf;
        let mut is_float = base.wFormatTag == WAVE_FORMAT_IEEE_FLOAT_TAG;
        if base.wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16 && base.cbSize >= 22 {
            let ext = *(wf as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            is_float = sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        }
        CaptureFormat {
            channels: (base.nChannels as usize).max(1),
            sample_rate: base.nSamplesPerSec.max(8000),
            bits_per_sample: base.wBitsPerSample,
            is_float,
        }
    }

    fn decode_capture_to_stereo(
        raw: &[u8],
        frames: usize,
        fmt: CaptureFormat,
        out_stereo: &mut Vec<f32>,
    ) {
        out_stereo.clear();
        out_stereo.reserve(frames * 2);
        let bps = (fmt.bits_per_sample as usize / 8).max(1);
        let frame_bytes = fmt.channels * bps;

        for f in 0..frames {
            let base = f * frame_bytes;
            if base + bps > raw.len() {
                break;
            }
            let l = decode_sample(&raw[base..], fmt.is_float, fmt.bits_per_sample);
            let r = if fmt.channels >= 2 && base + 2 * bps <= raw.len() {
                decode_sample(&raw[base + bps..], fmt.is_float, fmt.bits_per_sample)
            } else {
                l
            };
            out_stereo.push(l);
            out_stereo.push(r);
        }
    }

    #[inline(always)]
    fn decode_sample(b: &[u8], is_float: bool, bits: u16) -> f32 {
        match (is_float, bits) {
            (true, 32) if b.len() >= 4 => {
                let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                if v.is_finite() { v.clamp(-16.0, 16.0) } else { 0.0 }
            }
            (false, 16) if b.len() >= 2 => {
                i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0
            }
            (false, 24) if b.len() >= 3 => {
                let sign = if (b[2] & 0x80) != 0 { 0xFF } else { 0x00 };
                let v = i32::from_le_bytes([b[0], b[1], b[2], sign]);
                (v as f64 / 8_388_608.0) as f32
            }
            (false, 32) if b.len() >= 4 => {
                let v = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                (v as f64 / 2_147_483_648.0) as f32
            }
            _ => 0.0,
        }
    }

    // -----------------------------------------------------------------------
    // Native WASAPI Capture Worker (Direct to Lock-Free `rtrb` Ring Buffer!)
    // -----------------------------------------------------------------------

    pub fn spawn_capture_worker(
        strip_index: usize,
        target_id: String,
        target_label: String,
        target_rate: Arc<AtomicU32>,
        mut ring_tx: Producer<f32>,
    ) -> CaptureWorkerHandle {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = stop.clone();
        let id_clone = target_id.clone();
        let label_clone = target_label.clone();

        let join = thread::Builder::new()
            .name(format!("hkm-cap-ch{}", strip_index + 1))
            .spawn(move || {
                init_com_mta();
                let _mmcss = MmcssGuard::enter_pro_audio();
                let mut backoff_ms = 200u64;

                while !stop_clone.load(Ordering::Relaxed) {
                    let started = Instant::now();
                    let res = run_capture_session(
                        &id_clone,
                        &label_clone,
                        &target_rate,
                        &stop_clone,
                        &mut ring_tx,
                    );
                    if stop_clone.load(Ordering::Relaxed) {
                        break;
                    }
                    if started.elapsed() >= Duration::from_secs(3) {
                        backoff_ms = 200;
                    }
                    if let Err(err) = res {
                        eprintln!(
                            "[HKM Native Audio] CH{} capture ('{}') interrupted: {}; reconnecting in {}ms",
                            strip_index + 1,
                            label_clone,
                            err,
                            backoff_ms
                        );
                    }
                    sleep_interruptible(&stop_clone, backoff_ms);
                    backoff_ms = (backoff_ms * 2).min(1200);
                }
            })
            .expect("spawn hkm native capture worker");

        CaptureWorkerHandle {
            target_key: target_id,
            label: target_label,
            stop,
            join: Some(join),
        }
    }

    fn run_capture_session(
        target_id: &str,
        target_label: &str,
        target_rate: &Arc<AtomicU32>,
        stop: &AtomicBool,
        ring_tx: &mut Producer<f32>,
    ) -> Result<(), String> {
        let is_desktop_loopback = target_id == "native-desktop-audio";
        let app_pid: Option<u32> = target_id
            .strip_prefix("native-app-audio:")
            .and_then(|s| s.parse::<u32>().ok());
        let is_process_loopback = is_desktop_loopback || app_pid.is_some();

        let (audio_client, cap_fmt, use_event) = if is_process_loopback {
            let client = crate::win_audio::activate_process_loopback_client(app_pid)?;
            let dst_sr = target_rate.load(Ordering::Relaxed).clamp(44_100, 96_000);
            // Microsoft ApplicationLoopback sample contract:
            // Virtual `VAD\Process_Loopback` clients do NOT implement GetMixFormat() and reject
            // AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM with E_INVALIDARG (0x80070057).
            // Initialize directly with plain WAVEFORMATEX + LOOPBACK | EVENTCALLBACK.
            let wf_f32 = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT_TAG,
                nChannels: 2,
                nSamplesPerSec: dst_sr,
                nAvgBytesPerSec: dst_sr * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let wf_i16 = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM_TAG,
                nChannels: 2,
                nSamplesPerSec: dst_sr,
                nAvgBytesPerSec: dst_sr * 4,
                nBlockAlign: 4,
                wBitsPerSample: 16,
                cbSize: 0,
            };

            let ev_flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
            let poll_flags = AUDCLNT_STREAMFLAGS_LOOPBACK;

            let (fmt, has_ev) = if unsafe {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, ev_flags, 200_000, 0, &wf_f32, None)
            }
            .is_ok()
            {
                (
                    CaptureFormat {
                        channels: 2,
                        sample_rate: dst_sr,
                        bits_per_sample: 32,
                        is_float: true,
                    },
                    true,
                )
            } else if unsafe {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, ev_flags, 200_000, 0, &wf_i16, None)
            }
            .is_ok()
            {
                (
                    CaptureFormat {
                        channels: 2,
                        sample_rate: dst_sr,
                        bits_per_sample: 16,
                        is_float: false,
                    },
                    true,
                )
            } else if unsafe {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, ev_flags, 0, 0, &wf_i16, None)
            }
            .is_ok()
            {
                (
                    CaptureFormat {
                        channels: 2,
                        sample_rate: dst_sr,
                        bits_per_sample: 16,
                        is_float: false,
                    },
                    true,
                )
            } else {
                unsafe {
                    client
                        .Initialize(AUDCLNT_SHAREMODE_SHARED, poll_flags, 200_000, 0, &wf_i16, None)
                        .map_err(|e| format!("Process loopback Initialize failed: {}", e))?;
                }
                (
                    CaptureFormat {
                        channels: 2,
                        sample_rate: dst_sr,
                        bits_per_sample: 16,
                        is_float: false,
                    },
                    false,
                )
            };
            (client, fmt, has_ev)
        } else {
            let (dev, _resolved_name) =
                resolve_device(true, Some(target_id), Some(target_label))?;
            let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }
                .map_err(|e| format!("Capture Activate(IAudioClient) failed: {}", e))?;

            // Enable AUDCLNT_STREAMOPTIONS_RAW to strip Windows Voice/Mic APOs!
            let _ = try_enable_raw_mode(&client);

            let mix_ptr = unsafe { client.GetMixFormat() }
                .map_err(|e| format!("Capture GetMixFormat failed: {}", e))?;
            let fmt = unsafe { parse_wave_format(mix_ptr) };

            let init_res = unsafe {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    200_000, // 20 ms buffer
                    0,
                    mix_ptr,
                    None,
                )
            };
            unsafe { CoTaskMemFree(Some(mix_ptr as *const c_void)) };
            init_res.map_err(|e| format!("Capture Initialize failed: {}", e))?;
            (client, fmt, true)
        };

        let event = if use_event {
            let ev = unsafe { CreateEventW(None, BOOL(0), BOOL(0), PCWSTR::null()) }
                .map_err(|e| format!("Capture CreateEventW failed: {}", e))?;
            if let Err(e) = unsafe { audio_client.SetEventHandle(ev) } {
                let _ = unsafe { CloseHandle(ev) };
                return Err(format!("Capture SetEventHandle failed: {}", e));
            }
            Some(ev)
        } else {
            None
        };

        let cap_client: IAudioCaptureClient = unsafe { audio_client.GetService() }
            .map_err(|e| format!("Capture GetService(IAudioCaptureClient) failed: {}", e))?;

        unsafe { audio_client.Start() }
            .map_err(|e| format!("Capture Start failed: {}", e))?;

        let mut current_dst_sr = target_rate.load(Ordering::Relaxed).max(8000);
        let mut resampler = StereoSincResampler::new(cap_fmt.sample_rate, current_dst_sr, true);
        let mut decoded_stereo: Vec<f32> = Vec::with_capacity(4096);
        let mut resampled_stereo: Vec<f32> = Vec::with_capacity(4096);
        let bps = (cap_fmt.bits_per_sample as usize / 8).max(1);
        let frame_bytes = cap_fmt.channels * bps;

        // Target ring fill cushion: ~28 ms stereo frames (absorbs asynchronous 10 ms
        // WASAPI capture/render sawtooth phase jitter cleanly so the ring stays between
        // 18 ms and 38 ms and NEVER hits zero or stutters!).
        let target_fill_samples = ((current_dst_sr as f64 * 0.028).round() as usize) * 2;
        let max_fill_samples = ((current_dst_sr as f64 * 0.120).round() as usize) * 2;

        let mut exit_err: Option<String> = None;

        while !stop.load(Ordering::Relaxed) {
            if let Some(ev) = event {
                // Even if a virtual cable / USB driver temporarily misses an event
                // pulse after power-state transition, fall through after 40 ms to
                // drain any pending packet so capture NEVER silently dies with time!
                let _ = unsafe { WaitForSingleObject(ev, 40) };
            } else {
                thread::sleep(Duration::from_millis(8));
            }

            // Rebuild resampler cleanly if output sample rate changed (e.g. device switch)
            let latest_dst = target_rate.load(Ordering::Relaxed).max(8000);
            if latest_dst != current_dst_sr {
                current_dst_sr = latest_dst;
                resampler = StereoSincResampler::new(cap_fmt.sample_rate, current_dst_sr, true);
            }

            loop {
                let packet_frames = match unsafe { cap_client.GetNextPacketSize() } {
                    Ok(n) => n,
                    Err(e) => {
                        exit_err = Some(format!("GetNextPacketSize failed: {}", e));
                        break;
                    }
                };
                if packet_frames == 0 {
                    break;
                }

                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames: u32 = 0;
                let mut flags: u32 = 0;
                if let Err(e) = unsafe {
                    cap_client.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                } {
                    exit_err = Some(format!("Capture GetBuffer failed: {}", e));
                    break;
                }

                let n_frames = num_frames as usize;
                let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;

                if n_frames > 0 {
                    if is_silent || data_ptr.is_null() {
                        decoded_stereo.clear();
                        decoded_stereo.resize(n_frames * 2, 0.0);
                    } else {
                        let byte_len = n_frames * frame_bytes;
                        let slice = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                        decode_capture_to_stereo(slice, n_frames, cap_fmt, &mut decoded_stereo);
                    }

                    // Gentle PI clock-drift adaptation against ring-buffer fill level!
                    let cap_total = ring_tx.buffer().capacity();
                    let occupied = cap_total.saturating_sub(ring_tx.slots());
                    let fill_err = ((occupied as f64) - (target_fill_samples as f64))
                        / (target_fill_samples.max(256) as f64);
                    resampler.adapt_clock_drift(fill_err);

                    resampled_stereo.clear();
                    resampler.process_interleaved(&decoded_stereo, &mut resampled_stereo);

                    // Write into lock-free rtrb ring (never blocks!)
                    let free = ring_tx.slots();
                    if free >= resampled_stereo.len() && occupied < max_fill_samples {
                        if let Ok(mut chunk) = ring_tx.write_chunk_uninit(resampled_stereo.len()) {
                            let (first, second) = chunk.as_mut_slices();
                            let f_len = first.len();
                            for (dst, &src) in first.iter_mut().zip(resampled_stereo[..f_len].iter())
                            {
                                dst.write(src);
                            }
                            for (dst, &src) in
                                second.iter_mut().zip(resampled_stereo[f_len..].iter())
                            {
                                dst.write(src);
                            }
                            unsafe { chunk.commit_all() };
                        }
                    }
                }

                let _ = unsafe { cap_client.ReleaseBuffer(num_frames) };
            }

            if exit_err.is_some() {
                break;
            }
        }

        let _ = unsafe { audio_client.Stop() };
        if let Some(ev) = event {
            let _ = unsafe { CloseHandle(ev) };
        }

        if let Some(err) = exit_err {
            Err(err)
        } else {
            Ok(())
        }
    }

    // -----------------------------------------------------------------------
    // Native WASAPI Exclusive / RAW Render Engine Loop
    // -----------------------------------------------------------------------

    fn try_open_exclusive(
        device: &IMMDevice,
        preferred_sr: u32,
        channels: u16,
    ) -> Result<(IAudioClient, u32, u32, u16, OutputFormat), String> {
        // Read endpoint's preferred mix rate as secondary rate fallback
        let native_sr = unsafe {
            device
                .Activate::<IAudioClient>(CLSCTX_ALL, None)
                .ok()
                .and_then(|c| c.GetMixFormat().ok())
                .map(|p| {
                    let sr = (*p).nSamplesPerSec;
                    CoTaskMemFree(Some(p as *const c_void));
                    sr
                })
                .unwrap_or(48_000)
        };

        let mut rates = vec![preferred_sr];
        if native_sr != preferred_sr {
            rates.push(native_sr);
        }
        if !rates.contains(&48_000) {
            rates.push(48_000);
        }
        if !rates.contains(&44_100) {
            rates.push(44_100);
        }

        // Highest bit-depth / dynamic range first!
        let formats = [
            OutputFormat::Float32,
            OutputFormat::Int24In32,
            OutputFormat::Int24Packed,
            OutputFormat::Int16,
        ];
        // Lowest glitch-free hardware latency first: 5 ms -> 10 ms -> device default
        let periods_100ns = [50_000i64, 100_000i64, 0i64];

        let mut last_err = String::new();

        for &sr in &rates {
            for &fmt in &formats {
                let wf_ext = build_wave_format(channels, sr, fmt);
                let wf_ptr = &wf_ext as *const WAVEFORMATEXTENSIBLE as *const WAVEFORMATEX;

                for &req_period in &periods_100ns {
                    let mut period = req_period;
                    for align_try in 0..2 {
                        let client: IAudioClient = match unsafe { device.Activate(CLSCTX_ALL, None) }
                        {
                            Ok(c) => c,
                            Err(e) => return Err(format!("Activate(IAudioClient) failed: {}", e)),
                        };
                        if period == 0 {
                            let mut def_p = 0i64;
                            let mut min_p = 0i64;
                            if unsafe { client.GetDevicePeriod(Some(&mut def_p), Some(&mut min_p)) }
                                .is_ok()
                            {
                                period = if min_p >= 30_000 { min_p } else { def_p }.max(30_000);
                            } else {
                                period = 100_000;
                            }
                        }
                        let init = unsafe {
                            client.Initialize(
                                AUDCLNT_SHAREMODE_EXCLUSIVE,
                                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                                period,
                                period,
                                wf_ptr,
                                None,
                            )
                        };
                        match init {
                            Ok(()) => {
                                let frames = unsafe { client.GetBufferSize() }
                                    .map_err(|e| format!("GetBufferSize failed: {}", e))?;
                                return Ok((client, sr, frames, channels, fmt));
                            }
                            Err(e) => {
                                let code = e.code().0 as u32;
                                if code == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED && align_try == 0 {
                                    if let Ok(aligned_f) = unsafe { client.GetBufferSize() } {
                                        let aligned_100ns = ((aligned_f as f64) * 10_000_000.0
                                            / (sr as f64))
                                            .round()
                                            as i64;
                                        if aligned_100ns > 0 {
                                            period = aligned_100ns;
                                            continue;
                                        }
                                    }
                                }
                                last_err = format!(
                                    "{}Hz {} ({}): 0x{:08X}",
                                    sr,
                                    fmt.label(),
                                    period / 10_000,
                                    code
                                );
                                break;
                            }
                        }
                    }
                }
            }
        }
        Err(format!("WASAPI Exclusive unavailable ({})", last_err))
    }

    fn try_open_shared_raw(
        device: &IMMDevice,
    ) -> Result<(IAudioClient, u32, u32, u16, OutputFormat, bool), String> {
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("Activate(IAudioClient) failed: {}", e))?;

        // Bypass OEM laptop speaker APOs in Shared Mode via AUDCLNT_STREAMOPTIONS_RAW!
        let raw_ok = try_enable_raw_mode(&client);

        let mix_ptr = unsafe { client.GetMixFormat() }
            .map_err(|e| format!("GetMixFormat failed: {}", e))?;
        let wf = unsafe { *mix_ptr };
        let parsed = unsafe { parse_wave_format(mix_ptr) };
        let out_fmt = match (parsed.is_float, parsed.bits_per_sample) {
            (true, 32) => OutputFormat::Float32,
            (false, 32) => OutputFormat::Int24In32,
            (false, 24) => OutputFormat::Int24Packed,
            _ => OutputFormat::Int16,
        };

        let mut def_p = 0i64;
        let mut min_p = 0i64;
        let _ = unsafe { client.GetDevicePeriod(Some(&mut def_p), Some(&mut min_p)) };
        let buf_100ns = def_p.max(100_000); // ~10 ms native shared quantum

        let init_res = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                buf_100ns,
                0,
                mix_ptr,
                None,
            )
        };
        unsafe { CoTaskMemFree(Some(mix_ptr as *const c_void)) };
        init_res.map_err(|e| format!("Shared RAW Initialize failed: {}", e))?;

        let frames = unsafe { client.GetBufferSize() }
            .map_err(|e| format!("Shared GetBufferSize failed: {}", e))?;

        Ok((
            client,
            wf.nSamplesPerSec.max(8000),
            frames,
            wf.nChannels.max(1),
            out_fmt,
            raw_ok,
        ))
    }

    #[derive(Clone, Copy, Default)]
    struct StripRingState {
        prebuffered: bool,
        needs_fade_in: bool,
    }

    /// Apply a 32-sample smooth cosine fade-out on transient underrun so the PA
    /// NEVER produces a hard click/pop when a capture packet arrives late.
    #[inline]
    fn apply_stereo_fade_out(buf: &mut [f32], valid_samples: usize) {
        let valid_frames = valid_samples / 2;
        let fade_frames = valid_frames.min(32);
        if fade_frames == 0 {
            return;
        }
        let start_frame = valid_frames - fade_frames;
        for f in 0..fade_frames {
            let phase = (f as f32 + 1.0) / (fade_frames as f32);
            let gain = 0.5 * (1.0 + (std::f32::consts::PI * phase).cos());
            let idx = (start_frame + f) * 2;
            buf[idx] *= gain;
            buf[idx + 1] *= gain;
        }
    }

    /// Apply a 32-sample smooth cosine fade-in when an input strip resumes.
    #[inline]
    fn apply_stereo_fade_in(buf: &mut [f32], frames: usize) {
        let fade_frames = frames.min(32);
        for f in 0..fade_frames {
            let phase = (f as f32 + 1.0) / (fade_frames as f32);
            let gain = 0.5 * (1.0 - (std::f32::consts::PI * phase).cos());
            let idx = f * 2;
            buf[idx] *= gain;
            buf[idx + 1] *= gain;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_wasapi_render_loop(
        stop: Arc<AtomicBool>,
        output_id: Option<String>,
        output_label: Option<String>,
        prefer_exclusive: bool,
        requested_sr: u32,
        target_rate: Arc<AtomicU32>,
        meta: Arc<Mutex<ActiveStreamMeta>>,
        counters: Arc<RealtimeCounters>,
        latest_params: Arc<crate::audio_engine::core::LatestParamsSync>,
        mut engine: AudioEngineCore,
        mut cmd_rx: Consumer<EngineCommand>,
        input_slots: Arc<Vec<StripInputSlot>>,
        mut fft_tx: Producer<FftSamplePair>,
        mut meter_tx: Producer<MeterFrame>,
    ) {
        init_com_mta();
        let _mmcss = MmcssGuard::enter_pro_audio();

        // Pre-allocate ZERO-ALLOC audio callback scratch buffers!
        let max_frames = 8192usize;
        let mut strip_scratch: Vec<Vec<f32>> =
            (0..MAX_CHANNELS).map(|_| vec![0.0_f32; max_frames * 2]).collect();
        let mut strip_has_data = [false; MAX_CHANNELS];
        let mut strip_ring_state = [StripRingState::default(); MAX_CHANNELS];
        let mut out_f64: Vec<f64> = vec![0.0_f64; max_frames * 32];
        let mut dither = TpdfDither::new(0x484B_4D5F_5632_0001);
        let mut applied_gen = latest_params.generation.load(Ordering::Acquire);

        let mut try_exclusive = prefer_exclusive;
        let mut backoff_ms = 200u64;

        while !stop.load(Ordering::Relaxed) {
            let started = Instant::now();
            let (dev, dev_name) = match resolve_device(
                false,
                output_id.as_deref(),
                output_label.as_deref(),
            ) {
                Ok(v) => v,
                Err(err) => {
                    if let Ok(mut m) = meta.lock() {
                        m.last_error = Some(err.clone());
                    }
                    sleep_interruptible(&stop, backoff_ms);
                    backoff_ms = (backoff_ms * 2).min(1500);
                    continue;
                }
            };

            // Determine native channel count (supports 2ch stereo AND 5.1/7.1/pro multi-ch!)
            let native_ch = unsafe {
                dev.Activate::<IAudioClient>(CLSCTX_ALL, None)
                    .ok()
                    .and_then(|c| c.GetMixFormat().ok())
                    .map(|p| {
                        let c = (*p).nChannels.clamp(2, 32);
                        CoTaskMemFree(Some(p as *const c_void));
                        c
                    })
                    .unwrap_or(2)
            };

            let opened = if try_exclusive {
                match try_open_exclusive(&dev, requested_sr, native_ch)
                    .or_else(|_| try_open_exclusive(&dev, requested_sr, 2))
                {
                    Ok((client, sr, frames, ch, fmt)) => Ok((client, sr, frames, ch, fmt, true, true)),
                    Err(excl_err) => {
                        eprintln!(
                            "[HKM Native Audio] WASAPI Exclusive unavailable on '{}': {} — falling back to WASAPI Shared RAW (APO Bypass).",
                            dev_name, excl_err
                        );
                        try_exclusive = false;
                        try_open_shared_raw(&dev)
                            .map(|(c, sr, f, ch, fmt, raw)| (c, sr, f, ch, fmt, false, raw))
                    }
                }
            } else {
                try_open_shared_raw(&dev)
                    .map(|(c, sr, f, ch, fmt, raw)| (c, sr, f, ch, fmt, false, raw))
            };

            let (client, sr, buf_frames, out_ch, out_fmt, is_exclusive, is_raw) = match opened {
                Ok(v) => v,
                Err(err) => {
                    if let Ok(mut m) = meta.lock() {
                        m.last_error = Some(err);
                    }
                    sleep_interruptible(&stop, backoff_ms);
                    backoff_ms = (backoff_ms * 2).min(1500);
                    continue;
                }
            };

            let event = match unsafe { CreateEventW(None, BOOL(0), BOOL(0), PCWSTR::null()) } {
                Ok(ev) => ev,
                Err(_) => {
                    sleep_interruptible(&stop, 300);
                    continue;
                }
            };
            if unsafe { client.SetEventHandle(event) }.is_err() {
                let _ = unsafe { CloseHandle(event) };
                sleep_interruptible(&stop, 300);
                continue;
            }
            let render_client: IAudioRenderClient = match unsafe { client.GetService() } {
                Ok(rc) => rc,
                Err(_) => {
                    let _ = unsafe { CloseHandle(event) };
                    sleep_interruptible(&stop, 300);
                    continue;
                }
            };

            // Update engine core sample rate & publish hardware rate for capture resamplers
            engine.set_sample_rate(sr as f64);
            target_rate.store(sr, Ordering::Relaxed);

            let period_ms = (buf_frames as f64 / sr as f64) * 1000.0;
            let budget_us = ((buf_frames as f64 / sr as f64) * 1_000_000.0).round() as u64;
            counters.budget_us.store(budget_us.max(500), Ordering::Relaxed);

            let mode_str = if is_exclusive {
                format!(
                    "WASAPI Exclusive · {} · {} Hz · {}ch",
                    out_fmt.label(),
                    sr,
                    out_ch
                )
            } else if is_raw {
                format!(
                    "WASAPI Shared RAW (APO Bypass) · {} · {} Hz · {}ch",
                    out_fmt.label(),
                    sr,
                    out_ch
                )
            } else {
                format!(
                    "WASAPI Shared · {} · {} Hz · {}ch",
                    out_fmt.label(),
                    sr,
                    out_ch
                )
            };

            if let Ok(mut m) = meta.lock() {
                m.backend = mode_str;
                m.exclusive_mode = is_exclusive;
                m.raw_mode = is_raw;
                m.sample_rate = sr;
                m.buffer_frames = buf_frames;
                m.bit_depth = out_fmt.bit_depth();
                m.output_channels = out_ch;
                // Round-trip estimate: input cushion (~8 ms) + 1 output period + 2 ms limiter lookahead
                m.round_trip_latency_ms = if is_exclusive {
                    (period_ms + 4.0).clamp(3.0, 25.0)
                } else {
                    (period_ms + 10.0).clamp(8.0, 35.0)
                };
                m.output_device_name = dev_name.clone();
                m.last_error = None;
            }

            // Prime output buffer with one clean silent block before Start()
            if let Ok(ptr) = unsafe { render_client.GetBuffer(buf_frames) } {
                if !ptr.is_null() {
                    let bytes = (buf_frames as usize) * (out_ch as usize) * out_fmt.container_bytes();
                    unsafe {
                        std::ptr::write_bytes(ptr, 0, bytes);
                        let _ = render_client.ReleaseBuffer(buf_frames, 0);
                    }
                }
            }

            // Re-sync latest parameters on every stream (re)open so hot-unplug reconnects
            // NEVER lose a mute, bypass, or fader adjustment!
            while let Ok(cmd) = cmd_rx.pop() {
                engine.apply_command(cmd);
            }
            if let Some((g, snap)) = latest_params.try_read() {
                engine.apply_snapshot(&snap);
                applied_gen = g;
            }
            for st in &mut strip_ring_state {
                *st = StripRingState::default();
            }

            if unsafe { client.Start() }.is_err() {
                let _ = unsafe { CloseHandle(event) };
                sleep_interruptible(&stop, 300);
                continue;
            }

            let min_prebuffer_samples = ((sr as f64 * 0.024).round() as usize) * 2;

            // Real-time event-driven render loop!
            let mut stream_lost = false;
            while !stop.load(Ordering::Relaxed) {
                let wait = unsafe { WaitForSingleObject(event, 200) };
                if wait != WAIT_OBJECT_0 {
                    continue;
                }

                // 1. Drain all lock-free UI parameter commands; fall back to generation snapshot
                // only if an extreme UI burst overflowed the 1024-slot ring.
                let mut drained_any = false;
                while let Ok(cmd) = cmd_rx.pop() {
                    engine.apply_command(cmd);
                    drained_any = true;
                }
                let latest_gen = latest_params.generation.load(Ordering::Acquire);
                if latest_gen != applied_gen {
                    if drained_any {
                        applied_gen = latest_gen;
                    } else if let Some((g, snap)) = latest_params.try_read() {
                        engine.apply_snapshot(&snap);
                        applied_gen = g;
                    }
                }

                // 2. Determine exact writable frames for this hardware period
                let mut remaining_frames = if is_exclusive {
                    buf_frames as usize
                } else {
                    match unsafe { client.GetCurrentPadding() } {
                        Ok(pad) => (buf_frames.saturating_sub(pad)) as usize,
                        Err(e) => {
                            if (e.code().0 as u32) == AUDCLNT_E_DEVICE_INVALIDATED {
                                stream_lost = true;
                                break;
                            }
                            continue;
                        }
                    }
                };
                if remaining_frames == 0 {
                    continue;
                }

                let t0 = Instant::now();

                while remaining_frames > 0 && !stream_lost {
                    let frames_to_write = remaining_frames.min(max_frames);
                    remaining_frames -= frames_to_write;

                    // 3. Pull interleaved stereo frames from each active channel's rtrb ring
                    // with 12 ms startup prebuffer & 32-sample cosine underrun/resume fades!
                    let needed_stereo = frames_to_write * 2;
                    for ch_idx in 0..MAX_CHANNELS {
                        strip_has_data[ch_idx] = false;
                        if let Ok(mut guard) = input_slots[ch_idx].try_lock() {
                            if let Some(ref mut rx) = *guard {
                                engine.set_strip_connected(ch_idx, true);
                                let avail = rx.slots();
                                let st = &mut strip_ring_state[ch_idx];
                                let buf = &mut strip_scratch[ch_idx][..needed_stereo];

                                if !st.prebuffered {
                                    if avail >= min_prebuffer_samples.max(needed_stereo) {
                                        st.prebuffered = true;
                                        st.needs_fade_in = true;
                                    } else {
                                        buf.fill(0.0);
                                        strip_has_data[ch_idx] = true;
                                        continue;
                                    }
                                }

                                let to_read = (avail.min(needed_stereo)) & !1; // align to stereo frame
                                if to_read > 0 {
                                    if let Ok(chunk) = rx.read_chunk(to_read) {
                                        let (a, b) = chunk.as_slices();
                                        let al = a.len();
                                        buf[..al].copy_from_slice(a);
                                        buf[al..al + b.len()].copy_from_slice(b);
                                        chunk.commit_all();
                                    }
                                    if st.needs_fade_in {
                                        apply_stereo_fade_in(buf, to_read / 2);
                                        st.needs_fade_in = false;
                                    }
                                    if to_read < needed_stereo {
                                        // Smooth 32-sample cosine fade-out prevents audible click!
                                        apply_stereo_fade_out(buf, to_read);
                                        buf[to_read..].fill(0.0);
                                        st.prebuffered = false;
                                        st.needs_fade_in = true;
                                        counters.xruns.fetch_add(1, Ordering::Relaxed);
                                    }
                                } else {
                                    buf.fill(0.0);
                                    st.prebuffered = false;
                                    st.needs_fade_in = true;
                                }
                                strip_has_data[ch_idx] = true;
                            } else {
                                engine.set_strip_connected(ch_idx, false);
                                strip_ring_state[ch_idx] = StripRingState::default();
                            }
                        }
                    }

                    // 4. Build slice array referencing pre-allocated scratch buffers (zero alloc!)
                    let mut input_refs: [Option<&[f32]>; MAX_CHANNELS] = [None; MAX_CHANNELS];
                    for ch_idx in 0..MAX_CHANNELS {
                        if strip_has_data[ch_idx] {
                            input_refs[ch_idx] = Some(&strip_scratch[ch_idx][..needed_stereo]);
                        }
                    }

                    let out_len = frames_to_write * (out_ch as usize);
                    let out_slice = &mut out_f64[..out_len];

                    // 5. Run 64-Bit AudioEngineCore DSP (Bit-exact bypass or Studio 64-bit DSP!)
                    engine.process_block(
                        &input_refs,
                        out_slice,
                        out_ch as usize,
                        frames_to_write,
                        Some(&mut fft_tx),
                        Some(&mut meter_tx),
                    );

                    // 6. Write directly to WASAPI hardware DMA buffer
                    match unsafe { render_client.GetBuffer(frames_to_write as u32) } {
                        Ok(ptr) if !ptr.is_null() => unsafe {
                            write_output_samples(ptr, out_slice, out_fmt, &mut dither);
                            let _ = render_client.ReleaseBuffer(frames_to_write as u32, 0);
                        },
                        Err(e) => {
                            let code = e.code().0 as u32;
                            if code == AUDCLNT_E_DEVICE_INVALIDATED {
                                stream_lost = true;
                                break;
                            }
                        }
                        _ => {}
                    }
                }

                let elapsed_us = t0.elapsed().as_micros() as u64;
                counters.last_block_us.store(elapsed_us, Ordering::Relaxed);
            }

            let _ = unsafe { client.Stop() };
            let _ = unsafe { CloseHandle(event) };

            if !stream_lost || stop.load(Ordering::Relaxed) {
                break;
            }
            if started.elapsed() >= Duration::from_secs(3) {
                backoff_ms = 200;
            }
            eprintln!(
                "[HKM Native Audio] Output endpoint '{}' invalidated; auto-reconnecting in {}ms",
                dev_name, backoff_ms
            );
            sleep_interruptible(&stop, backoff_ms);
            backoff_ms = (backoff_ms * 2).min(1200);
        }
    }

    fn sleep_interruptible(stop: &AtomicBool, total_ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(total_ms);
        while Instant::now() < deadline {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

#[cfg(windows)]
pub use win::{list_wasapi_devices, run_wasapi_render_loop, spawn_capture_worker};

#[cfg(not(windows))]
pub fn list_wasapi_devices() -> Vec<NativeAudioDeviceInfo> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn spawn_capture_worker(
    _strip_index: usize,
    target_id: String,
    target_label: String,
    _target_rate: Arc<AtomicU32>,
    _ring_tx: Producer<f32>,
) -> CaptureWorkerHandle {
    CaptureWorkerHandle {
        target_key: target_id,
        label: target_label,
        stop: Arc::new(AtomicBool::new(true)),
        join: None,
    }
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
pub fn run_wasapi_render_loop(
    _stop: Arc<AtomicBool>,
    _output_id: Option<String>,
    _output_label: Option<String>,
    _prefer_exclusive: bool,
    _requested_sr: u32,
    _target_rate: Arc<AtomicU32>,
    _meta: Arc<Mutex<ActiveStreamMeta>>,
    _counters: Arc<RealtimeCounters>,
    _latest_params: Arc<crate::audio_engine::core::LatestParamsSync>,
    _engine: AudioEngineCore,
    _cmd_rx: Consumer<EngineCommand>,
    _input_slots: Arc<Vec<StripInputSlot>>,
    _fft_tx: Producer<FftSamplePair>,
    _meter_tx: Producer<MeterFrame>,
) {
}
