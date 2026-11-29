//! Lock-free shared state between the audio render thread, the watchdog
//! thread, and the Tauri command surface.
//!
//! - Config: `arc_swap::ArcSwap<EngineConfig>` — the webview swaps whole
//!   snapshots; the render thread loads a Guard ONCE per block (never per
//!   sample) and never mutates it. Zero locks on the audio path.
//! - Meters/telemetry: plain atomics (f32 bit-packed) + SPSC rings for the
//!   FFT waveforms. Written by the render thread, read by the watchdog and
//!   the `engine_get_meters` command.
//! - Adaptive targets: analyzer output → atomics → read per block by the
//!   master chain smoothers.

use super::params::{EngineConfig, EngineStatus};
use arc_swap::ArcSwap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

pub const MAX_STRIPS: usize = 32;
pub const MAX_RAILS: usize = 24;
/// Waveform ring for FFT analysis (pre & post master), in stereo frames.
pub const ANALYSIS_FRAMES: usize = 4096;

#[inline]
fn f32_to_bits(v: f32) -> u32 {
    v.to_bits()
}
#[inline]
fn bits_to_f32(v: u32) -> f32 {
    f32::from_bits(v)
}

/// Per-strip fast meters, published by the render thread.
pub struct StripMeters {
    pub rms_db: [AtomicU32; MAX_STRIPS],
    pub peak_db: [AtomicU32; MAX_STRIPS],
    pub comp_gr_db: [AtomicU32; MAX_STRIPS],
    pub noise_floor_db: [AtomicU32; MAX_STRIPS],
    pub active: [AtomicBool; MAX_STRIPS],
    pub count: AtomicU32,
    pub strip_ids: std::sync::Mutex<Vec<String>>,
}

impl StripMeters {
    fn new() -> Self {
        StripMeters {
            rms_db: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(-96.0))),
            peak_db: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(-96.0))),
            comp_gr_db: std::array::from_fn(|_| AtomicU32::new(0)),
            noise_floor_db: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(-96.0))),
            active: std::array::from_fn(|_| AtomicBool::new(false)),
            count: AtomicU32::new(0),
            strip_ids: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub fn read_rms(&self, i: usize) -> f32 {
        bits_to_f32(self.rms_db[i].load(Ordering::Relaxed))
    }
    pub fn read_peak(&self, i: usize) -> f32 {
        bits_to_f32(self.peak_db[i].load(Ordering::Relaxed))
    }
}

/// Per-rail telemetry, published by the render thread.
pub struct RailMeters {
    pub rms_db: [AtomicU32; MAX_RAILS],
    pub peak_db: [AtomicU32; MAX_RAILS],
    pub limiter_db: [AtomicU32; MAX_RAILS],
    pub clipping: [AtomicBool; MAX_RAILS],
    pub count: AtomicU32,
    pub zone_ids: std::sync::Mutex<Vec<String>>,
}

impl RailMeters {
    fn new() -> Self {
        RailMeters {
            rms_db: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(-96.0))),
            peak_db: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(-96.0))),
            limiter_db: std::array::from_fn(|_| AtomicU32::new(0)),
            clipping: std::array::from_fn(|_| AtomicBool::new(false)),
            count: AtomicU32::new(0),
            zone_ids: std::sync::Mutex::new(Vec::new()),
        }
    }
}

/// Everything the audio thread publishes for the watchdog / UI pollers.
pub struct SharedMeters {
    pub strips: StripMeters,
    pub rails: RailMeters,
    // master fast meters
    pub pre_rms_db: AtomicU32,
    pub pre_peak_db: AtomicU32,
    pub post_rms_db: AtomicU32,
    pub post_peak_db: AtomicU32,
    pub post_l_rms_db: AtomicU32,
    pub post_l_peak_db: AtomicU32,
    pub post_r_rms_db: AtomicU32,
    pub post_r_peak_db: AtomicU32,
    pub master_gr_db: AtomicU32,
    pub limiter_gr_db: AtomicU32,
    // I/O health
    pub underruns: AtomicU64,
    pub overruns: AtomicU64,
}

impl SharedMeters {
    pub fn new() -> Self {
        SharedMeters {
            strips: StripMeters::new(),
            rails: RailMeters::new(),
            pre_rms_db: AtomicU32::new(f32_to_bits(-96.0)),
            pre_peak_db: AtomicU32::new(f32_to_bits(-96.0)),
            post_rms_db: AtomicU32::new(f32_to_bits(-96.0)),
            post_peak_db: AtomicU32::new(f32_to_bits(-96.0)),
            post_l_rms_db: AtomicU32::new(f32_to_bits(-96.0)),
            post_l_peak_db: AtomicU32::new(f32_to_bits(-96.0)),
            post_r_rms_db: AtomicU32::new(f32_to_bits(-96.0)),
            post_r_peak_db: AtomicU32::new(f32_to_bits(-96.0)),
            master_gr_db: AtomicU32::new(0),
            limiter_gr_db: AtomicU32::new(0),
            underruns: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
        }
    }
}

