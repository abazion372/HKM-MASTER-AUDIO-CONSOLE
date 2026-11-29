//! WASAPI device I/O for the native engine.
//!
//! Architecture (all Windows-gated; non-Windows builds get inert stubs so
//! the crate still type-checks on the dev host):
//!
//! - **Primary render thread** = the DSP clock. Event-driven WASAPI render
//!   pump that runs `EngineGraph::process_period` inline — the device
//!   interrupt pulls the graph, so the main output path has ZERO extra
//!   buffering. MMCSS "Pro Audio" priority.
//! - **Capture threads** (one per bound input): event-driven WASAPI capture
//!   (mic endpoints, render-endpoint loopback, or process-exclusion
//!   loopback for desktop audio). Every feed runs through a rubato sinc
//!   resampler (ratio = capture_rate/engine_rate) with a slow drift-PLL
//!   nudging the ratio to hold the ring at target occupancy — clock drift
//!   between devices is absorbed continuously instead of by frame drops.
//! - **Sink threads** (aux zones + OBS stream): pull stereo from SPSC rings
//!   and render to their own endpoints; drift handled by crossfaded
//!   frame-skip on overrun and decayed hold on underrun.
//!
//! Bit-transparency rules (the audit's findings, enforced):
//! - shared-mode streams ALWAYS open at the endpoint's own mix format with
//!   `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM` **disabled** — Windows never
//!   resamples our audio;
//! - the engine sample rate IS the primary render mix-format rate; any
//!   capture at a different rate is resampled by rubato (sinc, 256 taps)
//!   under our control;
//! - exclusive render negotiates f32 → 24-bit → 16-bit; integer targets
//!   get TPDF dither at the final quantization.

use super::control::ControlPlane;
use super::graph::{EngineGraph, GraphOutputs, RoutingCtx};
use super::params::{EngineConfig, EngineDeviceInfo};
#[cfg(windows)]
use std::collections::HashMap;
use rubato::{Resampler, SincFixedIn};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// Synthetic capture source ids (NOT endpoint ids).
pub const DESKTOP_LOOPBACK_ID: &str = "native-desktop-audio";

// ---------------------------------------------------------------------------
// Device enumeration — zero hardcoded ids
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn enumerate_devices() -> Vec<EngineDeviceInfo> {
    use wasapi::{DeviceEnumerator, Direction};
    let mut out = Vec::new();
    let init = wasapi::initialize_mta();
    let _ = init;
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
            let (channels, sample_rate) = device
                .get_device_format()
                .map(|fmt| (fmt.get_nchannels() as u32, fmt.get_samplespersec()))
                .unwrap_or((2, 48_000));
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
                sample_rate,
                is_default: default_id.as_deref() == Some(id.as_str()),
                is_loopback: direction == Direction::Render,
            });
        }
    }
    out
}

#[cfg(not(windows))]
pub fn enumerate_devices() -> Vec<EngineDeviceInfo> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Shared runtime handles
// ---------------------------------------------------------------------------

pub struct CaptureHandle {
    /// Binding key: endpoint id, or DESKTOP_LOOPBACK_ID for the bridge.
    pub binding_id: String,
    pub label: String,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    consumer: Option<rtrb::Consumer<(f32, f32)>>,
}

/// The half of a capture feed that moves into the render thread.
pub struct CaptureWorker {
    pub binding_id: String,
    pub consumer: Option<rtrb::Consumer<(f32, f32)>>,
}

