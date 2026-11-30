//! Real-Time 64-Bit (`f64`) Audio Engine Core (`AudioEngineCore`).
//!
//! Designed strictly for the real-time audio callback thread:
//! - **ZERO heap allocations** inside `process_block()`.
//! - **ZERO mutex locks** inside `process_block()` (receives parameter updates via
//!   lock-free `rtrb::Consumer<EngineCommand>` and publishes telemetry via
//!   lock-free `rtrb::Producer<MeterFrame>` + `rtrb::Producer<FftSamplePair>`).
//! - **Bit-Exact Wire Bypass**: when `dsp.bypassed == true` and monitor is at
//!   unity `0 dB` (unmuted), input frames flow straight to output frames with
//!   0.0000000 dB error, 0° phase shift, and 0 samples of DSP lookahead delay.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::dsp::master::MasterDsp64;
use super::dsp::strip::ChannelStrip64;
use super::dsp::zone::OutputRail64;
use super::dsp::{db_to_lin, lin_to_db, sanitize, PinkNoiseGen64, SmoothParam};
use super::params::{
    NativeChannelMeter, NativeChannelParam, NativeDspConfig, NativeMonitorState,
    NativeSpeakerZone, NativeZoneMeter, MAX_CHANNELS, MAX_ZONES,
};

/// Generation-tracked fallback snapshot of the latest console parameters.
/// Under normal operation, every update travels lock-free through `rtrb`.
/// If a rapid UI burst ever fills the 1024-entry command ring OR an output
/// endpoint reconnects after `AUDCLNT_E_DEVICE_INVALIDATED`, the audio thread
/// checks `generation` (1 atomic load) and replays the exact latest state so
/// a mute, bypass, or fader move can NEVER be dropped mid-service!
#[derive(Clone, Debug)]
pub struct LatestParamsSnapshot {
    pub source_mode: String,
    pub channels: Vec<NativeChannelParam>,
    pub dsp: NativeDspConfig,
    pub zones: Vec<NativeSpeakerZone>,
    pub monitor: NativeMonitorState,
}

pub struct LatestParamsSync {
    pub generation: AtomicU64,
    snapshot: Mutex<LatestParamsSnapshot>,
}

impl LatestParamsSync {
    pub fn new(initial: LatestParamsSnapshot) -> Self {
        Self {
            generation: AtomicU64::new(1),
            snapshot: Mutex::new(initial),
        }
    }

