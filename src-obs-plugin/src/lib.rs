//! Native OBS Studio Source Plugin (`hkm_audio_source.dll`).
//!
//! Registers input source `"HKM Audio Console (Broadcast Bus)"` inside OBS Studio 28–33+
//! and feeds direct, low-latency, PA-mute-safe 48 kHz float32 stereo Broadcast Bus audio
//! straight from `HKM Audio System` via lock-free shared memory (`Local\HKM_Broadcast_Audio_v1`).

mod obs_ffi;
mod shm;

use obs_ffi::{
    resolve_obs_api, ObsApi, ObsDataT, ObsModuleT, ObsPropertiesT, ObsSourceAudio, ObsSourceInfo,
    ObsSourceT, AUDIO_FORMAT_FLOAT, MAX_AV_PLANES, OBS_ICON_TYPE_AUDIO_INPUT, OBS_SOURCE_AUDIO,
    OBS_SOURCE_TYPE_INPUT, OBS_TEXT_INFO, SPEAKERS_STEREO,
};
use shm::ShmClient;
use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

static OBS_MODULE_PTR: std::sync::atomic::AtomicPtr<ObsModuleT> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
static OBS_API: OnceLock<ObsApi> = OnceLock::new();
static SOURCE_INFO: OnceLock<SendSourceInfo> = OnceLock::new();

struct SendSourceInfo(ObsSourceInfo);
unsafe impl Sync for SendSourceInfo {}
unsafe impl Send for SendSourceInfo {}

/// Compatible with OBS Studio 28.0 through 33+ (patch bits ignored by `libobs`).
const TARGET_LIBOBS_API_VER: u32 = 28u32 << 24;

struct SourceCtx {
    stop: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    live_sample_rate: Arc<AtomicU32>,
    /// Packed v1-compatible loudness telemetry mirrored from the SHM reserved
    /// slots by the reader thread (`[0]`=M|S, `[1]`=I|rider) for the properties panel.
    lufs_packed: Arc<[AtomicU64; 2]>,
    join: Option<JoinHandle<()>>,
}

#[no_mangle]
pub extern "C" fn obs_module_set_pointer(module: *mut ObsModuleT) {
    OBS_MODULE_PTR.store(module, Ordering::Release);
}

#[no_mangle]
pub extern "C" fn obs_module_ver() -> u32 {
    TARGET_LIBOBS_API_VER
}

#[no_mangle]
pub extern "C" fn obs_module_name() -> *const c_char {
    c"HKM Audio Console Broadcast Source".as_ptr()
}

#[no_mangle]
pub extern "C" fn obs_module_description() -> *const c_char {
    c"Direct low-latency Broadcast Bus audio source for HKM Audio System".as_ptr()
}

#[no_mangle]
pub extern "C" fn obs_module_load() -> bool {
    std::panic::catch_unwind(|| {
        let Some(api) = resolve_obs_api() else {
            return false;
        };
        let register_fn = api.register_source_s;
        let _ = OBS_API.set(api);

        let info_box = SOURCE_INFO.get_or_init(|| {
            let info = ObsSourceInfo {
                id: c"hkm_audio_console_broadcast".as_ptr(),
                r#type: OBS_SOURCE_TYPE_INPUT,
                output_flags: OBS_SOURCE_AUDIO,
                get_name: Some(source_get_name),
                create: Some(source_create),
                destroy: Some(source_destroy),
                get_properties: Some(source_get_properties),
                icon_type: OBS_ICON_TYPE_AUDIO_INPUT,
                version: 1,
                ..Default::default()
            };
            SendSourceInfo(info)
        });

        unsafe {
            register_fn(&info_box.0 as *const ObsSourceInfo, std::mem::size_of::<ObsSourceInfo>());
        }
        true
    })
    .unwrap_or(false)
}

#[no_mangle]
pub extern "C" fn obs_module_unload() {
    OBS_MODULE_PTR.store(std::ptr::null_mut(), Ordering::Release);
}

unsafe extern "C" fn source_get_name(_type_data: *mut c_void) -> *const c_char {
    c"HKM Audio Console (Broadcast Bus)".as_ptr()
}