impl CaptureHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.consumer = None;
    }

    pub fn take_worker(&mut self) -> CaptureWorker {
        CaptureWorker {
            binding_id: self.binding_id.clone(),
            consumer: self.consumer.take(),
        }
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct SinkHandle {
    /// Target endpoint id (used to match graph aux routes).
    pub endpoint: String,
    /// Human-readable diagnostic label.
    pub label: String,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    producer: Option<rtrb::Producer<(f32, f32)>>,
}

/// The half of a sink that moves into the render thread.
pub struct SinkWorker {
    pub endpoint: String,
    pub producer: Option<rtrb::Producer<(f32, f32)>>,
}

impl SinkHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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

pub struct PrimaryHandle {
    pub info: PrimaryInfo,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl PrimaryHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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
// MMCSS "Pro Audio" thread boost
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn enter_pro_audio() -> Option<(windows::core::HSTRING, u32)> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
    let task = windows::core::HSTRING::from("Pro Audio");
    let mut idx: u32 = 0;
    let taskname = PCWSTR(task.as_ptr());
    match unsafe { AvSetMmThreadCharacteristicsW(taskname, &mut idx) } {
        Ok(_handle) => Some((task, idx)),
        Err(_) => None,
    }
}

#[cfg(not(windows))]
fn enter_pro_audio() -> Option<()> {
    None
}

// ---------------------------------------------------------------------------
// Format conversion helpers (device bytes ⇄ f32)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub enum DeviceSample {
    F32,
    I24,
    I16,
}

pub struct DeviceFormat {
    pub sample: DeviceSample,
    pub channels: usize,
    pub sample_rate: u32,
    /// bytes per frame
    pub block_align: usize,
}

impl DeviceFormat {
    pub fn frames_from_bytes(&self, bytes: usize) -> usize {
        if self.block_align == 0 {
            0
        } else {
            bytes / self.block_align
        }
    }

    /// Deinterleave device bytes into a stereo pair stream (first two
    /// channels; mono duplicated to both — 'speakers' upmix semantics).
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
                            let mut b = [0u8; 4];
                            b.copy_from_slice(&bytes[off..off + 4]);
                            let v = f32::from_le_bytes(b);
                            if v.is_finite() {
                                v
                            } else {
                                0.0
                            }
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
                            let v = ((bytes[off] as i32)
                                | ((bytes[off + 1] as i32) << 8)
                                | ((bytes[off + 2] as i32) << 16)) as f32;
                            v / 8_388_608.0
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
                            v as f32 / 32768.0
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

    /// Interleave a stereo frame stream into this device's byte format.
    /// `channels` wider than 2 get the pair on the first two channels and
    /// zeros elsewhere. TPDF dither is applied for integer targets.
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
                for v in interleaved.iter() {
                    let s = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
                    out.extend_from_slice(&s.to_le_bytes());
                }
            }
            DeviceSample::I24 => {
                let bits = 24u32;
                for v in interleaved.iter() {
                    let s = dither.quantize(*v, bits);
                    let n = (s * 8_388_607.0).round() as i32;
                    let n = n.clamp(-8_388_608, 8_388_607);
                    out.extend_from_slice(&(n as u32).to_le_bytes()[..3]);
                }
            }
            DeviceSample::I16 => {
                let bits = 16u32;
                let _ = ch;
                for v in interleaved.iter() {
                    let s = dither.quantize(*v, bits);
                    let n = (s * 32767.0).round() as i16;
                    out.extend_from_slice(&n.to_le_bytes());
                }
            }
        }
    }

    /// Interleave a stereo pair stream into this 2-channel device format.
    pub fn from_stereo(
        &self,
        stereo: &[(f32, f32)],
        dither: &mut super::dsp::TpdfDither,
        out: &mut Vec<u8>,
    ) {
        let mut inter = Vec::with_capacity(stereo.len() * 2);
        for s in stereo {
            inter.push(s.0);
            inter.push(s.1);
        }
        self.from_graph_interleaved(&inter, dither, out);
    }
}

// ---------------------------------------------------------------------------
// WASAPI stream openers (windows)
// ---------------------------------------------------------------------------

#[cfg(windows)]
struct OpenStream {
    client: wasapi::AudioClient,
    format: DeviceFormat,
    buffer_frames: u32,
    event: wasapi::Handle,
    mode: &'static str,
}

