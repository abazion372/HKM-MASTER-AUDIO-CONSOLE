//! Lock-free shared state between the audio render thread, the watchdog
//! thread, and the native console command surface.
//!
//! - Config: `arc_swap::ArcSwap<EngineConfig>` — the console swaps whole
//!   snapshots; the render thread loads a Guard ONCE per block (never per
//!   sample) and never mutates it. Zero locks on the audio path.
//! - Meters/telemetry: plain atomics (f32 bit-packed) + SPSC rings for the
//!   FFT waveforms. Written by the render thread, read by the watchdog and
//!   the `engine_get_meters` command.
//! - Adaptive targets: analyzer output → atomics → read per block by the
//!   master chain smoothers.

use super::params::{CallbackStats, EngineConfig, EngineStatus};
use arc_swap::ArcSwap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

pub const MAX_STRIPS: usize = 64;
pub const MAX_RAILS: usize = 32;
pub const MAX_BUSES: usize = 8;
pub const MAX_MUTE_GROUPS: usize = 4;
/// Maximum simultaneous capture feeds (mic/loopback/process-loopback/virtual-cable).
pub const MAX_FEEDS: usize = 16;
/// Waveform ring for FFT analysis (pre & post master), in stereo frames.
pub const ANALYSIS_FRAMES: usize = 4096;

/// Upper bounds (in microseconds) for the lock-free 32-bucket callback histogram.
const HIST_BUCKETS: usize = 32;
const HIST_EDGES_US: [u32; HIST_BUCKETS] = [
    25, 50, 75, 100, 150, 200, 250, 300, 400, 500, 600, 750, 900, 1_000, 1_250, 1_500, 2_000,
    2_500, 3_000, 4_000, 5_000, 6_000, 8_000, 10_000, 12_500, 15_000, 20_000, 30_000, 50_000,
    75_000, 100_000, u32::MAX,
];

/// Lock-free real-time callback timing & fault telemetry.
/// Written ONLY via relaxed atomics on the render thread — zero locks, zero heap allocs!
pub struct CallbackDiagnostics {
    pub total_callbacks: AtomicU64,
    pub total_frames: AtomicU64,
    pub deadline_misses: AtomicU64,
    pub graph_swaps: AtomicU64,
    pub panic_recoveries: AtomicU64,
    pub clip_samples: AtomicU64,
    pub last_exec_us: AtomicU32,
    pub peak_exec_us: AtomicU32,
    pub sum_exec_us: AtomicU64,
    pub last_deadline_us: AtomicU32,
    histogram: [AtomicU64; HIST_BUCKETS],
}

