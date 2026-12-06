//! Pure-Rust Win64 Steinberg ASIO Discovery & Real-Time Callback Backend for Engine A.
//!
//! Discovers installed ASIO drivers directly from `HKLM\SOFTWARE\ASIO` (Focusrite,
//! Yamaha Steinberg, Behringer UMC, RME Fireface, MOTU, ASIO4ALL, FlexASIO) with
//! **zero C++ compiler, zero `clang`, and zero external ASIO SDK dependency**.
//!
//! Drives the full 64-strip × 32-rail [`EngineGraph`] (including 12-Pedal Guitar FX,
//! Clarity Kitchen, Adaptive Auto-Notches, BS.1770-5 metering, and Aux/Stream sinks)
//! directly from the real-time ASIO `bufferSwitch` callback using a wait-free atomic
//! state pointer (`ASIO_STATE_PTR`) and in-flight guard (`ASIO_IN_CALLBACK`).
//! If the selected ASIO hardware is unplugged or fails to initialize, `start_asio_primary`
//! returns an error so `NativeEngine::build_with_self_heal` seamlessly fails over to
//! Windows WASAPI with zero silence.

#![allow(clippy::missing_safety_doc)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use super::control::{ControlPlane, MAX_STRIPS};
use super::dsp::TpdfDither;
use super::graph::{EngineGraph, GraphOutputs, RoutingCtx};
use super::io::{CaptureWorker, PrimaryHandle, PrimaryInfo, SinkWorker, DESKTOP_LOOPBACK_ID};
use super::params::{EngineConfig, EngineDeviceInfo};

/// Per-feed pacing state for WASAPI capture feeds drained inside the ASIO
/// `bufferSwitch` callback (mirrors `io::FeedRingState` — prebuffer gate only).
#[derive(Clone, Copy, Default)]
struct AsioFeedState {
    prebuffered: bool,
}

/// Prefix for ASIO endpoint IDs (`"asio:{CLSID}"`).
pub const ASIO_ENDPOINT_PREFIX: &str = "asio:";

