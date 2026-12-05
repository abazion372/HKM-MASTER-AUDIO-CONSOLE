//! Lock-Free Shared Memory Broadcast Audio Bridge (`HKM Audio System` -> `OBS Studio` Native Source Plugin).
//!
//! Architecture:
//! - Audio render thread writes post-limiter stereo Broadcast Stream Bus (`48 kHz` / engine rate,
//!   interleaved `f32`) directly into a named Windows Shared Memory ring buffer (`Local\HKM_Broadcast_Audio_v1`).
//! - Zero locks, zero allocations, zero syscalls per audio block in the audio callback path.
//! - Native OBS Studio plugin (`hkm_audio_source.dll`) maps the exact same `#[repr(C)]` layout
//!   and calls `obs_source_output_audio` at ~4 ms intervals with monotonic timestamps.
//! - Completely independent of Windows Audio Engine / VB-Cable, PA-mute safe, zero sample-rate drift,
//!   and never creates input/output feedback loops.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const OBS_SHM_NAME: &str = "Local\\HKM_Broadcast_Audio_v1";
pub const OBS_SHM_MAGIC: u32 = 0x484B_4D31; // "HKM1"
pub const OBS_SHM_VERSION: u32 = 1;
/// Power-of-two ring capacity (~341 ms at 48 kHz stereo `f32`).
pub const OBS_SHM_CAP_FRAMES: usize = 16_384;

#[repr(C)]
pub struct ObsShmLayout {
    pub magic: u32,
    pub version: u32,
    pub sample_rate: AtomicU32,
    pub channels: AtomicU32,
    pub capacity_frames: u32,
    pub active: AtomicU32,
    pub session_id: AtomicU64,
    pub write_frame: AtomicU64,
    pub producer_heartbeat_ms: AtomicU64,
    pub reader_count: AtomicU32,
    pub _pad0: u32,
    pub reader_heartbeat_ms: AtomicU64,
    /// v1-compatible loudness telemetry slots (were zero/unused in v1):
    /// `[0]` = momentary LUFS bits (low 32) | short-term LUFS bits (high 32);
    /// `[1]` = integrated LUFS bits (low 32) | rider gain dB bits (high 32).
    /// Old plugins ignore them; new plugins treat all-zero as "not published".
    pub _reserved: [AtomicU64; 2],
    pub pcm: [f32; OBS_SHM_CAP_FRAMES * 2],
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ObsBridgeStatus {
    pub active: bool,
    pub sample_rate: u32,
    pub obs_connected: bool,
    pub reader_count: u32,
}

#[inline]
fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(windows)]
mod win_imp {
    use super::*;
    use std::ffi::c_void;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
        FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub struct ObsShmProducer {
        handle: HANDLE,
        view: MEMORY_MAPPED_VIEW_ADDRESS,
        layout: *mut ObsShmLayout,
    }

    // SAFETY: `ObsShmLayout` uses atomic synchronization for all cross-process shared state
    // and `pcm` slots are written strictly by the single owning producer before Release-storing `write_frame`.
    unsafe impl Send for ObsShmProducer {}
    unsafe impl Sync for ObsShmProducer {}

    impl ObsShmProducer {
        pub fn open_default(sample_rate: u32) -> Option<Self> {
            Self::open_named(OBS_SHM_NAME, sample_rate)
        }

