//! Pure-Rust Win64 Steinberg ASIO Discovery & Single-Clock Full-Duplex Backend.
//!
//! Discovers installed ASIO drivers directly from `HKLM\SOFTWARE\ASIO` (Focusrite,
//! Yamaha Steinberg, Behringer UMC, RME Fireface, MOTU, ASIO4ALL, FlexASIO) with
//! **zero C++ compiler, zero `clang`, and zero external ASIO SDK dependency**.
//!
//! Uses a 100% wait-free atomic callback pointer (`ASIO_STATE_PTR`) + in-flight
//! callback guard (`ASIO_IN_CALLBACK`) so the real-time ASIO callback never acquires
//! a mutex and shutdown waits safely for any active callback to exit before freeing.
//! If ASIO fails to initialize, `AsioPipelineResources` are returned intact so
//! `NativeAudioEngine` fails over seamlessly to WASAPI Exclusive/RAW with zero silence.

#![allow(clippy::missing_safety_doc)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use rtrb::{Consumer, Producer};

use super::core::{AudioEngineCore, EngineCommand, FftSamplePair, MeterFrame, RealtimeCounters};
use super::params::NativeAudioDeviceInfo;
use super::wasapi_io::ActiveStreamMeta;

/// Owned audio graph resources passed into ASIO and automatically returned intact
/// if ASIO cannot open, enabling seamless zero-silence failover to WASAPI.
pub struct AsioPipelineResources {
    pub engine: AudioEngineCore,
    pub cmd_rx: Consumer<EngineCommand>,
    pub fft_tx: Producer<FftSamplePair>,
    pub meter_tx: Producer<MeterFrame>,
}