/// Extracts the COM CLSID string if `endpoint_id` targets a Steinberg ASIO driver.
#[inline]
pub fn asio_clsid_from_endpoint(endpoint_id: Option<&str>) -> Option<&str> {
    endpoint_id
        .and_then(|id| id.strip_prefix(ASIO_ENDPOINT_PREFIX))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Enumerate all installed Windows Steinberg ASIO drivers from `HKLM\SOFTWARE\ASIO`.
/// Exposes both a `"render"` and `"capture"` entry for each registered ASIO driver
/// so the console patchbay and channel input selectors can bind to ASIO natively.
pub fn list_asio_devices() -> Vec<EngineDeviceInfo> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_LOCAL_MACHINE;
        use winreg::RegKey;

        let mut devices = Vec::new();
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let Ok(asio_root) = hklm.open_subkey(r"SOFTWARE\ASIO") else {
            return devices;
        };

        for key_name in asio_root.enum_keys().flatten() {
            if let Ok(sub) = asio_root.open_subkey(&key_name) {
                let clsid: String = sub.get_value("CLSID").unwrap_or_default();
                let clsid_trimmed = clsid.trim();
                if clsid_trimmed.is_empty() {
                    continue;
                }
                let desc: String = sub
                    .get_value("Description")
                    .ok()
                    .filter(|s: &String| !s.trim().is_empty())
                    .unwrap_or_else(|| key_name.clone());
                let id = format!("{ASIO_ENDPOINT_PREFIX}{clsid_trimmed}");
                let label = format!("ASIO · {}", desc.trim());
                devices.push(EngineDeviceInfo {
                    id: id.clone(),
                    label: label.clone(),
                    direction: "render".to_string(),
                    channels: 2,
                    sample_rate: 48_000,
                    is_default: false,
                    is_loopback: false,
                });
                devices.push(EngineDeviceInfo {
                    id,
                    label,
                    direction: "capture".to_string(),
                    channels: 2,
                    sample_rate: 48_000,
                    is_default: false,
                    is_loopback: false,
                });
            }
        }
        devices
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod win64_asio {
    use super::*;
    use std::ffi::{c_char, c_void};
    use std::ptr;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use windows::core::{GUID, HRESULT, PCWSTR};
    use windows::Win32::System::Com::{
        CLSIDFromString, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };

    const AUDIO_THREAD_STACK_BYTES: usize = 4 * 1024 * 1024;
    const ASE_OK: i32 = 0;
    const ASE_SUCCESS: i32 = 0x3F48_47A0;
    const ASIO_ST_INT16_LSB: i32 = 16;
    const ASIO_ST_INT24_LSB: i32 = 17;
    const ASIO_ST_INT32_LSB: i32 = 18;
    const ASIO_ST_FLOAT32_LSB: i32 = 19;
    const ASIO_ST_FLOAT64_LSB: i32 = 20;

    // Exact verified 24-slot IASIO COM vtable (Steinberg iasiodrv.h, Win64 ABI).
    #[repr(C)]
    #[allow(non_snake_case)]
    struct IAsioVtbl {
        QueryInterface:
            unsafe extern "system" fn(*mut IAsio, *const GUID, *mut *mut c_void) -> HRESULT,
        AddRef: unsafe extern "system" fn(*mut IAsio) -> u32,
        Release: unsafe extern "system" fn(*mut IAsio) -> u32,
        init: unsafe extern "system" fn(*mut IAsio, *mut c_void) -> i32,
        getDriverName: unsafe extern "system" fn(*mut IAsio, *mut c_char),
        getDriverVersion: unsafe extern "system" fn(*mut IAsio) -> i32,
        getErrorMessage: unsafe extern "system" fn(*mut IAsio, *mut c_char),
        start: unsafe extern "system" fn(*mut IAsio) -> i32,
        stop: unsafe extern "system" fn(*mut IAsio) -> i32,
        getChannels: unsafe extern "system" fn(*mut IAsio, *mut i32, *mut i32) -> i32,
        getLatencies: unsafe extern "system" fn(*mut IAsio, *mut i32, *mut i32) -> i32,
        getBufferSize:
            unsafe extern "system" fn(*mut IAsio, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
        canSampleRate: unsafe extern "system" fn(*mut IAsio, f64) -> i32,
        getSampleRate: unsafe extern "system" fn(*mut IAsio, *mut f64) -> i32,
        setSampleRate: unsafe extern "system" fn(*mut IAsio, f64) -> i32,
        getClockSources: unsafe extern "system" fn(*mut IAsio, *mut c_void, *mut i32) -> i32,
        setClockSource: unsafe extern "system" fn(*mut IAsio, i32) -> i32,
        getSamplePosition: unsafe extern "system" fn(*mut IAsio, *mut i64, *mut i64) -> i32,
        getChannelInfo: unsafe extern "system" fn(*mut IAsio, *mut AsioChannelInfo) -> i32,
        createBuffers: unsafe extern "system" fn(
            *mut IAsio,
            *mut AsioBufferInfo,
            i32,
            i32,
            *mut AsioCallbacks,
        ) -> i32,
        disposeBuffers: unsafe extern "system" fn(*mut IAsio) -> i32,
        controlPanel: unsafe extern "system" fn(*mut IAsio) -> i32,
        future: unsafe extern "system" fn(*mut IAsio, i32, *mut c_void) -> i32,
        outputReady: unsafe extern "system" fn(*mut IAsio) -> i32,
    }

    #[repr(C)]
    struct IAsio {
        lp_vtbl: *const IAsioVtbl,
    }

    #[repr(C, packed(4))]
    #[derive(Clone, Copy)]
    struct AsioChannelInfo {
        channel: i32,
        is_input: i32,
        is_active: i32,
        channel_group: i32,
        sample_type: i32,
        name: [u8; 32],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AsioBufferInfo {
        is_input: i32,
        channel_num: i32,
        buffers: [*mut c_void; 2],
    }

    #[repr(C)]
    struct AsioCallbacks {
        buffer_switch: unsafe extern "C" fn(i32, i32),
        sample_rate_did_change: unsafe extern "C" fn(f64),
        asio_message: unsafe extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
        buffer_switch_time_info: unsafe extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
    }

    struct ActiveAsioEngineState {
        driver: *mut IAsio,
        buffer_infos: Vec<AsioBufferInfo>,
        in_types: Vec<i32>,
        out_types: Vec<i32>,
        num_in: usize,
        num_out: usize,
        buf_size: usize,
        sample_rate: u32,
        plane: Arc<ControlPlane>,
        graph: Box<EngineGraph>,
        feeds: Vec<CaptureWorker>,
        feed_bufs: Vec<Vec<(f32, f32)>>,
        feed_states: Vec<AsioFeedState>,
        sinks: Vec<SinkWorker>,
        stream_sink: Option<SinkWorker>,
        cue_sink: Option<SinkWorker>,
        obs_shm: Option<super::super::obs_shm::ObsShmProducer>,
        config_generation: Arc<AtomicU64>,
        last_config_gen: u64,
        last_cfg: Option<Arc<EngineConfig>>,
        routing_ctx: RoutingCtx,
        strip_inputs: Vec<Vec<(f32, f32)>>,
        silence: Vec<(f32, f32)>,
        out: GraphOutputs,
        dither: TpdfDither,
        stop: Arc<AtomicBool>,
    }

    // 100% wait-free atomic callback pointer + in-flight guard (zero Mutex on ASIO RT thread).
    static ASIO_STATE_PTR: AtomicUsize = AtomicUsize::new(0);
    static ASIO_IN_CALLBACK: AtomicBool = AtomicBool::new(false);

    struct CallbackGuard;
    impl Drop for CallbackGuard {
        fn drop(&mut self) {
            ASIO_IN_CALLBACK.store(false, Ordering::Release);
        }
    }

    unsafe extern "C" fn cb_sample_rate_did_change(_sr: f64) {}

    unsafe extern "C" fn cb_asio_message(
        selector: i32,
        value: i32,
        _message: *mut c_void,
        _opt: *mut f64,
    ) -> i32 {
        match selector {
            1 => {
                if value == 2 || value == 3 || value == 4 {
                    1
                } else {
                    0
                }
            }
            2 => 2, // ASIO 2.0
            _ => 0,
        }
    }

    unsafe extern "C" fn cb_buffer_switch_time_info(
        time_info: *mut c_void,
        index: i32,
        direct_process: i32,
    ) -> *mut c_void {
        cb_buffer_switch(index, direct_process);
        time_info
    }

    unsafe extern "C" fn cb_buffer_switch(double_buf_idx: i32, _direct_process: i32) {
        ASIO_IN_CALLBACK.store(true, Ordering::SeqCst);
        let _guard = CallbackGuard;
        let ptr_addr = ASIO_STATE_PTR.load(Ordering::Acquire);
        if ptr_addr == 0 {
            return;
        }
        let st = &mut *(ptr_addr as *mut ActiveAsioEngineState);
        if st.stop.load(Ordering::Relaxed) {
            return;
        }
        let bidx = (double_buf_idx as usize) & 1;
        let frames = st.buf_size;
        let cb_start = Instant::now();

        // Step 1: Lock-free config swap at block boundary
        let gen = st.config_generation.load(Ordering::Acquire);
        if gen != st.last_config_gen {
            st.last_config_gen = gen;
            let cfg = st.plane.load_config();
            st.graph.apply_config(&cfg, &st.routing_ctx);
            let needed_aux = st.graph.aux_endpoint_count().max(1);
            if st.out.aux.len() < needed_aux {
                st.out
                    .aux
                    .resize_with(needed_aux, || Vec::with_capacity(frames));
            }
            st.plane
                .diagnostics
                .graph_swaps
                .fetch_add(1, Ordering::Relaxed);
            st.last_cfg = Some(cfg);
        }
        let cfg = st
            .last_cfg
            .clone()
            .unwrap_or_else(|| st.plane.load_config());

        // Step 2: Drain any active WASAPI / ProcessLoopback capture feeds (tight live sync!)
        // PREBUFFER PACING (latency-jitter fix): the old code pulled whatever was
        // available every callback, so a 10-20 ms WASAPI quantum arriving against a
        // small ASIO buffer produced a free-running 0-10 ms occupancy sawtooth —
        // dropouts plus up to 10 ms of per-block latency jitter on that input.
        // The gate waits for a full 8 ms / 2-period group before pulling, then the
        // capture-side occupancy PLL holds it steady (deterministic = alignable
        // via the per-strip `inputDelayMs` compensation).
        let target_fill = (st.sample_rate.max(8000) as usize * 12 / 1000).max(frames);
        let hard_overrun = (st.sample_rate.max(8000) as usize * 45 / 1000).max(target_fill * 3);
        let feed_prebuffer = (st.sample_rate.max(8000) as usize * 8 / 1000).max(frames);
        for (fi, feed) in st.feeds.iter_mut().enumerate() {
            let fbuf = &mut st.feed_bufs[fi];
            fbuf.clear();
            if let Some(cons) = feed.consumer.as_mut() {
                let avail = cons.slots();
                if avail > hard_overrun {
                    for _ in 0..(avail - target_fill) {
                        if cons.pop().is_err() {
                            break;
                        }
                    }
                }
                let fst = &mut st.feed_states[fi];
                if !fst.prebuffered {
                    if cons.slots() < feed_prebuffer {
                        fbuf.resize(frames, (0.0, 0.0));
                        continue;
                    }
                    fst.prebuffered = true;
                }
                let to_read = cons.slots().min(frames);
                for _ in 0..to_read {
                    if let Ok(s) = cons.pop() {
                        fbuf.push(s);
                    } else {
                        break;
                    }
                }
                if fi < super::super::control::MAX_FEEDS {
                    st.plane.meters.feed_latency_ms[fi].store(
                        f32::to_bits(cons.slots() as f32 * 1000.0 / st.sample_rate.max(1) as f32),
                        Ordering::Relaxed,
                    );
                }
                if fbuf.len() < frames {
                    fbuf.resize(frames, (0.0, 0.0));
                    fst.prebuffered = false;
                    st.plane.meters.underruns.fetch_add(1, Ordering::Relaxed);
                }
            } else {
                fbuf.resize(frames, (0.0, 0.0));
            }
        }

        // Step 3: Populate console strip inputs from either bound WASAPI/Loopback feeds
        // OR directly from ASIO hardware input pairs (0..num_in)!
        let mut filled_mask = [false; MAX_STRIPS];
        let desktop_bridge = cfg.source_mode == "desktop-audio";
        let active_asio_pairs = st.num_in.div_ceil(2);
        for si in 0..cfg.channels.len().min(MAX_STRIPS) {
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

            if !bind.is_empty() {
                if let Some(fi) = st.feeds.iter().position(|f| f.binding_id == bind) {
                    let dst = &mut st.strip_inputs[si];
                    dst.clear();
                    dst.extend_from_slice(&st.feed_bufs[fi]);
                    filled_mask[si] = true;
                    // Per-strip input latency telemetry: live ring occupancy +
                    // live device-side estimate (feeds lag ASIO-direct inputs).
                    if fi < super::super::control::MAX_FEEDS {
                        let ring_ms = f32::from_bits(
                            st.plane.meters.feed_latency_ms[fi].load(Ordering::Relaxed),
                        );
                        st.plane.meters.strips.latency_ms[si].store(
                            f32::to_bits(
                                ring_ms
                                    + st.feeds[fi].device_latency_ms.load(Ordering::Relaxed)
                                        as f32,
                            ),
                            Ordering::Relaxed,
                        );
                    }
                    // Parked chip: this feed is waiting for its card's single
                    // HDAudio recording bus (Xonar DGX class arbitration).
                    st.plane.meters.strips.parked[si].store(
                        st.feeds[fi].parked.load(Ordering::Relaxed),
                        Ordering::Relaxed,
                    );
                    continue;
                }
            }

            // Read directly from ASIO hardware input channels when bound to ASIO or default hardware input
            if (bind.is_empty()
                || bind == "default"
                || bind.starts_with(ASIO_ENDPOINT_PREFIX))
                && si < active_asio_pairs
                && st.num_in > 0
            {
                let in_l_idx = (si * 2).min(st.num_in - 1);
                let in_r_idx = (si * 2 + 1).min(st.num_in - 1);
                let ptr_l = st.buffer_infos[in_l_idx].buffers[bidx] as *const u8;
                let ptr_r = st.buffer_infos[in_r_idx].buffers[bidx] as *const u8;
                let tl = st.in_types[in_l_idx];
                let tr = st.in_types[in_r_idx];
                let dst = &mut st.strip_inputs[si];
                dst.clear();
                for f in 0..frames {
                    let l = read_asio_sample(ptr_l, f, tl);
                    let r = read_asio_sample(ptr_r, f, tr);
                    dst.push((l, r));
                }
                filled_mask[si] = true;
                // ASIO-direct hardware input: 0 ms engine-side pipeline latency.
                st.plane.meters.strips.latency_ms[si]
                    .store(f32::to_bits(0.0), Ordering::Relaxed);
            }
        }

        // Step 4: Execute the full 64-bit EngineGraph behind fault-latched panic fence (`N-1`)
        let out_ch = st.out.primary_channels.max(2);
        let used = frames * out_ch;
        if st.out.primary.len() < used {
            st.out.primary.resize(used, 0.0);
        }
        st.out.primary[..used].fill(0.0);
        for a in st.out.aux.iter_mut() {
            a.clear();
        }
        st.out.stream.clear();
        st.out.cue.clear();

        let dsp_ok = st.graph.process_period_guarded(
            frames,
            &st.strip_inputs,
            &st.silence[..frames],
            &filled_mask,
            &mut st.out,
        );

        let mut clipped_samples = 0u64;
        for &s in &st.out.primary[..used] {
            if !s.is_finite() || s.abs() > 1.0 {
                clipped_samples += 1;
            }
        }

        // Step 5: Write quantized + TPDF-dithered samples to ASIO hardware output buffers
        for c in 0..st.num_out {
            let info = &st.buffer_infos[st.num_in + c];
            let dst_ptr = info.buffers[bidx] as *mut u8;
            let otype = st.out_types[c];
            let src_c = c.min(out_ch - 1);
            for f in 0..frames {
                let sample = st.out.primary[f * out_ch + src_c];
                write_asio_sample(dst_ptr, f, otype, sample, &mut st.dither);
            }
        }

        let vtbl = &*(*st.driver).lp_vtbl;
        let _ = (vtbl.outputReady)(st.driver);

        // Step 6: Fan out aux & stream sinks
        let aux_count = st.graph.aux_endpoint_count();
        for i in 0..aux_count {
            if let Some(ep) = st.graph.aux_endpoints().get(i) {
                if let Some(sink) = st.sinks.iter_mut().find(|s| &s.endpoint == ep) {
                    if let Some(prod) = sink.producer.as_mut() {
                        if let Some(block) = st.out.aux.get(i) {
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
        if let Some(ss) = st.stream_sink.as_mut() {
            if let Some(prod) = ss.producer.as_mut() {
                for s in st.out.stream.iter() {
                    if prod.push(*s).is_err() {
                        break;
                    }
                }
            }
        }
        if dsp_ok && !st.out.stream.is_empty() {
            if let Some(shm) = st.obs_shm.as_ref() {
                shm.push_block(&st.out.stream);
                // Publish live broadcast loudness telemetry so the OBS plugin's
                // properties panel shows true LUFS (matches the WASAPI loop).
                let lm = &st.plane.meters;
                shm.publish_loudness(
                    f32::from_bits(lm.stream_lufs_m.load(Ordering::Relaxed)),
                    f32::from_bits(lm.stream_lufs_s.load(Ordering::Relaxed)),
                    f32::from_bits(lm.stream_lufs_i.load(Ordering::Relaxed)),
                    f32::from_bits(lm.stream_rider_db.load(Ordering::Relaxed)),
                );
            }
        }
        if let Some(cs) = st.cue_sink.as_mut() {
            if let Some(prod) = cs.producer.as_mut() {
                for s in st.out.cue.iter() {
                    if prod.push(*s).is_err() {
                        break;
                    }
                }
            }
        }

        let exec_us = cb_start.elapsed().as_micros().min(u32::MAX as u128) as u32;
        let deadline_us = ((frames as u64 * 1_000_000) / st.sample_rate.max(8000) as u64).max(1) as u32;
        st.plane
            .diagnostics
            .record(exec_us, deadline_us, frames as u64, clipped_samples);
    }

    #[inline(always)]
    unsafe fn read_asio_sample(ptr: *const u8, idx: usize, sample_type: i32) -> f32 {
        if ptr.is_null() {
            return 0.0;
        }
        match sample_type {
            ASIO_ST_FLOAT32_LSB => {
                let v = *(ptr as *const f32).add(idx);
                if v.is_finite() { v.clamp(-16.0, 16.0) } else { 0.0 }
            }
            ASIO_ST_FLOAT64_LSB => {
                let v = *(ptr as *const f64).add(idx) as f32;
                if v.is_finite() { v.clamp(-16.0, 16.0) } else { 0.0 }
            }
            ASIO_ST_INT32_LSB => (*(ptr as *const i32).add(idx) as f64 / 2_147_483_648.0) as f32,
            ASIO_ST_INT16_LSB => *(ptr as *const i16).add(idx) as f32 / 32_768.0,
            ASIO_ST_INT24_LSB => {
                let p = ptr.add(idx * 3);
                let b0 = *p;
                let b1 = *p.add(1);
                let b2 = *p.add(2);
                let sign = if (b2 & 0x80) != 0 { 0xFF } else { 0x00 };
                (i32::from_le_bytes([b0, b1, b2, sign]) as f64 / 8_388_608.0) as f32
            }
            _ => 0.0,
        }
    }

    #[inline(always)]
    unsafe fn write_asio_sample(
        ptr: *mut u8,
        idx: usize,
        sample_type: i32,
        sample: f32,
        dither: &mut TpdfDither,
    ) {
        if ptr.is_null() {
            return;
        }
        let clean = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        match sample_type {
            ASIO_ST_FLOAT32_LSB => *(ptr as *mut f32).add(idx) = clean,
            ASIO_ST_FLOAT64_LSB => *(ptr as *mut f64).add(idx) = clean as f64,
            ASIO_ST_INT32_LSB => {
                let s = dither.quantize(clean, 24);
                let n = ((s as f64) * 8_388_607.0).round() as i32;
                *(ptr as *mut i32).add(idx) = n.clamp(-8_388_608, 8_388_607) << 8;
            }
            ASIO_ST_INT16_LSB => {
                let s = dither.quantize(clean, 16);
                let n = ((s as f64) * 32_767.0).round() as i32;
                *(ptr as *mut i16).add(idx) = n.clamp(-32_768, 32_767) as i16;
            }
            ASIO_ST_INT24_LSB => {
                let s = dither.quantize(clean, 24);
                let n = ((s as f64) * 8_388_607.0).round() as i32;
                let bytes = n.clamp(-8_388_608, 8_388_607).to_le_bytes();
                let p = ptr.add(idx * 3);
                *p = bytes[0];
                *p.add(1) = bytes[1];
                *p.add(2) = bytes[2];
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_asio_primary(
        clsid_str: String,
        endpoint_id: String,
        channels_hint: Option<u16>,
        endpoint_labels: HashMap<String, String>,
        plane: Arc<ControlPlane>,
        mut graph: Box<EngineGraph>,
        feeds: Vec<CaptureWorker>,
        sinks: Vec<SinkWorker>,
        stream_sink: Option<SinkWorker>,
        cue_sink: Option<SinkWorker>,
        config_generation: Arc<AtomicU64>,
    ) -> Result<PrimaryHandle, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let clsid_for_timeout = clsid_str.clone();
        // Publish an EXPLICIT capture ring target for ASIO-primary mode: the old code
        // never wrote it here, so the capture-side occupancy PLL paced feeds against a
        // stale value left over from a previous WASAPI session (or the 8 ms default)
        // while the ASIO overrun trim targeted a different fixed 12 ms — three
        // inconsistent pacing targets. One agreed target: 8 ms.
        plane.capture_ring_target_ms.store(8, Ordering::Relaxed);
        let (ready_tx, ready_rx) =
            std::sync::mpsc::sync_channel::<Result<PrimaryInfo, String>>(1);

        let join = std::thread::Builder::new()
            .name("hkm-asio-render".into())
            .stack_size(AUDIO_THREAD_STACK_BYTES)
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let _mmcss = super::super::io::MmcssGuard::enter_pro_audio();
                    unsafe {
                        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    }
                    let wide: Vec<u16> =
                        clsid_str.encode_utf16().chain(std::iter::once(0)).collect();
                    let clsid = match unsafe { CLSIDFromString(PCWSTR(wide.as_ptr())) } {
                        Ok(c) => c,
                        Err(e) => {
                            unsafe { CoUninitialize() };
                            let _ = ready_tx
                                .send(Err(format!("Invalid ASIO CLSID '{clsid_str}': {e}")));
                            return;
                        }
                    };

                    let raw_ptr: *mut c_void = unsafe {
                        let mut unk: *mut c_void = ptr::null_mut();
                        let hr = windows::Win32::System::Com::CoCreateInstance::<
                            _,
                            windows::core::IUnknown,
                        >(&clsid, None, CLSCTX_INPROC_SERVER);
                        match hr {
                            Ok(u) => {
                                let mut out_p: *mut c_void = ptr::null_mut();
                                let qhr = windows::core::Interface::query(&u, &clsid, &mut out_p);
                                if qhr.is_ok() && !out_p.is_null() {
                                    unk = out_p;
                                }
                            }
                            Err(e) => {
                                CoUninitialize();
                                let _ = ready_tx.send(Err(format!(
                                    "CoCreateInstance(ASIO '{clsid_str}') failed: {e}"
                                )));
                                return;
                            }
                        }
                        unk
                    };

                    if raw_ptr.is_null() {
                        unsafe { CoUninitialize() };
                        let _ = ready_tx.send(Err(format!(
                            "ASIO driver '{clsid_str}' failed QueryInterface for IASIO"
                        )));
                        return;
                    }

                    let driver = raw_ptr as *mut IAsio;
                    let vtbl = unsafe { &*(*driver).lp_vtbl };

                    if unsafe { (vtbl.init)(driver, ptr::null_mut()) } == 0 {
                        unsafe {
                            (vtbl.Release)(driver);
                            CoUninitialize();
                        }
                        let _ = ready_tx.send(Err(format!(
                            "ASIO driver '{clsid_str}' init() returned false (hardware unplugged?)"
                        )));
                        return;
                    }

                    let mut num_in = 0i32;
                    let mut num_out = 0i32;
                    if unsafe { (vtbl.getChannels)(driver, &mut num_in, &mut num_out) } != ASE_OK
                        || num_out <= 0
                    {
                        unsafe {
                            (vtbl.Release)(driver);
                            CoUninitialize();
                        }
                        let _ = ready_tx.send(Err(format!(
                            "ASIO driver '{clsid_str}' reported no output channels"
                        )));
                        return;
                    }

                    let use_in = (num_in.max(0) as usize).min(MAX_STRIPS * 2);
                    let max_out_hint = channels_hint.map(|c| c as usize).unwrap_or(32).clamp(2, 32);
                    let use_out = (num_out.max(2) as usize).min(max_out_hint);

                    let mut min_bs = 0i32;
                    let mut max_bs = 0i32;
                    let mut pref_bs = 0i32;
                    let mut gran = 0i32;
                    let _ = unsafe {
                        (vtbl.getBufferSize)(
                            driver,
                            &mut min_bs,
                            &mut max_bs,
                            &mut pref_bs,
                            &mut gran,
                        )
                    };
                    let buf_size = pref_bs.clamp(32, 2048) as usize;

                    let requested_sr = plane.target_engine_rate.load(Ordering::Relaxed).max(48_000);
                    if unsafe { (vtbl.canSampleRate)(driver, requested_sr as f64) } == ASE_OK {
                        let _ = unsafe { (vtbl.setSampleRate)(driver, requested_sr as f64) };
                    }
                    let mut actual_sr = requested_sr as f64;
                    let _ = unsafe { (vtbl.getSampleRate)(driver, &mut actual_sr) };
                    if actual_sr < 8000.0 {
                        actual_sr = 48_000.0;
                    }
                    let sr_u32 = actual_sr.round() as u32;

                    let mut buffer_infos = Vec::with_capacity(use_in + use_out);
                    let mut in_types = Vec::with_capacity(use_in);
                    let mut out_types = Vec::with_capacity(use_out);

                    for c in 0..use_in {
                        let mut info = AsioChannelInfo {
                            channel: c as i32,
                            is_input: 1,
                            is_active: 0,
                            channel_group: 0,
                            sample_type: ASIO_ST_INT32_LSB,
                            name: [0; 32],
                        };
                        let _ = unsafe { (vtbl.getChannelInfo)(driver, &mut info) };
                        in_types.push(info.sample_type);
                        buffer_infos.push(AsioBufferInfo {
                            is_input: 1,
                            channel_num: c as i32,
                            buffers: [ptr::null_mut(); 2],
                        });
                    }
                    for c in 0..use_out {
                        let mut info = AsioChannelInfo {
                            channel: c as i32,
                            is_input: 0,
                            is_active: 0,
                            channel_group: 0,
                            sample_type: ASIO_ST_INT32_LSB,
                            name: [0; 32],
                        };
                        let _ = unsafe { (vtbl.getChannelInfo)(driver, &mut info) };
                        out_types.push(info.sample_type);
                        buffer_infos.push(AsioBufferInfo {
                            is_input: 0,
                            channel_num: c as i32,
                            buffers: [ptr::null_mut(); 2],
                        });
                    }

                    let mut callbacks = AsioCallbacks {
                        buffer_switch: cb_buffer_switch,
                        sample_rate_did_change: cb_sample_rate_did_change,
                        asio_message: cb_asio_message,
                        buffer_switch_time_info: cb_buffer_switch_time_info,
                    };

                    let cb_res = unsafe {
                        (vtbl.createBuffers)(
                            driver,
                            buffer_infos.as_mut_ptr(),
                            buffer_infos.len() as i32,
                            buf_size as i32,
                            &mut callbacks,
                        )
                    };
                    if cb_res != ASE_OK && cb_res != ASE_SUCCESS {
                        unsafe {
                            (vtbl.Release)(driver);
                            CoUninitialize();
                        }
                        let _ = ready_tx.send(Err(format!(
                            "ASIO '{clsid_str}' createBuffers failed ({cb_res})"
                        )));
                        return;
                    }

                    super::super::dsp::set_nominal_fs(sr_u32 as f32);
                    plane.target_engine_rate.store(sr_u32, Ordering::Relaxed);
                    graph.set_primary_channels(use_out);

                    let feed_count = feeds.len();
                    let sink_count = sinks.len().max(1);
                    let routing_ctx = RoutingCtx {
                        primary_endpoint: Some(endpoint_id.clone()),
                        primary_channels: use_out,
                        endpoint_labels,
                    };

                    let mut state = Box::new(ActiveAsioEngineState {
                        driver,
                        buffer_infos,
                        in_types,
                        out_types,
                        num_in: use_in,
                        num_out: use_out,
                        buf_size,
                        sample_rate: sr_u32,
                        plane: plane.clone(),
                        graph,
                        feeds,
                        feed_bufs: (0..feed_count)
                            .map(|_| Vec::with_capacity(buf_size))
                            .collect(),
                        feed_states: (0..feed_count)
                            .map(|_| AsioFeedState::default())
                            .collect(),
                        sinks,
                        stream_sink,
                        cue_sink,
                        obs_shm: super::super::obs_shm::ObsShmProducer::open_default(sr_u32),
                        config_generation,
                        last_config_gen: u64::MAX,
                        last_cfg: None,
                        routing_ctx,
                        strip_inputs: (0..MAX_STRIPS)
                            .map(|_| Vec::with_capacity(buf_size))
                            .collect(),
                        silence: vec![(0.0, 0.0); buf_size],
                        out: GraphOutputs {
                            primary: vec![0.0; buf_size * use_out.max(2)],
                            primary_channels: use_out,
                            aux: vec![Vec::with_capacity(buf_size); sink_count],
                            stream: Vec::with_capacity(buf_size),
                            ..Default::default()
                        },
                        dither: TpdfDither::new(true),
                        stop: stop2.clone(),
                    });

                    // Flush any stale WASAPI/loopback capture backlog before ASIO start()
                    // so sample #0 is 100% synced with the live input signal!
                    let keep_frames = buf_size.max((sr_u32 as usize * 10 / 1000).max(128));
                    for feed in state.feeds.iter_mut() {
                        if let Some(cons) = feed.consumer.as_mut() {
                            let avail = cons.slots();
                            if avail > keep_frames {
                                for _ in 0..(avail - keep_frames) {
                                    if cons.pop().is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }

                    let state_addr = (&mut *state as *mut ActiveAsioEngineState) as usize;
                    ASIO_STATE_PTR.store(state_addr, Ordering::Release);

                    let start_res = unsafe { (vtbl.start)(driver) };
                    if start_res != ASE_OK && start_res != ASE_SUCCESS {
                        ASIO_STATE_PTR.store(0, Ordering::SeqCst);
                        unsafe {
                            (vtbl.disposeBuffers)(driver);
                            (vtbl.Release)(driver);
                            CoUninitialize();
                        }
                        let _ = ready_tx.send(Err(format!(
                            "ASIO '{clsid_str}' start() failed ({start_res})"
                        )));
                        return;
                    }

                    let _ = ready_tx.send(Ok(PrimaryInfo {
                        sample_rate: sr_u32,
                        channels: use_out as u32,
                        period_frames: buf_size as u32,
                        endpoint: Some(endpoint_id),
                        mode: "asio",
                    }));

                    while !stop2.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    let _ = unsafe { (vtbl.stop)(driver) };

                    // Wait-free teardown: clear atomic pointer & wait for any in-flight callback
                    ASIO_STATE_PTR.store(0, Ordering::SeqCst);
                    let wait_deadline = Instant::now() + Duration::from_millis(500);
                    while ASIO_IN_CALLBACK.load(Ordering::Acquire)
                        && Instant::now() < wait_deadline
                    {
                        std::thread::yield_now();
                    }
                    unsafe {
                        (vtbl.disposeBuffers)(driver);
                        (vtbl.Release)(driver);
                        CoUninitialize();
                    }
                }));
            })
            .map_err(|e| format!("Failed to spawn ASIO render thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(6)) {
            Ok(Ok(info)) => Ok(PrimaryHandle {
                info,
                stop,
                join: Some(join),
                hot_cmd_tx: None,
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::Release);
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                Err(format!("ASIO driver '{clsid_for_timeout}' open timed out"))
            }
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub use win64_asio::start_asio_primary;

#[cfg(not(all(windows, target_arch = "x86_64")))]
#[allow(clippy::too_many_arguments)]
pub fn start_asio_primary(
    _clsid_str: String,
    _endpoint_id: String,
    _channels_hint: Option<u16>,
    _endpoint_labels: HashMap<String, String>,
    _plane: Arc<ControlPlane>,
    _graph: Box<EngineGraph>,
    _feeds: Vec<CaptureWorker>,
    _sinks: Vec<SinkWorker>,
    _stream_sink: Option<SinkWorker>,
    _cue_sink: Option<SinkWorker>,
    _config_generation: Arc<AtomicU64>,
) -> Result<PrimaryHandle, String> {
    Err("Steinberg ASIO requires Windows x64".into())
}