        pub fn open_named(name: &str, sample_rate: u32) -> Option<Self> {
            let size = std::mem::size_of::<ObsShmLayout>();
            let high = ((size as u64) >> 32) as u32;
            let low = (size as u64 & 0xFFFF_FFFF) as u32;
            let wide = to_wide(name);
            // SAFETY: `wide` is NUL-terminated UTF-16 matching `size_of::<ObsShmLayout>()` bytes.
            // `MapViewOfFile` result is checked non-null before casting to `*mut ObsShmLayout`, and
            // cross-process fields use atomic ordering.
            unsafe {
                let handle = CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    None,
                    PAGE_READWRITE,
                    high,
                    low,
                    PCWSTR(wide.as_ptr()),
                )
                .ok()?;
                let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size);
                if view.Value.is_null() {
                    let _ = CloseHandle(handle);
                    return None;
                }
                let layout = view.Value as *mut ObsShmLayout;
                let sr = sample_rate.clamp(8_000, 384_000);
                let sid = epoch_ms().max(1);
                let l = &*layout;
                let fresh_init = l.magic != OBS_SHM_MAGIC
                    || l.version != OBS_SHM_VERSION
                    || l.capacity_frames != OBS_SHM_CAP_FRAMES as u32;
                if fresh_init {
                    std::ptr::write_bytes(view.Value as *mut u8, 0, size);
                    (*layout).magic = OBS_SHM_MAGIC;
                    (*layout).version = OBS_SHM_VERSION;
                    (*layout).capacity_frames = OBS_SHM_CAP_FRAMES as u32;
                }
                let l = &*layout;
                l.channels.store(2, Ordering::Release);
                l.sample_rate.store(sr, Ordering::Release);
                l.session_id.store(sid, Ordering::Release);
                l.write_frame.store(0, Ordering::Release);
                l.producer_heartbeat_ms.store(epoch_ms(), Ordering::Release);
                l.active.store(1, Ordering::Release);
                Some(Self {
                    handle,
                    view,
                    layout,
                })
            }
        }

        pub fn set_sample_rate(&self, sample_rate: u32) {
            let sr = sample_rate.clamp(8_000, 384_000);
            // SAFETY: `self.layout` remains mapped & aligned until `Drop`.
            unsafe {
                (*self.layout).sample_rate.store(sr, Ordering::Release);
            }
        }

        /// Wait-free ring push into shared memory. Zero locks, zero heap allocations.
        #[inline]
        pub fn push_block(&self, block: &[(f32, f32)]) {
            if block.is_empty() {
                return;
            }
            // SAFETY: Single owning producer holds `&mut *self.layout` to a live mapped `ObsShmLayout`;
            // `(w & mask) * 2 + 1 < OBS_SHM_CAP_FRAMES * 2` holds because `OBS_SHM_CAP_FRAMES` is 16384 (2^14).
            unsafe {
                let l = &mut *self.layout;
                let mut w = l.write_frame.load(Ordering::Relaxed);
                let mask = OBS_SHM_CAP_FRAMES - 1;
                for &(sl, sr) in block {
                    let slot = (w as usize & mask) * 2;
                    l.pcm[slot] = if sl.is_finite() { sl } else { 0.0 };
                    l.pcm[slot + 1] = if sr.is_finite() { sr } else { 0.0 };
                    w = w.wrapping_add(1);
                }
                l.producer_heartbeat_ms.store(epoch_ms(), Ordering::Relaxed);
                l.active.store(1, Ordering::Relaxed);
                l.write_frame.store(w, Ordering::Release);
            }
        }

        /// Publish live broadcast loudness telemetry (BS.1770 LUFS M/S/I + rider
        /// gain dB) into the v1-compatible reserved slots so the OBS plugin's
        /// properties panel can show the true broadcast-bus loudness.
        pub fn publish_loudness(&self, lufs_m: f32, lufs_s: f32, lufs_i: f32, rider_db: f32) {
            let pack = |v: f32| -> u64 {
                if v.is_finite() {
                    v.to_bits() as u64
                } else {
                    0
                }
            };
            let m = pack(lufs_m);
            let s = pack(lufs_s);
            let i = pack(lufs_i);
            let r = pack(rider_db);
            // SAFETY: `self.layout` is mapped and valid while `self` is alive.
            unsafe {
                let l = &*self.layout;
                l._reserved[0].store(m | (s << 32), Ordering::Release);
                l._reserved[1].store(i | (r << 32), Ordering::Release);
            }
        }

        pub fn snapshot_status(&self) -> ObsBridgeStatus {
            // SAFETY: `self.layout` is mapped and valid while `self` is alive.
            unsafe { status_from_layout(&*self.layout) }
        }
    }

    impl Drop for ObsShmProducer {
        fn drop(&mut self) {
            // SAFETY: Unmaps view before closing mapping handle; zeroes raw pointers after free.
            unsafe {
                if !self.layout.is_null() {
                    (*self.layout).active.store(0, Ordering::Release);
                }
                if !self.view.Value.is_null() {
                    let _ = UnmapViewOfFile(self.view);
                    self.view.Value = std::ptr::null_mut::<c_void>();
                }
                if !self.handle.is_invalid() {
                    let _ = CloseHandle(self.handle);
                    self.handle = INVALID_HANDLE_VALUE;
                }
            }
        }
    }

    pub fn query_bridge_status() -> ObsBridgeStatus {
        query_bridge_status_named(OBS_SHM_NAME)
    }

    pub fn query_bridge_status_named(name: &str) -> ObsBridgeStatus {
        let size = std::mem::size_of::<ObsShmLayout>();
        let wide = to_wide(name);
        // SAFETY: Opens read-only view of mapped `ObsShmLayout`, validates magic/version/capacity,
        // extracts atomic counters, and unmaps/closes handles before returning.
        unsafe {
            let Ok(handle) = OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(wide.as_ptr())) else {
                return ObsBridgeStatus::default();
            };
            let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, size);
            if view.Value.is_null() {
                let _ = CloseHandle(handle);
                return ObsBridgeStatus::default();
            }
            let l = &*(view.Value as *const ObsShmLayout);
            let status = if l.magic == OBS_SHM_MAGIC
                && l.version == OBS_SHM_VERSION
                && l.capacity_frames as usize == OBS_SHM_CAP_FRAMES
            {
                status_from_layout(l)
            } else {
                ObsBridgeStatus::default()
            };
            let _ = UnmapViewOfFile(view);
            let _ = CloseHandle(handle);
            status
        }
    }

    unsafe fn status_from_layout(l: &ObsShmLayout) -> ObsBridgeStatus {
        let now = epoch_ms();
        let active = l.active.load(Ordering::Acquire) != 0;
        let sample_rate = l.sample_rate.load(Ordering::Acquire);
        let reader_count = l.reader_count.load(Ordering::Acquire);
        let reader_hb = l.reader_heartbeat_ms.load(Ordering::Acquire);
        let obs_connected =
            reader_count > 0 && reader_hb > 0 && now.saturating_sub(reader_hb) < 2500;
        ObsBridgeStatus {
            active,
            sample_rate,
            obs_connected,
            reader_count,
        }
    }

    /// Lightweight reader used by unit tests to verify wire compatibility with the OBS C-ABI DLL.
    pub struct ObsShmReader {
        handle: HANDLE,
        view: MEMORY_MAPPED_VIEW_ADDRESS,
        layout: *const ObsShmLayout,
        writable: bool,
        last_session: u64,
        read_frame: u64,
    }

    // SAFETY: `ObsShmReader` only accesses `self.layout` on its owning consumer thread; atomic fields
    // synchronize cross-process memory ordering.
    unsafe impl Send for ObsShmReader {}

    impl ObsShmReader {
        pub fn open_named(name: &str) -> Option<Self> {
            let size = std::mem::size_of::<ObsShmLayout>();
            let wide = to_wide(name);
            // SAFETY: Maps `size_of::<ObsShmLayout>()` bytes, checks non-null pointer and validates magic/version/capacity.
            unsafe {
                let (handle, access, writable) =
                    match OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, PCWSTR(wide.as_ptr())) {
                        Ok(h) => (h, FILE_MAP_ALL_ACCESS, true),
                        Err(_) => {
                            let h = OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(wide.as_ptr()))
                                .ok()?;
                            (h, FILE_MAP_READ, false)
                        }
                    };
                let view = MapViewOfFile(handle, access, 0, 0, size);
                if view.Value.is_null() {
                    let _ = CloseHandle(handle);
                    return None;
                }
                let l = &*(view.Value as *const ObsShmLayout);
                if l.magic != OBS_SHM_MAGIC
                    || l.version != OBS_SHM_VERSION
                    || l.capacity_frames as usize != OBS_SHM_CAP_FRAMES
                {
                    let _ = UnmapViewOfFile(view);
                    let _ = CloseHandle(handle);
                    return None;
                }
                if writable {
                    l.reader_count.fetch_add(1, Ordering::AcqRel);
                    l.reader_heartbeat_ms.store(epoch_ms(), Ordering::Release);
                }
                let session = l.session_id.load(Ordering::Acquire);
                let wf = l.write_frame.load(Ordering::Acquire);
                Some(Self {
                    handle,
                    view,
                    layout: view.Value as *const ObsShmLayout,
                    writable,
                    last_session: session,
                    read_frame: wf,
                })
            }
        }

        pub fn poll_frames(&mut self, out: &mut Vec<f32>) -> (usize, u32) {
            out.clear();
            // SAFETY: `self.layout` is mapped until `Drop`; `(slot & mask) * 2 + 1` stays within `pcm`.
            unsafe {
                let l = &*self.layout;
                if self.writable {
                    l.reader_heartbeat_ms.store(epoch_ms(), Ordering::Relaxed);
                }
                let sid = l.session_id.load(Ordering::Acquire);
                let sr = l.sample_rate.load(Ordering::Acquire).max(8_000);
                let wf = l.write_frame.load(Ordering::Acquire);
                if sid != self.last_session || wf < self.read_frame {
                    self.last_session = sid;
                    self.read_frame = wf.saturating_sub(960);
                }
                let mut avail = wf.saturating_sub(self.read_frame) as usize;
                if avail > OBS_SHM_CAP_FRAMES - 64 {
                    self.read_frame = wf.saturating_sub(960);
                    avail = wf.saturating_sub(self.read_frame) as usize;
                }
                if avail == 0 {
                    return (0, sr);
                }
                out.reserve(avail * 2);
                let mask = OBS_SHM_CAP_FRAMES - 1;
                for i in 0..avail {
                    let idx = (self.read_frame.wrapping_add(i as u64) as usize & mask) * 2;
                    out.push(l.pcm[idx]);
                    out.push(l.pcm[idx + 1]);
                }
                self.read_frame = self.read_frame.wrapping_add(avail as u64);
                (avail, sr)
            }
        }
    }

    impl Drop for ObsShmReader {
        fn drop(&mut self) {
            unsafe {
                if self.writable && !self.layout.is_null() {
                    let rc = &(*self.layout).reader_count;
                    let mut cur = rc.load(Ordering::Acquire);
                    while cur > 0 {
                        match rc.compare_exchange_weak(
                            cur,
                            cur - 1,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        ) {
                            Ok(_) => break,
                            Err(actual) => cur = actual,
                        }
                    }
                }
                if !self.view.Value.is_null() {
                    let _ = UnmapViewOfFile(self.view);
                }
                if !self.handle.is_invalid() {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod win_imp {
    use super::*;

    pub struct ObsShmProducer;
    impl ObsShmProducer {
        pub fn open_default(_sample_rate: u32) -> Option<Self> {
            None
        }
        pub fn open_named(_name: &str, _sample_rate: u32) -> Option<Self> {
            None
        }
        pub fn set_sample_rate(&self, _sample_rate: u32) {}
        pub fn push_block(&self, _block: &[(f32, f32)]) {}
        pub fn publish_loudness(&self, _lufs_m: f32, _lufs_s: f32, _lufs_i: f32, _rider_db: f32) {}
        pub fn snapshot_status(&self) -> ObsBridgeStatus {
            ObsBridgeStatus::default()
        }
    }

    pub fn query_bridge_status() -> ObsBridgeStatus {
        ObsBridgeStatus::default()
    }
    pub fn query_bridge_status_named(_name: &str) -> ObsBridgeStatus {
        ObsBridgeStatus::default()
    }

    pub struct ObsShmReader;
    impl ObsShmReader {
        pub fn open_named(_name: &str) -> Option<Self> {
            None
        }
        pub fn poll_frames(&mut self, _out: &mut Vec<f32>) -> (usize, u32) {
            (0, 48_000)
        }
    }
}

pub use win_imp::{
    query_bridge_status, query_bridge_status_named, ObsShmProducer, ObsShmReader,
};