impl CallbackDiagnostics {
    pub fn new() -> Self {
        CallbackDiagnostics {
            total_callbacks: AtomicU64::new(0),
            total_frames: AtomicU64::new(0),
            deadline_misses: AtomicU64::new(0),
            graph_swaps: AtomicU64::new(0),
            panic_recoveries: AtomicU64::new(0),
            clip_samples: AtomicU64::new(0),
            last_exec_us: AtomicU32::new(0),
            peak_exec_us: AtomicU32::new(0),
            sum_exec_us: AtomicU64::new(0),
            last_deadline_us: AtomicU32::new(0),
            histogram: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// Record one completed render callback (wait-free, O(1), zero allocations).
    #[inline]
    pub fn record(&self, exec_us: u32, deadline_us: u32, frames: u64, clipped: u64) {
        self.total_callbacks.fetch_add(1, Ordering::Relaxed);
        self.total_frames.fetch_add(frames, Ordering::Relaxed);
        self.last_exec_us.store(exec_us, Ordering::Relaxed);
        self.last_deadline_us.store(deadline_us, Ordering::Relaxed);
        self.sum_exec_us.fetch_add(exec_us as u64, Ordering::Relaxed);
        if exec_us > deadline_us && deadline_us > 0 {
            self.deadline_misses.fetch_add(1, Ordering::Relaxed);
        }
        if clipped > 0 {
            self.clip_samples.fetch_add(clipped, Ordering::Relaxed);
        }
        // Atomic peak update (bounded CAS)
        let mut cur = self.peak_exec_us.load(Ordering::Relaxed);
        while exec_us > cur {
            match self.peak_exec_us.compare_exchange_weak(
                cur,
                exec_us,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(next) => cur = next,
            }
        }
        // Bucket classification (binary search over 32 static edges -> <= 5 comparisons)
        let idx = match HIST_EDGES_US.binary_search(&exec_us) {
            Ok(i) | Err(i) => i.min(HIST_BUCKETS - 1),
        };
        self.histogram[idx].fetch_add(1, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.total_callbacks.store(0, Ordering::Relaxed);
        self.total_frames.store(0, Ordering::Relaxed);
        self.deadline_misses.store(0, Ordering::Relaxed);
        self.graph_swaps.store(0, Ordering::Relaxed);
        self.panic_recoveries.store(0, Ordering::Relaxed);
        self.clip_samples.store(0, Ordering::Relaxed);
        self.last_exec_us.store(0, Ordering::Relaxed);
        self.peak_exec_us.store(0, Ordering::Relaxed);
        self.sum_exec_us.store(0, Ordering::Relaxed);
        self.last_deadline_us.store(0, Ordering::Relaxed);
        for b in &self.histogram {
            b.store(0, Ordering::Relaxed);
        }
    }

    /// Compute percentile snapshot on control/UI thread (never called on audio thread).
    pub fn snapshot(&self) -> CallbackStats {
        let total = self.total_callbacks.load(Ordering::Relaxed);
        let sum = self.sum_exec_us.load(Ordering::Relaxed);
        let peak = self.peak_exec_us.load(Ordering::Relaxed);
        let deadline = self.last_deadline_us.load(Ordering::Relaxed);
        let avg = sum.checked_div(total).unwrap_or(0) as u32;

        let mut counts = [0u64; HIST_BUCKETS];
        let mut hist_total = 0u64;
        for (i, b) in self.histogram.iter().enumerate() {
            let c = b.load(Ordering::Relaxed);
            counts[i] = c;
            hist_total += c;
        }
        let percentile = |pct: f64| -> u32 {
            if hist_total == 0 {
                return 0;
            }
            let target = ((hist_total as f64) * pct).ceil().max(1.0) as u64;
            let mut acc = 0u64;
            for (i, &c) in counts.iter().enumerate() {
                acc += c;
                if acc >= target {
                    let edge = HIST_EDGES_US[i];
                    return if edge == u32::MAX { peak } else { edge.min(peak.max(edge)) };
                }
            }
            peak
        };

        let cpu_load_pct = if deadline > 0 {
            ((avg as f32 / deadline as f32) * 100.0).clamp(0.0, 999.0)
        } else {
            0.0
        };

        CallbackStats {
            total_callbacks: total,
            total_frames: self.total_frames.load(Ordering::Relaxed),
            deadline_misses: self.deadline_misses.load(Ordering::Relaxed),
            graph_swaps: self.graph_swaps.load(Ordering::Relaxed),
            panic_recoveries: self.panic_recoveries.load(Ordering::Relaxed),
            clip_samples: self.clip_samples.load(Ordering::Relaxed),
            last_exec_us: self.last_exec_us.load(Ordering::Relaxed),
            avg_exec_us: avg,
            p50_exec_us: percentile(0.50).min(peak),
            p95_exec_us: percentile(0.95).min(peak),
            p99_exec_us: percentile(0.99).min(peak),
            max_exec_us: peak,
            deadline_us: deadline,
            cpu_load_pct,
            fault_latched: false,
        }
    }
}

impl Default for CallbackDiagnostics {
    fn default() -> Self {
        Self::new()
    }
}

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
    /// Live input pipeline latency (ms, f32 bit-packed) per strip — ring
    /// occupancy + device-side estimate, published by the render thread.
    /// 0.0 = ASIO-direct hardware input (0 ms engine-side) or unbound strip.
    pub latency_ms: [AtomicU32; MAX_STRIPS],
    /// Automatic input alignment (ADC) compensation delay (ms, f32 bit-packed)
    /// currently applied to this strip by `dsp.align.autoInputAlign` — the
    /// EMA-smoothed (max live input latency − own live input latency). Published
    /// by the render thread so the console UI can show "+AUTO x.xms" chips.
    pub align_ms: [AtomicU32; MAX_STRIPS],
    /// True while this strip's capture feed is parked waiting for its card's
    /// single HDAudio recording bus (Xonar DGX / C-Media class arbitration) —
    /// the UI shows a PARKED chip instead of a misleading 0.0 ms latency.
    pub parked: [AtomicBool; MAX_STRIPS],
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
            latency_ms: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(0.0))),
            align_ms: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(0.0))),
            parked: std::array::from_fn(|_| AtomicBool::new(false)),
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