/// COM stream handles are created on the control thread and moved ONCE into
/// their owning pump thread; after the move only that thread touches them.
#[cfg(windows)]
struct SendStream(OpenStream);

#[cfg(windows)]
unsafe impl Send for SendStream {}

#[cfg(windows)]
impl SendStream {
    /// Consumes the wrapper (a method call captures the whole value, so the
    /// closure takes the SendStream — not just its !Send field).
    fn into_inner(self) -> OpenStream {
        self.0
    }
}

#[cfg(windows)]
fn waveformat_to_device(fmt: &wasapi::WaveFormat) -> DeviceFormat {
    let sub = fmt.get_subformat().unwrap_or(wasapi::SampleType::Float);
    let sample = match (sub, fmt.get_bitspersample()) {
        (wasapi::SampleType::Float, _) => DeviceSample::F32,
        (wasapi::SampleType::Int, 24) => DeviceSample::I24,
        (wasapi::SampleType::Int, _) => DeviceSample::I16,
    };
    DeviceFormat {
        sample,
        channels: fmt.get_nchannels() as usize,
        sample_rate: fmt.get_samplespersec(),
        block_align: fmt.get_blockalign() as usize,
    }
}

#[cfg(windows)]
fn open_capture_shared(endpoint_id: Option<&str>, _loopback: bool) -> Result<OpenStream, String> {
    let device = match endpoint_id {
        Some(id) => wasapi::DeviceEnumerator::new()
            .map_err(|e| e.to_string())?
            .get_device(id)
            .map_err(|e| format!("capture device not found: {e}"))?,
        None => wasapi::DeviceEnumerator::new()
            .map_err(|e| e.to_string())?
            .get_default_device(wasapi::Direction::Capture)
            .map_err(|e| e.to_string())?,
    };
    let mut client = device.get_iaudioclient().map_err(|e| e.to_string())?;
    let mix = client.get_mixformat().map_err(|e| e.to_string())?;
    let buffer_hns = 2_000_00; // 20 ms
    let mode = wasapi::StreamMode::EventsShared {
        autoconvert: false, // bit-exact: we run AT the mix format
        buffer_duration_hns: buffer_hns,
    };
    // A render endpoint opened with Direction::Capture = loopback capture.
    client
        .initialize_client(&mix, wasapi::Direction::Capture, mode, None)
        .map_err(|e| format!("capture init failed: {e}"))?;
    let event = client.set_get_eventhandle().map_err(|e| e.to_string())?;
    let buffer_frames = client.get_buffer_size().map_err(|e| e.to_string())?;
    Ok(OpenStream {
        client,
        format: waveformat_to_device(&mix),
        buffer_frames,
        event,
        mode: "shared",
    })
}

#[cfg(windows)]
fn open_process_loopback() -> Result<OpenStream, String> {
    let self_pid = std::process::id();
    let mut client =
        wasapi::AudioClient::new_application_loopback_client(self_pid, false /* exclude tree */)
            .map_err(|e| format!("process loopback activation failed: {e}"))?;
    // Request engine-rate float stereo (the activation honors any format).
    let fmt = wasapi::WaveFormat::new(32, 32, wasapi::SampleType::Float, 48_000, 2, None);
    client
        .initialize_client(
            &fmt,
            wasapi::Direction::Capture,
            wasapi::StreamMode::EventsShared {
                autoconvert: false,
                buffer_duration_hns: 2_000_00,
            },
            None,
        )
        .map_err(|e| format!("process loopback init failed: {e}"))?;
    let event = client.set_get_eventhandle().map_err(|e| e.to_string())?;
    let buffer_frames = client.get_buffer_size().unwrap_or(960);
    Ok(OpenStream {
        client,
        format: DeviceFormat {
            sample: DeviceSample::F32,
            channels: 2,
            sample_rate: 48_000,
            block_align: 8,
        },
        buffer_frames,
        event,
        mode: "process-loopback",
    })
}