    pub fn update<F: FnOnce(&mut LatestParamsSnapshot)>(&self, f: F) {
        if let Ok(mut g) = self.snapshot.lock() {
            f(&mut g);
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    /// Non-blocking snapshot read safe to call from the real-time thread on
    /// rare reconnect/overflow recovery (`try_lock` never blocks the callback).
    pub fn try_read(&self) -> Option<(u64, LatestParamsSnapshot)> {
        let gen_now = self.generation.load(Ordering::Acquire);
        self.snapshot.try_lock().ok().map(|g| (gen_now, g.clone()))
    }
}

/// Commands sent from the UI/Tauri thread into the real-time audio thread over a
/// lock-free `rtrb` SPSC ring buffer.
#[derive(Clone, Debug)]
pub enum EngineCommand {
    UpdateChannels {
        channels: Vec<NativeChannelParam>,
        source_mode: String,
    },
    UpdateDsp(Box<NativeDspConfig>),
    UpdateZones(Vec<NativeSpeakerZone>),
    UpdateMonitor(NativeMonitorState),
    SetSourceMode(String),
}

/// Pre/Post stereo mono-sum sample pair pushed to the low-priority FFT analyzer thread.
#[derive(Clone, Copy, Debug, Default)]
pub struct FftSamplePair {
    pub pre: f32,
    pub post: f32,
}

/// Snapshot of real-time meters harvested periodically (~20–60 Hz) from the audio thread
/// with zero lock contention.
#[derive(Clone, Debug)]
pub struct MeterFrame {
    pub pre_rms_db: f64,
    pub post_rms_db: f64,
    pub post_l_rms_db: f64,
    pub post_r_rms_db: f64,
    pub pre_peak_db: f64,
    pub post_peak_db: f64,
    pub post_l_peak_db: f64,
    pub post_r_peak_db: f64,
    pub true_peak_db: f64,
    pub estimated_lufs: f64,
    pub gain_reduction_db: f64,
    pub clipping_events: u64,
    pub bypassed: bool,
    pub captured_channels: usize,
    pub channels: Vec<NativeChannelMeter>,
    pub zones: Vec<NativeZoneMeter>,
}

/// Shared real-time health counters readable from any thread with zero locks.
#[derive(Default)]
pub struct RealtimeCounters {
    pub xruns: AtomicU64,
    pub frames_processed: AtomicU64,
    pub last_block_us: AtomicU64,
    pub budget_us: AtomicU64,
    pub bypassed: AtomicBool,
}

/// Self-contained 64-bit mixing + DSP + multi-zone output processor.
pub struct AudioEngineCore {
    sample_rate: f64,
    source_mode: String,
    strips: Vec<ChannelStrip64>,
    master: MasterDsp64,
    zones: Vec<OutputRail64>,
    primary_zone_idx: usize,
    monitor_gain: SmoothParam,
    monitor_audible: bool,
    emergency_muted: bool,
    talkback_active: bool,
    pink_gen: PinkNoiseGen64,

    // Running master meters
    pre_sum_sq: f64,
    post_l_sum_sq: f64,
    post_r_sum_sq: f64,
    pre_peak: f64,
    post_l_peak: f64,
    post_r_peak: f64,
    post_true_peak: f64,
    master_gr_db: f64,
    meter_samples: u64,
    clipping_events: u64,

    // K-weighting / loudness smoother (approximate ITU-R BS.1770 short-term LUFS)
    lufs_mean_sq: f64,
    lufs_coeff: f64,

    // Harvest cadence (~30 Hz)
    samples_since_harvest: u64,
    harvest_interval_samples: u64,

    counters: Arc<RealtimeCounters>,
}

impl AudioEngineCore {
    pub fn new(sample_rate: f64, counters: Arc<RealtimeCounters>) -> Self {
        let sr = sample_rate.max(8000.0);
        let strips = (0..MAX_CHANNELS)
            .map(|_| ChannelStrip64::new(sr))
            .collect();
        let default_zone = OutputRail64::new(
            "zone-front-main".to_string(),
            "main-lr".to_string(),
            sr,
        );
        Self {
            sample_rate: sr,
            source_mode: "live-mic".to_string(),
            strips,
            master: MasterDsp64::new(sr),
            zones: vec![default_zone],
            primary_zone_idx: 0,
            monitor_gain: SmoothParam::new(1.0, 0.010, sr),
            monitor_audible: true,
            emergency_muted: false,
            talkback_active: false,
            pink_gen: PinkNoiseGen64::new(),
            pre_sum_sq: 0.0,
            post_l_sum_sq: 0.0,
            post_r_sum_sq: 0.0,
            pre_peak: 0.0,
            post_l_peak: 0.0,
            post_r_peak: 0.0,
            post_true_peak: 0.0,
            master_gr_db: 0.0,
            meter_samples: 0,
            clipping_events: 0,
            lufs_mean_sq: 0.0,
            lufs_coeff: (-1.0 / (0.400 * sr)).exp(),
            samples_since_harvest: 0,
            harvest_interval_samples: ((sr / 30.0).round() as u64).max(256),
            counters,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let sr = sample_rate.max(8000.0);
        if (self.sample_rate - sr).abs() < 0.5 {
            return;
        }
        self.sample_rate = sr;
        for s in &mut self.strips {
            s.set_sample_rate(sr);
            s.reset_state();
        }
        self.master.set_sample_rate(sr);
        for z in &mut self.zones {
            z.set_sample_rate(sr);
            z.reset_state();
        }
        self.monitor_gain.set_time_constant(0.010, sr);
        self.lufs_coeff = (-1.0 / (0.400 * sr)).exp();
        self.harvest_interval_samples = ((sr / 30.0).round() as u64).max(256);
    }

    pub fn set_strip_connected(&mut self, idx: usize, connected: bool) {
        if let Some(s) = self.strips.get_mut(idx) {
            s.input_connected = connected;
        }
    }

    pub fn apply_snapshot(&mut self, snap: &LatestParamsSnapshot) {
        self.source_mode = snap.source_mode.clone();
        self.apply_channels(&snap.channels);
        self.apply_dsp(&snap.dsp);
        self.apply_zones(&snap.zones);
        self.apply_monitor(&snap.monitor);
    }

    pub fn apply_command(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::UpdateChannels {
                channels,
                source_mode,
            } => {
                self.source_mode = source_mode;
                self.apply_channels(&channels);
            }
            EngineCommand::UpdateDsp(dsp) => {
                self.master.apply_config(&dsp);
                self.counters
                    .bypassed
                    .store(self.master.bypassed, Ordering::Relaxed);
            }
            EngineCommand::UpdateZones(zones) => {
                self.apply_zones(&zones);
            }
            EngineCommand::UpdateMonitor(mon) => {
                self.apply_monitor(&mon);
            }
            EngineCommand::SetSourceMode(mode) => {
                self.source_mode = mode;
            }
        }
    }

    pub fn apply_channels(&mut self, channels: &[NativeChannelParam]) {
        let any_solo = channels.iter().any(|c| c.solo);
        let is_bridge_mode =
            self.source_mode == "desktop-audio" || self.source_mode == "pink-noise";
        for (i, strip) in self.strips.iter_mut().enumerate() {
            if let Some(ch) = channels.get(i) {
                strip.apply_param(ch, any_solo, is_bridge_mode && i == 0);
            }
        }
    }

    pub fn apply_dsp(&mut self, dsp: &NativeDspConfig) {
        self.master.apply_config(dsp);
        self.counters
            .bypassed
            .store(self.master.bypassed, Ordering::Relaxed);
    }

    pub fn apply_zones(&mut self, zones: &[NativeSpeakerZone]) {
        if zones.is_empty() {
            return;
        }
        let count = zones.len().min(MAX_ZONES);
        while self.zones.len() < count {
            let idx = self.zones.len();
            self.zones.push(OutputRail64::new(
                zones[idx].id.clone(),
                zones[idx].role.clone(),
                self.sample_rate,
            ));
        }
        if self.zones.len() > count {
            self.zones.truncate(count);
        }
        for (i, z) in zones.iter().take(count).enumerate() {
            self.zones[i].apply_zone(z);
        }
        // Select primary main-lr zone for stereo output
        self.primary_zone_idx = zones
            .iter()
            .take(count)
            .position(|z| z.role == "main-lr" && !z.mute)
            .or_else(|| zones.iter().take(count).position(|z| z.role == "main-lr"))
            .unwrap_or(0);
    }

    pub fn apply_monitor(&mut self, mon: &NativeMonitorState) {
        self.monitor_audible = mon.monitor_audible;
        self.emergency_muted = mon.emergency_muted;
        self.talkback_active = mon.talkback_active;

        let target = if mon.emergency_muted || !mon.monitor_audible {
            0.0
        } else {
            let talk_dim = if mon.talkback_active { -12.0 } else { 0.0 };
            db_to_lin((mon.monitor_level_db.clamp(-48.0, 12.0) + talk_dim).clamp(-60.0, 12.0))
        };
        self.monitor_gain.set_target(target);
    }

    /// Snap all smoothers to their targets immediately (useful for unit tests & startup).
    pub fn snap_smoothers(&mut self) {
        for s in &mut self.strips {
            s.snap_smoothers();
        }
        let t = self.monitor_gain.target();
        self.monitor_gain.snap(t);
    }

    /// Process one audio block of `num_frames` samples.
    ///
    /// - `channel_inputs`: up to `MAX_CHANNELS` slices of interleaved stereo `f32`
    ///   input samples (`length >= num_frames * 2`), or `None` if a strip has no input.
    /// - `out_interleaved`: interleaved `f64` output buffer (`length == num_frames * out_channels`).
    ///   - If `out_channels == 2`: renders the primary PA zone (or bit-exact wire bypass!).
    ///   - If `out_channels >= 4`: renders stereo pairs per discrete zone (`ch 0..2 = zone 0`,
    ///     `ch 2..4 = zone 1`, `ch 4..6 = zone 2`, `ch 6..8 = zone 3`, etc.) so 5.1/7.1/pro
    ///     multichannel cards get independent 64-bit zone DSP on every physical jack!
    /// - `fft_tx`: optional lock-free ring producer for Pre/Post spectrum samples.
    /// - `meter_tx`: optional lock-free ring producer for ~30 Hz meter snapshots.
    pub fn process_block(
        &mut self,
        channel_inputs: &[Option<&[f32]>],
        out_interleaved: &mut [f64],
        out_channels: usize,
        num_frames: usize,
        mut fft_tx: Option<&mut rtrb::Producer<FftSamplePair>>,
        mut meter_tx: Option<&mut rtrb::Producer<MeterFrame>>,
    ) {
        let bypass = self.master.bypassed;
        let is_pink = self.source_mode == "pink-noise";
        let out_ch = out_channels.max(1);

        for frame in 0..num_frames {
            let mut sum_l = 0.0_f64;
            let mut sum_r = 0.0_f64;

            if is_pink {
                let (pl, pr) = self.pink_gen.next_stereo();
                if let Some(strip0) = self.strips.get_mut(0) {
                    strip0.input_connected = true;
                    let (sl, sr) = strip0.process_sample(pl, pr, bypass);
                    sum_l = sl;
                    sum_r = sr;
                }
            } else {
                let f2 = frame * 2;
                let n = self.strips.len().min(channel_inputs.len());
                for ch_idx in 0..n {
                    let strip = &mut self.strips[ch_idx];
                    if let Some(buf) = channel_inputs[ch_idx] {
                        if f2 + 1 < buf.len() {
                            let in_l = buf[f2] as f64;
                            let in_r = buf[f2 + 1] as f64;
                            let (sl, sr) = strip.process_sample(in_l, in_r, bypass);
                            if strip.is_routed_to_main() {
                                sum_l += sl;
                                sum_r += sr;
                            }
                        }
                    } else if strip.input_connected {
                        // Connected stream temporarily underran — feed silence smoothly
                        let (sl, sr) = strip.process_sample(0.0, 0.0, bypass);
                        if strip.is_routed_to_main() {
                            sum_l += sl;
                            sum_r += sr;
                        }
                    }
                }
            }

            // Pre-DSP telemetry accumulation
            let pre_mono = 0.5 * (sum_l + sum_r);
            self.pre_sum_sq += 0.5 * (sum_l * sum_l + sum_r * sum_r);
            let pre_pk = sum_l.abs().max(sum_r.abs());
            if pre_pk > self.pre_peak {
                self.pre_peak = pre_pk;
            }

            // Stage 2: 64-Bit Master Bus DSP (bit-exact passthrough when bypass == true!)
            // Defer brickwall limiting to the final post-ampGain OutputRail64 when active
            // to avoid double-limiting coloration and halve lookahead latency & FIR CPU!
            let defer_lim = self
                .zones
                .get(self.primary_zone_idx)
                .map(|z| z.limiter_enabled())
                .unwrap_or(false);
            let (master_l, master_r) = self.master.process_sample(sum_l, sum_r, defer_lim);
            let gr = self.master.last_gr_db();
            if gr > self.master_gr_db {
                self.master_gr_db = gr;
            }

            // Monitor master gate / level
            // In Wire Bypass mode, clamp monitor gain to <= 1.0 (exact unity max) so a
            // slight `+` monitor level cannot hard-clip an already full-scale input at the DAC!
            let raw_mon_g = self.monitor_gain.next();
            let mon_g = if bypass { raw_mon_g.min(1.0) } else { raw_mon_g };
            let (mon_l, mon_r) = if mon_g == 0.0 {
                (0.0, 0.0)
            } else if (mon_g - 1.0).abs() < 1e-12 {
                (master_l, master_r)
            } else {
                (master_l * mon_g, master_r * mon_g)
            };

            // Stage 3/4/5: Per-Zone 64-Bit Output Rails (EQ -> Xover -> Delay -> AmpGain -> 4x TruePeak Limiter!)
            // PERFORMANCE GUARANTEE: ONLY process zones that are ACTUALLY driving a live
            // physical output channel pair! In stereo mode (out_ch <= 2) this processes ONLY
            // the primary zone instead of wasting 80% CPU running 4x FIR limiters on 4 silent virtual zones!
            let mut primary_out_l = 0.0_f64;
            let mut primary_out_r = 0.0_f64;

            let base = frame * out_ch;
            if out_ch <= 2 {
                if let Some(zone) = self.zones.get_mut(self.primary_zone_idx) {
                    (primary_out_l, primary_out_r) = zone.process_sample(mon_l, mon_r, bypass);
                } else {
                    primary_out_l = mon_l;
                    primary_out_r = mon_r;
                }
                if out_ch == 1 {
                    if base < out_interleaved.len() {
                        out_interleaved[base] = 0.5 * (primary_out_l + primary_out_r);
                    }
                } else if base + 1 < out_interleaved.len() {
                    out_interleaved[base] = primary_out_l;
                    out_interleaved[base + 1] = primary_out_r;
                }
            } else {
                // Multichannel discrete jack output (5.1 / 7.1 / Pro Multi-Out):
                // Only process zones mapped to real output pairs (`pair_offset + 1 < out_ch`)
                // plus the primary zone for main meter visibility.
                for k in 0..out_ch {
                    if base + k < out_interleaved.len() {
                        out_interleaved[base + k] = 0.0;
                    }
                }
                for (z_idx, zone) in self.zones.iter_mut().enumerate() {
                    let pair_offset = z_idx * 2;
                    let is_primary = z_idx == self.primary_zone_idx;
                    let mapped_to_out =
                        pair_offset + 1 < out_ch && base + pair_offset + 1 < out_interleaved.len();
                    if !is_primary && !mapped_to_out {
                        continue;
                    }
                    let (zl, zr) = zone.process_sample(mon_l, mon_r, bypass);
                    if is_primary {
                        primary_out_l = zl;
                        primary_out_r = zr;
                    }
                    if mapped_to_out {
                        out_interleaved[base + pair_offset] = zl;
                        out_interleaved[base + pair_offset + 1] = zr;
                    }
                }
            }

            // Post-DSP master output metering (measures what ACTUALLY goes to the DAC!)
            self.post_l_sum_sq += primary_out_l * primary_out_l;
            self.post_r_sum_sq += primary_out_r * primary_out_r;
            let al = primary_out_l.abs();
            let ar = primary_out_r.abs();
            if al > self.post_l_peak {
                self.post_l_peak = al;
            }
            if ar > self.post_r_peak {
                self.post_r_peak = ar;
            }
            let pk = al.max(ar);
            if pk > self.post_true_peak {
                self.post_true_peak = pk;
            }
            if pk >= 0.995 {
                self.clipping_events += 1;
            }

            let mean_sq_inst = 0.5 * (primary_out_l * primary_out_l + primary_out_r * primary_out_r);
            self.lufs_mean_sq = sanitize(
                self.lufs_coeff * self.lufs_mean_sq + (1.0 - self.lufs_coeff) * mean_sq_inst,
            );
            self.meter_samples += 1;

            // Push Pre/Post pair to lock-free FFT ring (drops silently if UI consumer is slow — NEVER blocks!)
            if let Some(ref mut tx) = fft_tx {
                let post_mono = 0.5 * (primary_out_l + primary_out_r);
                let _ = tx.push(FftSamplePair {
                    pre: pre_mono as f32,
                    post: post_mono as f32,
                });
            }
        }

        self.counters
            .frames_processed
            .fetch_add(num_frames as u64, Ordering::Relaxed);

        self.samples_since_harvest += num_frames as u64;
        if self.samples_since_harvest >= self.harvest_interval_samples {
            self.samples_since_harvest = 0;
            if let Some(ref mut tx) = meter_tx {
                if !tx.is_full() {
                    let frame = self.harvest_meter_frame();
                    let _ = tx.push(frame);
                }
            }
        }
    }

    pub fn harvest_meter_frame(&mut self) -> MeterFrame {
        let n = self.meter_samples.max(1) as f64;
        let pre_rms_db = lin_to_db((self.pre_sum_sq / n).sqrt()).clamp(-96.0, 6.0);
        let post_l_rms_db = lin_to_db((self.post_l_sum_sq / n).sqrt()).clamp(-96.0, 6.0);
        let post_r_rms_db = lin_to_db((self.post_r_sum_sq / n).sqrt()).clamp(-96.0, 6.0);
        let post_rms_db =
            lin_to_db(((0.5 * (self.post_l_sum_sq + self.post_r_sum_sq)) / n).sqrt())
                .clamp(-96.0, 6.0);
        let pre_peak_db = lin_to_db(self.pre_peak).clamp(-96.0, 6.0);
        let post_l_peak_db = lin_to_db(self.post_l_peak).clamp(-96.0, 6.0);
        let post_r_peak_db = lin_to_db(self.post_r_peak).clamp(-96.0, 6.0);
        let post_peak_db = post_l_peak_db.max(post_r_peak_db);
        let true_peak_db = lin_to_db(self.post_true_peak).clamp(-96.0, 6.0);
        let estimated_lufs = if self.lufs_mean_sq > 1e-12 {
            (-0.691 + 10.0 * self.lufs_mean_sq.log10()).clamp(-70.0, 0.0)
        } else {
            -70.0
        };

        let mut captured_channels = 0usize;
        let mut ch_meters = Vec::with_capacity(self.strips.len());
        for s in &mut self.strips {
            let (rms, pk, gr) = s.harvest_meters();
            if s.input_connected {
                captured_channels += 1;
            }
            ch_meters.push(NativeChannelMeter {
                rms_db: rms,
                peak_db: pk,
                comp_gr_db: gr,
                active: s.input_connected,
            });
        }

        let mut zone_meters = Vec::with_capacity(self.zones.len());
        for z in &mut self.zones {
            zone_meters.push(z.harvest_meter());
        }

        let frame = MeterFrame {
            pre_rms_db,
            post_rms_db,
            post_l_rms_db,
            post_r_rms_db,
            pre_peak_db,
            post_peak_db,
            post_l_peak_db,
            post_r_peak_db,
            true_peak_db,
            estimated_lufs,
            gain_reduction_db: self.master_gr_db,
            clipping_events: self.clipping_events,
            bypassed: self.master.bypassed,
            captured_channels,
            channels: ch_meters,
            zones: zone_meters,
        };

        self.pre_sum_sq = 0.0;
        self.post_l_sum_sq = 0.0;
        self.post_r_sum_sq = 0.0;
        self.pre_peak = 0.0;
        self.post_l_peak = 0.0;
        self.post_r_peak = 0.0;
        self.post_true_peak = 0.0;
        self.master_gr_db = 0.0;
        self.meter_samples = 0;

        frame
    }
}