/// Enumerate all installed Windows Steinberg ASIO drivers from `HKLM\SOFTWARE\ASIO`.
pub fn list_asio_drivers() -> Vec<NativeAudioDeviceInfo> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_LOCAL_MACHINE;
        use winreg::RegKey;

        let mut drivers = Vec::new();
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let Ok(asio_root) = hklm.open_subkey(r"SOFTWARE\ASIO") else {
            return drivers;
        };

        for key_name in asio_root.enum_keys().flatten() {
            if let Ok(sub) = asio_root.open_subkey(&key_name) {
                let clsid: String = sub.get_value("CLSID").unwrap_or_default();
                if clsid.is_empty() {
                    continue;
                }
                let desc: String = sub
                    .get_value("Description")
                    .ok()
                    .filter(|s: &String| !s.trim().is_empty())
                    .unwrap_or_else(|| key_name.clone());
                drivers.push(NativeAudioDeviceInfo {
                    id: format!("asio:{}", clsid.trim()),
                    name: format!("ASIO · {}", desc.trim()),
                    kind: "asio".to_string(),
                    is_default: false,
                    channels: 2,
                    sample_rate: 48_000,
                    backend: "ASIO".to_string(),
                });
            }
        }
        drivers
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

    use crate::audio_engine::dsp::TpdfDither;
    use crate::audio_engine::params::MAX_CHANNELS;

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

    struct ActiveAsioCallbackState {
        driver: *mut IAsio,
        buffer_infos: Vec<AsioBufferInfo>,
        in_types: Vec<i32>,
        out_types: Vec<i32>,
        num_in: usize,
        num_out: usize,
        buf_size: usize,
        engine: AudioEngineCore,
        cmd_rx: Consumer<EngineCommand>,
        fft_tx: Producer<FftSamplePair>,
        meter_tx: Producer<MeterFrame>,
        counters: Arc<RealtimeCounters>,
        strip_scratch: Vec<Vec<f32>>,
        out_f64: Vec<f64>,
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
                if value == 2 || value == 3 || value == 4 { 1 } else { 0 }
            }
            2 => 2, // ASIO 2.0
            7 => 0,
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
        let st = &mut *(ptr_addr as *mut ActiveAsioCallbackState);
        if st.stop.load(Ordering::Relaxed) {
            return;
        }
        let bidx = (double_buf_idx as usize) & 1;
        let frames = st.buf_size;
        let t0 = Instant::now();

        while let Ok(cmd) = st.cmd_rx.pop() {
            st.engine.apply_command(cmd);
        }

        let active_strips = (st.num_in.div_ceil(2)).min(MAX_CHANNELS);
        for s in 0..MAX_CHANNELS {
            if s < active_strips {
                st.engine.set_strip_connected(s, true);
                let in_l_idx = s * 2;
                let in_r_idx = (s * 2 + 1).min(st.num_in.saturating_sub(1));
                let ptr_l = st.buffer_infos[in_l_idx].buffers[bidx] as *const u8;
                let ptr_r = st.buffer_infos[in_r_idx].buffers[bidx] as *const u8;
                let tl = st.in_types[in_l_idx];
                let tr = st.in_types[in_r_idx];
                let dst = &mut st.strip_scratch[s][..frames * 2];
                for f in 0..frames {
                    dst[f * 2] = read_asio_sample(ptr_l, f, tl);
                    dst[f * 2 + 1] = read_asio_sample(ptr_r, f, tr);
                }
            } else {
                st.engine.set_strip_connected(s, false);
            }
        }

        let mut refs: [Option<&[f32]>; MAX_CHANNELS] = [None; MAX_CHANNELS];
        for s in 0..active_strips {
            refs[s] = Some(&st.strip_scratch[s][..frames * 2]);
        }

        let out_ch = st.num_out.max(2);
        let out_slice = &mut st.out_f64[..frames * out_ch];
        st.engine.process_block(
            &refs,
            out_slice,
            out_ch,
            frames,
            Some(&mut st.fft_tx),
            Some(&mut st.meter_tx),
        );

        for c in 0..st.num_out {
            let info = &st.buffer_infos[st.num_in + c];
            let dst_ptr = info.buffers[bidx] as *mut u8;
            let otype = st.out_types[c];
            for f in 0..frames {
                let sample = out_slice[f * out_ch + c];
                write_asio_sample(dst_ptr, f, otype, sample, &mut st.dither);
            }
        }

        let vtbl = &*(*st.driver).lp_vtbl;
        let _ = (vtbl.outputReady)(st.driver);

        st.counters
            .last_block_us
            .store(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
    }

    #[inline(always)]
    unsafe fn read_asio_sample(ptr: *const u8, idx: usize, sample_type: i32) -> f32 {
        if ptr.is_null() {
            return 0.0;
        }
        match sample_type {
            ASIO_ST_FLOAT32_LSB => *(ptr as *const f32).add(idx),
            ASIO_ST_FLOAT64_LSB => *(ptr as *const f64).add(idx) as f32,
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
        sample: f64,
        dither: &mut TpdfDither,
    ) {
        if ptr.is_null() {
            return;
        }
        match sample_type {
            ASIO_ST_FLOAT32_LSB => *(ptr as *mut f32).add(idx) = sample.clamp(-1.0, 1.0) as f32,
            ASIO_ST_FLOAT64_LSB => *(ptr as *mut f64).add(idx) = sample.clamp(-1.0, 1.0),
            ASIO_ST_INT32_LSB => *(ptr as *mut i32).add(idx) = dither.quantize_i24_in_i32(sample),
            ASIO_ST_INT16_LSB => *(ptr as *mut i16).add(idx) = dither.quantize_i16(sample),
            ASIO_ST_INT24_LSB => {
                let b = dither.quantize_i24_le(sample);
                let p = ptr.add(idx * 3);
                *p = b[0];
                *p.add(1) = b[1];
                *p.add(2) = b[2];
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_asio_session(
        clsid_str: &str,
        driver_name: &str,
        requested_sr: u32,
        stop: Arc<AtomicBool>,
        target_rate: Arc<AtomicU32>,
        meta: Arc<Mutex<ActiveStreamMeta>>,
        counters: Arc<RealtimeCounters>,
        mut res: AsioPipelineResources,
    ) -> Result<(), Box<(String, AsioPipelineResources)>> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let wide: Vec<u16> = clsid_str.encode_utf16().chain(std::iter::once(0)).collect();
        let clsid = match unsafe { CLSIDFromString(PCWSTR(wide.as_ptr())) } {
            Ok(c) => c,
            Err(e) => {
                unsafe { CoUninitialize() };
                return Err(Box::new((format!("Invalid ASIO CLSID '{}': {}", clsid_str, e), res)));
            }
        };

        let raw_ptr: *mut c_void = unsafe {
            let mut unk: *mut c_void = ptr::null_mut();
            let hr = windows::Win32::System::Com::CoCreateInstance::<_, windows::core::IUnknown>(
                &clsid,
                None,
                CLSCTX_INPROC_SERVER,
            );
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
                    return Err(Box::new((
                        format!("CoCreateInstance(ASIO '{}') failed: {}", driver_name, e),
                        res,
                    )));
                }
            }
            unk
        };

        if raw_ptr.is_null() {
            unsafe { CoUninitialize() };
            return Err(Box::new((
                format!("ASIO driver '{}' failed QI for IASIO", driver_name),
                res,
            )));
        }

        let driver = raw_ptr as *mut IAsio;
        let vtbl = unsafe { &*(*driver).lp_vtbl };

        if unsafe { (vtbl.init)(driver, ptr::null_mut()) } == 0 {
            unsafe {
                (vtbl.Release)(driver);
                CoUninitialize();
            }
            return Err(Box::new((
                format!("ASIO '{}' init() returned false (hardware unplugged?)", driver_name),
                res,
            )));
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
            return Err(Box::new((
                format!("ASIO '{}' reported no output channels", driver_name),
                res,
            )));
        }

        let use_in = (num_in.max(0) as usize).min(MAX_CHANNELS * 2);
        let use_out = (num_out.max(2) as usize).min(16);

        let mut min_bs = 0i32;
        let mut max_bs = 0i32;
        let mut pref_bs = 0i32;
        let mut gran = 0i32;
        let _ = unsafe {
            (vtbl.getBufferSize)(driver, &mut min_bs, &mut max_bs, &mut pref_bs, &mut gran)
        };
        let buf_size = pref_bs.clamp(32, 2048) as usize;

        if unsafe { (vtbl.canSampleRate)(driver, requested_sr as f64) } == ASE_OK {
            let _ = unsafe { (vtbl.setSampleRate)(driver, requested_sr as f64) };
        }
        let mut actual_sr = requested_sr as f64;
        let _ = unsafe { (vtbl.getSampleRate)(driver, &mut actual_sr) };
        if actual_sr < 8000.0 {
            actual_sr = 48_000.0;
        }
        res.engine.set_sample_rate(actual_sr);
        target_rate.store(actual_sr as u32, Ordering::Relaxed);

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
            return Err(Box::new((
                format!("ASIO '{}' createBuffers failed ({})", driver_name, cb_res),
                res,
            )));
        }

        let mut in_lat = 0i32;
        let mut out_lat = 0i32;
        let _ = unsafe { (vtbl.getLatencies)(driver, &mut in_lat, &mut out_lat) };
        let rtl_ms = ((in_lat.max(0) + out_lat.max(buf_size as i32)) as f64 / actual_sr) * 1000.0;

        let budget_us = ((buf_size as f64 / actual_sr) * 1_000_000.0).round() as u64;
        counters.budget_us.store(budget_us.max(250), Ordering::Relaxed);

        if let Ok(mut m) = meta.lock() {
            m.backend = format!(
                "Steinberg ASIO · {} Hz · {} spl · {}in/{}out",
                actual_sr as u32, buf_size, use_in, use_out
            );
            m.exclusive_mode = true;
            m.raw_mode = true;
            m.sample_rate = actual_sr as u32;
            m.buffer_frames = buf_size as u32;
            m.bit_depth = 32;
            m.output_channels = use_out as u16;
            m.round_trip_latency_ms = rtl_ms.clamp(1.0, 40.0);
            m.output_device_name = driver_name.to_string();
            m.last_error = None;
        }

        let mut state = Box::new(ActiveAsioCallbackState {
            driver,
            buffer_infos,
            in_types,
            out_types,
            num_in: use_in,
            num_out: use_out,
            buf_size,
            engine: res.engine,
            cmd_rx: res.cmd_rx,
            fft_tx: res.fft_tx,
            meter_tx: res.meter_tx,
            counters,
            strip_scratch: (0..MAX_CHANNELS)
                .map(|_| vec![0.0_f32; buf_size * 2])
                .collect(),
            out_f64: vec![0.0_f64; buf_size * use_out.max(2)],
            dither: TpdfDither::new(0x4153_494F_484B_4D32),
            stop: stop.clone(),
        });

        let state_addr = (&mut *state as *mut ActiveAsioCallbackState) as usize;
        ASIO_STATE_PTR.store(state_addr, Ordering::Release);

        let start_res = unsafe { (vtbl.start)(driver) };
        if start_res == ASE_OK || start_res == ASE_SUCCESS {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = unsafe { (vtbl.stop)(driver) };
        }

        // Wait-free teardown: clear atomic pointer & wait for any in-flight bufferSwitch to exit
        ASIO_STATE_PTR.store(0, Ordering::SeqCst);
        let wait_deadline = Instant::now() + Duration::from_millis(500);
        while ASIO_IN_CALLBACK.load(Ordering::Acquire) && Instant::now() < wait_deadline {
            std::thread::yield_now();
        }
        unsafe {
            (vtbl.disposeBuffers)(driver);
            (vtbl.Release)(driver);
            CoUninitialize();
        }

        let recovered = AsioPipelineResources {
            engine: state.engine,
            cmd_rx: state.cmd_rx,
            fft_tx: state.fft_tx,
            meter_tx: state.meter_tx,
        };

        if start_res != ASE_OK && start_res != ASE_SUCCESS {
            Err(Box::new((
                format!("ASIO '{}' start() failed ({})", driver_name, start_res),
                recovered,
            )))
        } else {
            Ok(())
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub use win64_asio::run_asio_session;

#[cfg(not(all(windows, target_arch = "x86_64")))]
#[allow(clippy::too_many_arguments)]
pub fn run_asio_session(
    _clsid_str: &str,
    _driver_name: &str,
    _requested_sr: u32,
    _stop: Arc<AtomicBool>,
    _target_rate: Arc<AtomicU32>,
    _meta: Arc<Mutex<ActiveStreamMeta>>,
    _counters: Arc<RealtimeCounters>,
    res: AsioPipelineResources,
) -> Result<(), Box<(String, AsioPipelineResources)>> {
    Err(Box::new(("ASIO requires Windows x64.".to_string(), res)))
}