#[cfg(windows)]
fn open_render(
    endpoint_id: Option<&str>,
    exclusive: bool,
    channels_hint: Option<u16>,
    sample_rate_hint: Option<u32>,
) -> Result<OpenStream, String> {
    let device = match endpoint_id {
        Some(id) => wasapi::DeviceEnumerator::new()
            .map_err(|e| e.to_string())?
            .get_device(id)
            .map_err(|e| format!("render device not found: {e}"))?,
        None => wasapi::DeviceEnumerator::new()
            .map_err(|e| e.to_string())?
            .get_default_device(wasapi::Direction::Render)
            .map_err(|e| e.to_string())?,
    };
    let mut client = device.get_iaudioclient().map_err(|e| e.to_string())?;

    if !exclusive {
        // Shared: run at the endpoint's own mix format, autoconvert OFF.
        let mix = client.get_mixformat().map_err(|e| e.to_string())?;
        client
            .initialize_client(
                &mix,
                wasapi::Direction::Render,
                wasapi::StreamMode::EventsShared {
                    autoconvert: false,
                    buffer_duration_hns: 2_000_00,
                },
                None,
            )
            .map_err(|e| format!("shared render init failed: {e}"))?;
        let event = client.set_get_eventhandle().map_err(|e| e.to_string())?;
        let buffer_frames = client.get_buffer_size().map_err(|e| e.to_string())?;
        return Ok(OpenStream {
            client,
            format: waveformat_to_device(&mix),
            buffer_frames,
            event,
            mode: "shared",
        });
    }

    // Exclusive: negotiate f32 → 24 → 16 at the device's native rate.
    let native = device.get_device_format().map_err(|e| e.to_string())?;
    let rate = sample_rate_hint.unwrap_or_else(|| native.get_samplespersec());
    let ch = channels_hint
        .map(|c| c as usize)
        .unwrap_or_else(|| native.get_nchannels().max(2) as usize)
        .clamp(2, 32);
    let (default_period, _min_period) = client.get_device_period().map_err(|e| e.to_string())?;
    let candidates: Vec<(usize, usize, wasapi::SampleType)> = vec![
        (32, 32, wasapi::SampleType::Float),
        (32, 24, wasapi::SampleType::Int),
        (16, 16, wasapi::SampleType::Int),
    ];
    for (store, valid, st) in candidates {
        let fmt = wasapi::WaveFormat::new(store, valid, st, rate as usize, ch, None);
        if client
            .is_supported(&fmt, wasapi::ShareMode::Exclusive)
            .is_ok()
        {
            client
                .initialize_client(
                    &fmt,
                    wasapi::Direction::Render,
                    wasapi::StreamMode::EventsExclusive {
                        period_hns: default_period,
                    },
                    None,
                )
                .map_err(|e| format!("exclusive render init failed: {e}"))?;
            let event = client.set_get_eventhandle().map_err(|e| e.to_string())?;
            let buffer_frames = client.get_buffer_size().map_err(|e| e.to_string())?;
            return Ok(OpenStream {
                client,
                format: waveformat_to_device(&fmt),
                buffer_frames,
                event,
                mode: "exclusive",
            });
        }
    }
    Err("no exclusive format accepted by the device".into())
}

#[cfg(not(windows))]
struct OpenStream;

// ---------------------------------------------------------------------------
// Capture feed pump
// ---------------------------------------------------------------------------

