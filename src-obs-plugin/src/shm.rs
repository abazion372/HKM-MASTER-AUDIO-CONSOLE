//! Shared Memory Consumer matching `src-native/src/engine/obs_shm.rs` byte-for-byte.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const OBS_SHM_NAME: &str = "Local\\HKM_Broadcast_Audio_v1";
pub const OBS_SHM_MAGIC: u32 = 0x484B_4D31; // "HKM1"
pub const OBS_SHM_VERSION: u32 = 1;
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
    /// v1-compatible loudness telemetry slots (zero/unused by v1 producers):
    /// `[0]` = momentary LUFS bits (low 32) | short-term LUFS bits (high 32);
    /// `[1]` = integrated LUFS bits (low 32) | rider gain dB bits (high 32).
    /// All-zero = producer has not published loudness (older engine build).
    pub _reserved: [AtomicU64; 2],
    pub pcm: [f32; OBS_SHM_CAP_FRAMES * 2],
}

#[inline]
pub fn validate_shm_header(magic: u32, version: u32, capacity_frames: u32, channels: u32) -> bool {
    magic == OBS_SHM_MAGIC
        && version == OBS_SHM_VERSION
        && capacity_frames as usize == OBS_SHM_CAP_FRAMES
        && channels == 2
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
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS, FILE_MAP_READ,
        MEMORY_MAPPED_VIEW_ADDRESS,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub struct ShmClient {
        handle: HANDLE,
        view: MEMORY_MAPPED_VIEW_ADDRESS,
        layout: *const ObsShmLayout,
        writable: bool,
        last_session: u64,
        read_frame: u64,
        last_hb_ms: u64,
    }

    // SAFETY: `ShmClient` owns the mapped handle/view and only reads `self.layout` from one worker thread.
    unsafe impl Send for ShmClient {}

    impl ShmClient {
        pub fn open_default() -> Option<Self> {
            Self::open_named(OBS_SHM_NAME)
        }

        pub fn open_named(name: &str) -> Option<Self> {
            let size = std::mem::size_of::<ObsShmLayout>();
            let wide = to_wide(name);
            // SAFETY: Maps `size_of::<ObsShmLayout>()` bytes from the named section, verifies non-null pointer
            // and validates `magic`, `version`, `capacity_frames`, and `channels` before reading any PCM data.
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
                let ch = l.channels.load(Ordering::Acquire);
                if !validate_shm_header(l.magic, l.version, l.capacity_frames, ch) {
                    let _ = UnmapViewOfFile(view);
                    let _ = CloseHandle(handle);
                    return None;
                }
                let now = epoch_ms();
                if writable {
                    l.reader_count.fetch_add(1, Ordering::AcqRel);
                    l.reader_heartbeat_ms.store(now, Ordering::Release);
                }
                let sid = l.session_id.load(Ordering::Acquire);
                let wf = l.write_frame.load(Ordering::Acquire);
                // Start ~15 ms behind live write cursor for jitter immunity.
                let start_frame = wf.saturating_sub(720);
                Some(Self {
                    handle,
                    view,
                    layout: view.Value as *const ObsShmLayout,
                    writable,
                    last_session: sid,
                    read_frame: start_frame,
                    last_hb_ms: now,
                })
            }
        }

        /// Raw packed loudness slots (`[0]`=M|S, `[1]`=I|rider); `None` when the
        /// producer never published (both zero). Unpack: low 32 = M/I, high 32 =
        /// S/rider (f32 bits).
        pub fn loudness_packed(&self) -> Option<(u64, u64)> {
            // SAFETY: `self.layout` points to an immutable mapped `ObsShmLayout`
            // already validated in `open_named`; only atomic slots are read.
            unsafe {
                let l = &*self.layout;
                let packed0 = l._reserved[0].load(Ordering::Acquire);
                let packed1 = l._reserved[1].load(Ordering::Acquire);
                if packed0 == 0 && packed1 == 0 {
                    return None;
                }
                Some((packed0, packed1))
            }
        }

        /// Returns `(frames_read, sample_rate, producer_active, session_reset)`.
        pub fn poll_audio(&mut self, out: &mut Vec<f32>, max_frames: usize) -> (usize, u32, bool, bool) {
            out.clear();
            let capped_max = max_frames.min(OBS_SHM_CAP_FRAMES);
            let now = epoch_ms();
            // SAFETY: `self.layout` points to an immutable mapped `ObsShmLayout` verified in `open_named`.
            // All header fields are re-validated before indexing `pcm[(idx & mask) * 2]`.
            unsafe {
                let l = &*self.layout;
                if !validate_shm_header(
                    l.magic,
                    l.version,
                    l.capacity_frames,
                    l.channels.load(Ordering::Acquire),
                ) {
                    return (0, 48_000, false, false);
                }
                if self.writable && now.saturating_sub(self.last_hb_ms) >= 100 {
                    l.reader_heartbeat_ms.store(now, Ordering::Relaxed);
                    self.last_hb_ms = now;
                }

                let active = l.active.load(Ordering::Acquire) != 0;
                let prod_hb = l.producer_heartbeat_ms.load(Ordering::Acquire);
                let live = active && prod_hb > 0 && now.saturating_sub(prod_hb) < 2_500;
                let sr = l.sample_rate.load(Ordering::Acquire).clamp(8_000, 384_000);
                if !live {
                    return (0, sr, false, false);
                }

                let sid = l.session_id.load(Ordering::Acquire);
                let wf = l.write_frame.load(Ordering::Acquire);
                let mut reset = false;
                if sid != self.last_session || wf < self.read_frame {
                    self.last_session = sid;
                    self.read_frame = wf.saturating_sub(720);
                    reset = true;
                }
                let mut avail = wf.saturating_sub(self.read_frame) as usize;
                if avail > OBS_SHM_CAP_FRAMES - 128 {
                    // Ring overran: snap back to clean ~15 ms latency.
                    self.read_frame = wf.saturating_sub(720);
                    avail = wf.saturating_sub(self.read_frame) as usize;
                    reset = true;
                }
                let to_read = avail.min(capped_max);
                if to_read == 0 {
                    return (0, sr, true, reset);
                }
                out.reserve(to_read * 2);
                let mask = OBS_SHM_CAP_FRAMES - 1;
                for i in 0..to_read {
                    let idx = (self.read_frame.wrapping_add(i as u64) as usize & mask) * 2;
                    let sl = l.pcm[idx];
                    let sr_v = l.pcm[idx + 1];
                    out.push(if sl.is_finite() { sl } else { 0.0 });
                    out.push(if sr_v.is_finite() { sr_v } else { 0.0 });
                }
                self.read_frame = self.read_frame.wrapping_add(to_read as u64);
                (to_read, sr, true, reset)
            }
        }
    }

    impl Drop for ShmClient {
        fn drop(&mut self) {
            // SAFETY: Decrements `reader_count` while view is still mapped, then unmaps view before closing handle.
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

    /// Test-only helper to create a named SHM region for self-contained round-trip tests.
    #[cfg(test)]
    pub struct TestShmWriter {
        handle: HANDLE,
        view: MEMORY_MAPPED_VIEW_ADDRESS,
        layout: *mut ObsShmLayout,
    }

    #[cfg(test)]
    impl TestShmWriter {
        pub fn create(name: &str, sample_rate: u32) -> Option<Self> {
            use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
            use windows::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE};
            let size = std::mem::size_of::<ObsShmLayout>();
            let high = ((size as u64) >> 32) as u32;
            let low = (size as u64 & 0xFFFF_FFFF) as u32;
            let wide = to_wide(name);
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
                std::ptr::write_bytes(view.Value as *mut u8, 0, size);
                let layout = view.Value as *mut ObsShmLayout;
                (*layout).magic = OBS_SHM_MAGIC;
                (*layout).version = OBS_SHM_VERSION;
                (*layout).capacity_frames = OBS_SHM_CAP_FRAMES as u32;
                let l = &*layout;
                l.sample_rate.store(sample_rate, Ordering::Release);
                l.channels.store(2, Ordering::Release);
                l.session_id.store(1, Ordering::Release);
                l.producer_heartbeat_ms.store(epoch_ms(), Ordering::Release);
                l.active.store(1, Ordering::Release);
                Some(Self {
                    handle,
                    view,
                    layout,
                })
            }
        }

        pub fn push(&self, samples: &[(f32, f32)]) {
            unsafe {
                let l = &mut *self.layout;
                let mut w = l.write_frame.load(Ordering::Relaxed);
                let mask = OBS_SHM_CAP_FRAMES - 1;
                for &(sl, sr) in samples {
                    let slot = (w as usize & mask) * 2;
                    l.pcm[slot] = sl;
                    l.pcm[slot + 1] = sr;
                    w = w.wrapping_add(1);
                }
                l.producer_heartbeat_ms.store(epoch_ms(), Ordering::Relaxed);
                l.write_frame.store(w, Ordering::Release);
            }
        }
    }

    #[cfg(test)]
    impl Drop for TestShmWriter {
        fn drop(&mut self) {
            unsafe {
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
    pub struct ShmClient;
    impl ShmClient {
        pub fn open_default() -> Option<Self> {
            None
        }
        pub fn open_named(_name: &str) -> Option<Self> {
            None
        }
        pub fn poll_audio(
            &mut self,
            _out: &mut Vec<f32>,
            _max_frames: usize,
        ) -> (usize, u32, bool, bool) {
            (0, 48_000, false, false)
        }
    }
}

pub use win_imp::ShmClient;
#[cfg(all(test, windows))]
pub use win_imp::TestShmWriter;

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn shm_header_validator_rejects_malformed_metadata() {
        assert!(validate_shm_header(
            OBS_SHM_MAGIC,
            OBS_SHM_VERSION,
            OBS_SHM_CAP_FRAMES as u32,
            2
        ));
        assert!(!validate_shm_header(0xDEAD_BEEF, OBS_SHM_VERSION, OBS_SHM_CAP_FRAMES as u32, 2));
        assert!(!validate_shm_header(OBS_SHM_MAGIC, 99, OBS_SHM_CAP_FRAMES as u32, 2));
        assert!(!validate_shm_header(OBS_SHM_MAGIC, OBS_SHM_VERSION, 1024, 2));
        assert!(!validate_shm_header(OBS_SHM_MAGIC, OBS_SHM_VERSION, OBS_SHM_CAP_FRAMES as u32, 8));
        assert!(!validate_shm_header(OBS_SHM_MAGIC, OBS_SHM_VERSION, OBS_SHM_CAP_FRAMES as u32, 0));
    }
}