unsafe extern "C" fn source_get_properties(data: *mut c_void) -> *mut ObsPropertiesT {
    std::panic::catch_unwind(|| {
        let Some(api) = OBS_API.get() else {
            return std::ptr::null_mut();
        };
        let (Some(props_create), Some(props_add_text)) =
            (api.properties_create, api.properties_add_text)
        else {
            return std::ptr::null_mut();
        };

        let props = props_create();
        if props.is_null() {
            return props;
        }

        // Live broadcast loudness telemetry (BS.1770 LUFS + loudness rider gain)
        // published by the engine into the SHM reserved slots — the professional
        // workflow touch: the OBS properties panel shows the TRUE stream loudness.
        let lufs_line: Option<String> = data.cast::<SourceCtx>().as_ref().map(|ctx| {
            let p0 = ctx.lufs_packed[0].load(Ordering::Acquire);
            let p1 = ctx.lufs_packed[1].load(Ordering::Acquire);
            let unpack = |bits: u64| f32::from_bits(bits as u32);
            if p0 == 0 && p1 == 0 {
                String::new()
            } else {
                format!(
                    " | Loudness S {:+.1} LUFS (I {:+.1}, M {:+.1}) | Rider {:+.1} dB",
                    unpack(p0 >> 32),
                    unpack(p1 & 0xFFFF_FFFF),
                    unpack(p0 & 0xFFFF_FFFF),
                    unpack(p1 >> 32),
                )
            }
        });

        let info_text = if let Some(ctx) = data.cast::<SourceCtx>().as_ref() {
            if ctx.connected.load(Ordering::Acquire) {
                let sr = ctx.live_sample_rate.load(Ordering::Acquire);
                let rate_txt = if sr >= 88_200 {
                    "High-Res 96 kHz"
                } else {
                    "48 kHz"
                };
                format!("CONNECTED: Direct float32 stereo Broadcast Bus ({rate_txt}).{}
Sync tip: use OBS Advanced Audio Properties for per-source Sync Offset; set the OBS project sample rate to 48 kHz for a 1:1 sample-locked feed.",
                    lufs_line.unwrap_or_default())
            } else {
                "WAITING: Start HKM Audio System and click LIVE AUDIO to stream directly into OBS.".to_string()
            }
        } else {
            "HKM Audio Console Broadcast Bus".to_string()
        };

        let c_info = CString::new(info_text.replace('\n', " ")).unwrap_or_else(|_| {
            CString::new("HKM Audio Console Broadcast Bus").unwrap_or_default()
        });
        props_add_text(
            props,
            c"hkm_status".as_ptr(),
            c_info.as_ptr(),
            OBS_TEXT_INFO,
        );
        props
    })
    .unwrap_or(std::ptr::null_mut())
}

struct SendSourcePtr(*mut ObsSourceT);
unsafe impl Send for SendSourcePtr {}

unsafe extern "C" fn source_create(
    _settings: *mut ObsDataT,
    source: *mut ObsSourceT,
) -> *mut c_void {
    std::panic::catch_unwind(|| {
        if source.is_null() {
            return std::ptr::null_mut();
        }
        let stop = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(false));
        let live_sample_rate = Arc::new(AtomicU32::new(48_000));
        let lufs_packed: Arc<[AtomicU64; 2]> =
            Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);

        let stop_w = stop.clone();
        let conn_w = connected.clone();
        let sr_w = live_sample_rate.clone();
        let lufs_w = lufs_packed.clone();
        let src_ptr = SendSourcePtr(source);

        let join = std::thread::Builder::new()
            .name("hkm-obs-reader".into())
            .spawn(move || reader_thread(src_ptr, stop_w, conn_w, sr_w, lufs_w))
            .ok();

        let ctx = Box::new(SourceCtx {
            stop,
            connected,
            live_sample_rate,
            lufs_packed,
            join,
        });
        Box::into_raw(ctx) as *mut c_void
    })
    .unwrap_or(std::ptr::null_mut())
}