/// Per-bus fast meters (4 stereo Mix Buses / Subgroups), published by the render thread.
pub struct BusMeters {
    pub rms_db: [AtomicU32; MAX_BUSES],
    pub peak_db: [AtomicU32; MAX_BUSES],
    pub comp_gr_db: [AtomicU32; MAX_BUSES],
    pub active: [AtomicBool; MAX_BUSES],
}

impl BusMeters {
    fn new() -> Self {
        BusMeters {
            rms_db: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(-96.0))),
            peak_db: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(-96.0))),
            comp_gr_db: std::array::from_fn(|_| AtomicU32::new(0)),
            active: std::array::from_fn(|_| AtomicBool::new(false)),
        }
    }
}

/// Everything the audio thread publishes for the watchdog / UI pollers.
pub struct SharedMeters {
    pub strips: StripMeters,
    pub buses: BusMeters,
    pub rails: RailMeters,
    /// Per-feed input pipeline latency (ms, f32 bit-packed): ring occupancy +
    /// device-side estimate, written by the render thread each pull. Index is the
    /// render-loop feed slot (mapped to strips via `hardware_input_id` bindings).
    pub feed_latency_ms: [AtomicU32; MAX_FEEDS],
    /// Automatic input alignment anchor (ms, f32 bit-packed): the EMA-smoothed
    /// maximum live input latency across bound strips that every faster input is
    /// delayed up to while `dsp.align.autoInputAlign` is enabled (0.0 when the
    /// setting is off or all inputs already report ~0 ms).
    pub align_anchor_ms: AtomicU32,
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
    // dedicated OBS / broadcast stream bus meters
    pub stream_rms_db: AtomicU32,
    pub stream_peak_db: AtomicU32,
    pub stream_gr_db: AtomicU32,
    // broadcast loudness telemetry (LUFS: momentary / short-term / integrated + rider gain dB)
    pub stream_lufs_m: AtomicU32,
    pub stream_lufs_s: AtomicU32,
    pub stream_lufs_i: AtomicU32,
    pub stream_rider_db: AtomicU32,
    // dedicated PFL / Cue monitor bus meters
    pub cue_rms_db: AtomicU32,
    pub cue_peak_db: AtomicU32,
    pub cue_active: AtomicBool,
    // I/O health
    pub underruns: AtomicU64,
    pub overruns: AtomicU64,
}