impl Default for SharedMeters {
    fn default() -> Self {
        Self::new()
    }
}

/// Analyzer-driven adaptive targets (watchdog writes, audio thread reads).
#[derive(Default)]
pub struct AdaptiveState {
    pub agc_gain: AtomicU32,
    pub gate_gain: AtomicU32,
    pub standby_gain: AtomicU32,
    pub de_ess_cut_db: AtomicU32,
    pub rumble_hz: AtomicU32,
    pub mud_cut_db: AtomicU32,
    pub notch_freq_hz: [AtomicU32; 4],
    pub notch_cut_db: [AtomicU32; 4],
    pub quality_attenuation_db: AtomicU32,
    /// Fail-open request (e.g. watchdog stalled) → gates released.
    pub fail_open: AtomicBool,
}

impl AdaptiveState {
    pub fn new() -> Self {
        AdaptiveState {
            agc_gain: AtomicU32::new(f32_to_bits(1.0)),
            gate_gain: AtomicU32::new(f32_to_bits(1.0)),
            standby_gain: AtomicU32::new(f32_to_bits(1.0)),
            de_ess_cut_db: AtomicU32::new(0),
            rumble_hz: AtomicU32::new(f32_to_bits(18.0)),
            mud_cut_db: AtomicU32::new(0),
            notch_freq_hz: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(1000.0))),
            notch_cut_db: std::array::from_fn(|_| AtomicU32::new(0)),
            quality_attenuation_db: AtomicU32::new(0),
            fail_open: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> super::master::AdaptiveTargets {
        let f = |a: &AtomicU32| bits_to_f32(a.load(Ordering::Relaxed));
        let mut t = super::master::AdaptiveTargets {
            agc_gain: f(&self.agc_gain),
            gate_gain: f(&self.gate_gain),
            standby_gain: f(&self.standby_gain),
            de_ess_cut_db: f(&self.de_ess_cut_db),
            rumble_hz: f(&self.rumble_hz),
            mud_cut_db: f(&self.mud_cut_db),
            notch_freq_hz: [0.0; 4],
            notch_cut_db: [0.0; 4],
            quality_attenuation_db: f(&self.quality_attenuation_db),
        };
        for i in 0..4 {
            t.notch_freq_hz[i] = f(&self.notch_freq_hz[i]);
            t.notch_cut_db[i] = f(&self.notch_cut_db[i]);
        }
        if self.fail_open.load(Ordering::Relaxed) {
            t.gate_gain = 1.0;
            t.standby_gain = 1.0;
        }
        t
    }
}

/// The whole shared runtime of one engine instance.
pub struct ControlPlane {
    pub config: ArcSwap<EngineConfig>,
    pub meters: Arc<SharedMeters>,
    pub adaptive: Arc<AdaptiveState>,
    pub status: std::sync::Mutex<EngineStatus>,
    pub running: AtomicBool,
    /// Bumped by the watchdog on every recovery (watchdog → UI event).
    pub recovery_count: AtomicU32,
    /// Bumped on every config store; the render thread re-applies on change.
    pub config_generation: Arc<AtomicU64>,
}

impl ControlPlane {
    pub fn new() -> Self {
        ControlPlane {
            config: ArcSwap::from_pointee(EngineConfig::default()),
            meters: Arc::new(SharedMeters::new()),
            adaptive: Arc::new(AdaptiveState::new()),
            status: std::sync::Mutex::new(EngineStatus::default()),
            running: AtomicBool::new(false),
            recovery_count: AtomicU32::new(0),
            config_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn store_config(&self, cfg: EngineConfig) {
        self.config.store(Arc::new(cfg));
        self.config_generation.fetch_add(1, Ordering::Release);
    }

    pub fn load_config(&self) -> Arc<EngineConfig> {
        self.config.load_full()
    }

    pub fn set_status(&self, f: impl FnOnce(&mut EngineStatus)) {
        let mut guard = self.status.lock().unwrap();
        f(&mut guard);
    }

    pub fn get_status(&self) -> EngineStatus {
        self.status.lock().unwrap().clone()
    }
}

impl Default for ControlPlane {
    fn default() -> Self {
        Self::new()
    }
}