unsafe extern "C" fn source_destroy(data: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if data.is_null() {
            return;
        }
        let mut ctx = Box::from_raw(data as *mut SourceCtx);
        ctx.stop.store(true, Ordering::Release);
        if let Some(j) = ctx.join.take() {
            let _ = j.join();
        }
    });
}

fn reader_thread(
    src_ptr: SendSourcePtr,
    stop: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    live_sample_rate: Arc<AtomicU32>,
    lufs_packed: Arc<[AtomicU64; 2]>,
) {
    let Some(api) = OBS_API.get() else {
        return;
    };
    let mut client: Option<ShmClient> = None;
    let mut buf: Vec<f32> = Vec::with_capacity(4096 * 2);
    let mut ts_ns: u64 = 0;

    while !stop.load(Ordering::Acquire) {
        if client.is_none() {
            client = ShmClient::open_default();
            if client.is_none() {
                connected.store(false, Ordering::Release);
                ts_ns = 0;
                std::thread::sleep(Duration::from_millis(120));
                continue;
            }
        }

        let Some(cl) = client.as_mut() else {
            continue;
        };

        let (frames, sr, live, reset) = cl.poll_audio(&mut buf, 2048);
        live_sample_rate.store(sr, Ordering::Release);
        connected.store(live, Ordering::Release);

        if !live {
            // Producer stopped; drop client so reopening detects fresh SHM mapping cleanly.
            client = None;
            ts_ns = 0;
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }

        // Mirror the engine's live loudness telemetry into the properties panel state.
        if let Some((p0, p1)) = cl.loudness_packed() {
            lufs_packed[0].store(p0, Ordering::Release);
            lufs_packed[1].store(p1, Ordering::Release);
        }

        if reset {
            ts_ns = 0;
        }

        if frames > 0 {
            let now_ns = unsafe { (api.os_gettime_ns)() };
            let block_ns = (frames as u64)
                .saturating_mul(1_000_000_000)
                / (sr.max(8_000) as u64);

            if ts_ns == 0 || now_ns.abs_diff(ts_ns) > 80_000_000 {
                ts_ns = now_ns.saturating_sub(block_ns);
            }

            let mut data_planes = [std::ptr::null::<u8>(); MAX_AV_PLANES];
            data_planes[0] = buf.as_ptr() as *const u8;
            let packet = ObsSourceAudio {
                data: data_planes,
                frames: frames as u32,
                speakers: SPEAKERS_STEREO,
                format: AUDIO_FORMAT_FLOAT,
                samples_per_sec: sr,
                timestamp: ts_ns,
            };
            unsafe {
                (api.source_output_audio)(src_ptr.0, &packet as *const ObsSourceAudio);
            }
            ts_ns = ts_ns.saturating_add(block_ns);
        } else {
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    connected.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::obs_ffi::{ObsSourceAudio, ObsSourceInfo};

    #[test]
    fn obs_abi_struct_sizes_match_libobs() {
        assert_eq!(std::mem::size_of::<ObsSourceAudio>(), 88);
        assert!(std::mem::size_of::<ObsSourceInfo>() >= 400);
        assert_eq!(super::obs_module_ver(), (28u32 << 24));
    }

    #[cfg(windows)]
    #[test]
    fn shared_memory_consumer_roundtrip() {
        let name = format!("Local\\HKM_ObsPlugin_Test_{}", std::process::id());
        let writer = super::shm::TestShmWriter::create(&name, 48_000).expect("create test shm");
        let mut reader = super::shm::ShmClient::open_named(&name).expect("open test shm");

        let block: Vec<(f32, f32)> = (0..256)
            .map(|i| ((i as f32) * 0.001, -(i as f32) * 0.001))
            .collect();
        writer.push(&block);

        let mut out = Vec::new();
        let (frames, sr, live, _reset) = reader.poll_audio(&mut out, 1024);
        assert!(live);
        assert_eq!(sr, 48_000);
        assert_eq!(frames, 256);
        assert_eq!(out.len(), 512);
        assert!((out[10] - 0.005).abs() < 1e-6);
        assert!((out[11] + 0.005).abs() < 1e-6);
    }
}