impl SharedMeters {
    pub fn new() -> Self {
        SharedMeters {
            strips: StripMeters::new(),
            buses: BusMeters::new(),
            rails: RailMeters::new(),
            feed_latency_ms: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(0.0))),
            align_anchor_ms: AtomicU32::new(f32_to_bits(0.0)),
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
            stream_rms_db: AtomicU32::new(f32_to_bits(-96.0)),
            stream_peak_db: AtomicU32::new(f32_to_bits(-96.0)),
            stream_gr_db: AtomicU32::new(0),
            stream_lufs_m: AtomicU32::new(f32_to_bits(-70.0)),
            stream_lufs_s: AtomicU32::new(f32_to_bits(-70.0)),
            stream_lufs_i: AtomicU32::new(f32_to_bits(-70.0)),
            stream_rider_db: AtomicU32::new(0),
            cue_rms_db: AtomicU32::new(f32_to_bits(-96.0)),
            cue_peak_db: AtomicU32::new(f32_to_bits(-96.0)),
            cue_active: AtomicBool::new(false),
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
    pub afs_freq_hz: [AtomicU32; super::afs::AFS_MAX_FILTERS],
    pub afs_cut_db: [AtomicU32; super::afs::AFS_MAX_FILTERS],
    pub afs_q: [AtomicU32; super::afs::AFS_MAX_FILTERS],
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
            afs_freq_hz: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(1000.0))),
            afs_cut_db: std::array::from_fn(|_| AtomicU32::new(0)),
            afs_q: std::array::from_fn(|_| AtomicU32::new(f32_to_bits(28.8))),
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
            afs_freq_hz: [1000.0; super::afs::AFS_MAX_FILTERS],
            afs_cut_db: [0.0; super::afs::AFS_MAX_FILTERS],
            afs_q: [28.8; super::afs::AFS_MAX_FILTERS],
            quality_attenuation_db: f(&self.quality_attenuation_db),
        };
        for i in 0..4 {
            t.notch_freq_hz[i] = f(&self.notch_freq_hz[i]);
            t.notch_cut_db[i] = f(&self.notch_cut_db[i]);
        }
        for i in 0..super::afs::AFS_MAX_FILTERS {
            t.afs_freq_hz[i] = f(&self.afs_freq_hz[i]);
            t.afs_cut_db[i] = f(&self.afs_cut_db[i]);
            t.afs_q[i] = f(&self.afs_q[i]);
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
    pub diagnostics: Arc<CallbackDiagnostics>,
    pub status: std::sync::Mutex<EngineStatus>,
    pub running: AtomicBool,
    /// Live sample rate of the active primary render device (capture threads
    /// watch this atomically and retune their ASRC automatically on output swaps!).
    pub target_engine_rate: AtomicU32,
    /// Target capture ring cushion (ms): 4 ms Exclusive, 8 ms IAudioClient3 WaveRT, 14 ms legacy Shared.
    pub capture_ring_target_ms: AtomicU32,
    /// Bumped by the watchdog/self-healer on every recovery (watchdog → UI event).
    pub recovery_count: AtomicU32,
    /// Latched fault gate (set on audio-thread panic unwind; holds silence until `rearm_fault()`).
    pub fault_latched: AtomicBool,
    /// Test-only one-shot panic fault injection trigger inside `EngineGraph::process_period_guarded`.
    #[cfg(test)]
    pub inject_fault_once: AtomicBool,
    /// Bumped on every config store; the render thread re-applies on change.
    pub config_generation: Arc<AtomicU64>,
}

impl ControlPlane {
    pub fn new() -> Self {
        ControlPlane {
            config: ArcSwap::from_pointee(EngineConfig::default()),
            meters: Arc::new(SharedMeters::new()),
            adaptive: Arc::new(AdaptiveState::new()),
            diagnostics: Arc::new(CallbackDiagnostics::new()),
            status: std::sync::Mutex::new(EngineStatus::default()),
            running: AtomicBool::new(false),
            target_engine_rate: AtomicU32::new(48_000),
            capture_ring_target_ms: AtomicU32::new(8),
            recovery_count: AtomicU32::new(0),
            fault_latched: AtomicBool::new(false),
            #[cfg(test)]
            inject_fault_once: AtomicBool::new(false),
            config_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn rearm_fault(&self) {
        self.fault_latched.store(false, Ordering::Release);
        self.set_status(|st| {
            st.fault_latched = false;
            if st
                .last_error
                .as_deref()
                .map(|m| m.contains("FAULT LATCHED"))
                .unwrap_or(false)
            {
                st.last_error = None;
            }
        });
    }

    pub fn store_config(&self, cfg: EngineConfig) {
        // Publish strip/zone IDs on the control thread so the real-time audio
        // render thread NEVER acquires a blocking Mutex during knob adjustments!
        {
            let mut ids = self
                .meters
                .strips
                .strip_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ids.clear();
            ids.extend(cfg.channels.iter().map(|c| c.id.clone()));
            self.meters
                .strips
                .count
                .store(cfg.channels.len() as u32, Ordering::Relaxed);
        }
        {
            let mut ids = self
                .meters
                .rails
                .zone_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ids.clear();
            ids.extend(cfg.zones.iter().map(|z| z.id.clone()));
            self.meters
                .rails
                .count
                .store(cfg.zones.len() as u32, Ordering::Relaxed);
        }
        self.config.store(Arc::new(cfg));
        self.config_generation.fetch_add(1, Ordering::Release);
    }

    pub fn load_config(&self) -> Arc<EngineConfig> {
        self.config.load_full()
    }

    pub fn set_status(&self, f: impl FnOnce(&mut EngineStatus)) {
        let mut guard = self.status.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard);
    }

    pub fn get_status(&self) -> EngineStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Default for ControlPlane {
    fn default() -> Self {
        Self::new()
    }
}