/// Open one capture feed and spawn its pump thread.
#[cfg(windows)]
pub fn start_capture(
    binding_id: String,
    label: String,
    endpoint_id: Option<String>,
    loopback: bool,
    process_loopback: bool,
    engine_rate: u32,
    plane: Arc<ControlPlane>,
) -> Result<CaptureHandle, String> {
    let stream = if process_loopback {
        open_process_loopback()?
    } else {
        open_capture_shared(endpoint_id.as_deref(), loopback)?
    };
    let (mut prod, cons) = rtrb::RingBuffer::new(48_000 * 2); // 2 s safety
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let capture_rate = stream.format.sample_rate;
    let stream = SendStream(stream);
    let join = std::thread::Builder::new()
        .name(format!("hkm-cap-{label}"))
        .spawn(move || {
            let _mmcss = enter_pro_audio();
            let _ = wasapi::initialize_mta();
            let mut stream = stream.into_inner();
            let capture = match stream.client.get_audiocaptureclient() {
                Ok(c) => c,
                Err(_) => return,
            };
            let _ = stream.client.start_stream();
            let mut resampler = ResamplerFeed::new(capture_rate, engine_rate, 48_000 * 2);
            let mut raw: Vec<u8> = vec![0u8; 4096 * stream.format.block_align.max(1)];
            let mut stereo: Vec<(f32, f32)> = Vec::new();
            while !stop2.load(Ordering::Relaxed) {
                if stream.event.wait_for_event(2000).is_err() {
                    plane.meters.overruns.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                // drain all packets
                loop {
                    let packet = match capture.get_next_packet_size() {
                        Ok(Some(n)) => n,
                        _ => 0,
                    };
                    if packet == 0 {
                        break;
                    }
                    let needed = packet as usize * stream.format.block_align.max(1);
                    if raw.len() < needed {
                        raw.resize(needed, 0);
                    }
                    match capture.read_from_device(&mut raw[..needed]) {
                        Ok((frames, _info)) => {
                            let bytes = frames as usize * stream.format.block_align.max(1);
                            stream.format.to_stereo(&raw[..bytes], &mut stereo);
                        }
                        Err(_) => break,
                    }
                }
                resampler.push(&stereo, &mut prod, &plane);
                stereo.clear();
            }
            let _ = stream.client.stop_stream();
        })
        .map_err(|e| e.to_string())?;
    Ok(CaptureHandle {
        binding_id,
        label,
        stop,
        join: Some(join),
        consumer: Some(cons),
    })
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
pub fn start_capture(
    _binding_id: String,
    _label: String,
    _endpoint_id: Option<String>,
    _loopback: bool,
    _process_loopback: bool,
    _engine_rate: u32,
    _plane: Arc<ControlPlane>,
) -> Result<CaptureHandle, String> {
    Err("native audio requires Windows".into())
}

// ---------------------------------------------------------------------------
// Sinc resampling feed with drift-PLL
// ---------------------------------------------------------------------------

struct ResamplerFeed {
    resampler: SincFixedIn<f32>,
    in_buf: Vec<Vec<f32>>,
    out_buf: Vec<Vec<f32>>,
    staging: Vec<(f32, f32)>,
    chunk: usize,
    target: usize,
    chunks_seen: u32,
    capacity: usize,
}

impl ResamplerFeed {
    fn new(from_rate: u32, to_rate: u32, capacity: usize) -> Self {
        let chunk = 128usize;
        let params = rubato::SincInterpolationParameters {
            sinc_len: 256,
            f_cutoff: 0.92,
            interpolation: rubato::SincInterpolationType::Cubic,
            oversampling_factor: 128,
            window: rubato::WindowFunction::BlackmanHarris2,
        };
        let ratio = to_rate as f64 / from_rate as f64;
        let resampler = rubato::SincFixedIn::new(ratio, 2.0, params, chunk, 2)
            .expect("resampler construction cannot fail with valid params");
        let in_buf = resampler.input_buffer_allocate(true);
        let out_buf = resampler.output_buffer_allocate(true);
        // ring target: ~15 ms at the engine rate
        let target = (to_rate as usize * 15 / 1000).max(256);
        ResamplerFeed {
            resampler,
            in_buf,
            out_buf,
            staging: Vec::new(),
            chunk,
            target,
            chunks_seen: 0,
            capacity,
        }
    }

    /// Buffer stereo input; whenever a full chunk is staged, resample and
    /// push to the ring. Every 32 chunks, nudge the ratio to hold the ring
    /// at target occupancy (drift-PLL).
    fn push(
        &mut self,
        stereo: &[(f32, f32)],
        prod: &mut rtrb::Producer<(f32, f32)>,
        plane: &Arc<ControlPlane>,
    ) {
        self.staging.extend_from_slice(stereo);
        while self.staging.len() >= self.chunk {
            for ch in 0..2 {
                let buf = &mut self.in_buf[ch];
                buf.clear();
                for s in self.staging.iter().take(self.chunk) {
                    buf.push(if ch == 0 { s.0 } else { s.1 });
                }
            }
            self.staging.drain(..self.chunk);
            if let Ok((_in_used, written)) =
                self.resampler
                    .process_into_buffer(&self.in_buf, &mut self.out_buf, None)
            {
                let frames = written.min(self.out_buf[0].len());
                for i in 0..frames {
                    let _ = prod.push((self.out_buf[0][i], self.out_buf[1][i]));
                }
            }
            self.chunks_seen += 1;
            if self.chunks_seen % 32 == 0 {
                let occ = self.capacity - prod.slots();
                let err = occ as f64 - self.target as f64;
                let rel = 1.0 + (err / self.target as f64).clamp(-0.5, 0.5) * 0.02;
                let _ = self
                    .resampler
                    .set_resample_ratio_relative(rel.clamp(0.98, 1.02), true);
            }
        }
        // hard overflow safety
        let occ = self.capacity - prod.slots();
        if occ > self.target * 6 {
            plane.meters.overruns.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// ---------------------------------------------------------------------------
// Primary render pump (runs the graph)
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub fn start_primary(
    endpoint_id: Option<String>,
    exclusive: bool,
    channels_hint: Option<u16>,
    plane: Arc<ControlPlane>,
    mut graph: EngineGraph,
    mut feeds: Vec<CaptureWorker>,
    mut sinks: Vec<SinkWorker>,
    mut stream_sink: Option<SinkWorker>,
    config_generation: Arc<AtomicU64>,
) -> Result<PrimaryHandle, String> {
    let stream = open_render(endpoint_id.as_deref(), exclusive, channels_hint, None)?;
    let info = PrimaryInfo {
        sample_rate: stream.format.sample_rate,
        channels: stream.format.channels as u32,
        period_frames: stream.buffer_frames.min(4096),
        endpoint: endpoint_id.clone(),
        mode: stream.mode,
    };
    super::dsp::set_nominal_fs(info.sample_rate as f32);
    graph.set_primary_channels(info.channels as usize);

    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let rate = info.sample_rate;
    let stream = SendStream(stream);
    let join = std::thread::Builder::new()
        .name("hkm-render".into())
        .spawn(move || {
            let _mmcss = enter_pro_audio();
            let _ = wasapi::initialize_mta();
            let mut stream = stream.into_inner();
            let render = match stream.client.get_audiorenderclient() {
                Ok(r) => r,
                Err(_) => return,
            };
            let mut dither = super::dsp::TpdfDither::new(true);
            let channels = stream.format.channels.max(1);
            let exclusive = stream.mode == "exclusive";
            let exclusive_frames = stream.buffer_frames as usize;
            let mut bytes: Vec<u8> = Vec::with_capacity(4096 * stream.format.block_align.max(1));
            let mut strip_inputs: Vec<Vec<(f32, f32)>> = vec![Vec::new(); super::control::MAX_STRIPS];
            let mut silence: Vec<(f32, f32)> = Vec::new();
            let mut last_config_gen = 0u64;
            let mut last_cfg: Option<Arc<EngineConfig>> = None;
            let mut out = GraphOutputs {
                primary: vec![0.0; 4096 * channels],
                primary_channels: channels,
                aux: Vec::new(),
                stream: Vec::new(),
            };
            let _ = stream.client.start_stream();
            while !stop2.load(Ordering::Relaxed) {
                if stream.event.wait_for_event(2000).is_err() {
                    plane.meters.underruns.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let frames = if exclusive {
                    exclusive_frames
                } else {
                    match stream.client.get_available_space_in_frames() {
                        Ok(f) => f as usize,
                        Err(_) => continue,
                    }
                };
                if frames == 0 || frames > 4096 {
                    continue;
                }
                silence.clear();
                silence.resize(frames, (0.0, 0.0));

                // apply new config at the block boundary
                let gen = config_generation.load(Ordering::Acquire);
                if gen != last_config_gen {
                    last_config_gen = gen;
                    let cfg = plane.load_config();
                    let ctx = RoutingCtx {
                        primary_endpoint: endpoint_id.clone(),
                        primary_channels: channels,
                        endpoint_labels: HashMap::new(),
                    };
                    graph.apply_config(&cfg, &ctx);
                    out.aux = vec![Vec::new(); graph.aux_endpoint_count().max(1)];
                    last_cfg = Some(cfg);
                }

                // capture feeds -> strip inputs (consumer-side drift trim).
                // Pass 1 fills; pass 2 borrows — keeps the borrow checker happy.
                let cfg = last_cfg.clone().unwrap_or_else(|| plane.load_config());
                let target = (rate as usize * 15 / 1000).max(256);
                let mut filled_mask = [false; super::control::MAX_STRIPS];
                for si in 0..super::control::MAX_STRIPS {
                    let bind = cfg
                        .channels
                        .get(si)
                        .and_then(|c| c.hardware_input_id.clone())
                        .unwrap_or_default();
                    if bind.is_empty() {
                        continue;
                    }
                    let Some(feed) = feeds.iter_mut().find(|f| f.binding_id == bind) else {
                        continue;
                    };
                    let Some(cons) = feed.consumer.as_mut() else {
                        continue;
                    };
                    let occ = cons.slots();
                    if occ > target * 2 {
                        let mut drop_n = occ - target;
                        while drop_n > 0 {
                            if cons.pop().is_err() {
                                break;
                            }
                            drop_n -= 1;
                        }
                    }
                    let buf = &mut strip_inputs[si];
                    buf.clear();
                    buf.reserve(frames);
                    while buf.len() < frames {
                        match cons.pop() {
                            Ok(s) => buf.push(s),
                            Err(_) => {
                                plane.meters.underruns.fetch_add(1, Ordering::Relaxed);
                                buf.push(buf.last().copied().unwrap_or((0.0, 0.0)));
                            }
                        }
                    }
                    filled_mask[si] = true;
                }
                // run the graph
                for v in out.primary.iter_mut() {
                    *v = 0.0;
                }
                for a in out.aux.iter_mut() {
                    a.clear();
                }
                out.stream.clear();
                graph.process_period(frames, &strip_inputs, &silence, &filled_mask, &mut out);

                // write the primary device
                let used = frames * channels;
                if out.primary.len() < used {
                    out.primary.resize(used, 0.0);
                }
                bytes.clear();
                stream
                    .format
                    .from_graph_interleaved(&out.primary[..used], &mut dither, &mut bytes);
                if render.write_to_device(&bytes, None).is_err() {
                    plane.meters.underruns.fetch_add(1, Ordering::Relaxed);
                }

                // push aux zone sinks (matched by endpoint id)
                let aux_eps: Vec<String> = graph.aux_endpoints().to_vec();
                for (i, ep) in aux_eps.iter().enumerate() {
                    if let Some(sink) = sinks.iter_mut().find(|s| &s.endpoint == ep) {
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
                // push the stream/OBS bus
                if let Some(ss) = stream_sink.as_mut() {
                    if let Some(prod) = ss.producer.as_mut() {
                        for s in out.stream.iter() {
                            if prod.push(*s).is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            let _ = stream.client.stop_stream();
        })
        .map_err(|e| e.to_string())?;
    Ok(PrimaryHandle {
        info,
        stop,
        join: Some(join),
    })
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
pub fn start_primary(
    _endpoint_id: Option<String>,
    _exclusive: bool,
    _channels_hint: Option<u16>,
    _plane: Arc<ControlPlane>,
    _graph: EngineGraph,
    _feeds: Vec<CaptureWorker>,
    _sinks: Vec<SinkWorker>,
    _stream_sink: Option<SinkWorker>,
    _config_generation: Arc<AtomicU64>,
) -> Result<PrimaryHandle, String> {
    Err("native audio requires Windows".into())
}

// ---------------------------------------------------------------------------
// Aux / stream sink pump
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn start_sink(endpoint_id: Option<String>, label: String) -> Result<SinkHandle, String> {
    let stream = open_render(endpoint_id.as_deref(), false, None, None)?;
    let (prod, cons) = rtrb::RingBuffer::new(48_000); // ~1 s
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let stream = SendStream(stream);
    let join = std::thread::Builder::new()
        .name(format!("hkm-sink-{label}"))
        .spawn(move || {
            let _mmcss = enter_pro_audio();
            let _ = wasapi::initialize_mta();
            let stream = stream.into_inner();
            let render = match stream.client.get_audiorenderclient() {
                Ok(r) => r,
                Err(_) => return,
            };
            let mut dither = super::dsp::TpdfDither::new(true);
            let mut cons: rtrb::Consumer<(f32, f32)> = cons;
            let mut held: (f32, f32) = (0.0, 0.0);
            let mut chunk: Vec<(f32, f32)> = Vec::new();
            let _ = stream.client.start_stream();
            while !stop2.load(Ordering::Relaxed) {
                if stream.event.wait_for_event(2000).is_err() {
                    continue;
                }
                let frames = match stream.client.get_available_space_in_frames() {
                    Ok(f) => f as usize,
                    Err(_) => continue,
                };
                if frames == 0 || frames > 4096 {
                    continue;
                }
                chunk.clear();
                let occ = cons.slots();
                // drift: overfull → skip to ~20 ms with a 32-frame crossfade
                let target = 960.min(cons.slots() * 2);
                if occ > target * 3 {
                    let mut skip = Vec::new();
                    let drop = occ - target * 2;
                    for _ in 0..drop {
                        match cons.pop() {
                            Ok(s) => skip.push(s),
                            Err(_) => break,
                        }
                    }
                    if skip.len() >= 32 {
                        for (i, s) in skip.iter().take(32).enumerate() {
                            let t = i as f32 / 32.0;
                            if let Some(first) = chunk.last_mut() {
                                let _ = first;
                            }
                            let blended = (
                                held.0 * (1.0 - t) + s.0 * t,
                                held.1 * (1.0 - t) + s.1 * t,
                            );
                            chunk.push(blended);
                        }
                        // drop the rest of the skip silently
                    }
                }
                for _ in 0..frames {
                    match cons.pop() {
                        Ok(s) => {
                            chunk.push(s);
                            held = s;
                        }
                        Err(_) => {
                            // underrun: decayed hold (click-free)
                            held = (held.0 * 0.999, held.1 * 0.999);
                            chunk.push(held);
                        }
                    }
                }
                let needed = chunk.len() * stream.format.block_align.max(1);
                let mut bytes: Vec<u8> = Vec::with_capacity(needed);
                stream.format.from_stereo(&chunk, &mut dither, &mut bytes);
                if render.write_to_device(&bytes, None).is_err() {
                    // device hiccup; continue
                }
            }
            let _ = stream.client.stop_stream();
        })
        .map_err(|e| e.to_string())?;
    Ok(SinkHandle {
        endpoint: endpoint_id.clone().unwrap_or_default(),
        label,
        stop,
        join: Some(join),
        producer: Some(prod),
    })
}

#[cfg(not(windows))]
pub fn start_sink(_endpoint_id: Option<String>, _label: String) -> Result<SinkHandle, String> {
    Err("native audio requires Windows".into())
}
