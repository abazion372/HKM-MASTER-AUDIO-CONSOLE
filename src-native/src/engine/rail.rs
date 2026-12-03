//! Output rail — per-zone Stage 4 (20-band 64-bit SVF EQ) → Stage 5 (phase-coherent
//! LR24/LR12 crossover) → Stage 6 (zero-off-by-one Delay → Per-Sample Amp Gain
//! → Mastering 4× Oversampled True-Peak Limiter) + live decaying telemetry.
//!
//! Critical audio-quality invariants enforced here:
//! 1. **`amp_gain` runs STRICTLY BEFORE `TruePeakLimiter`**: boosting zone gain
//!    (+1 dB to +12 dB) NEVER hard-clips the DAC!
//! 2. **Protection-Preserving Creative Bypass**: when global `dsp_bypassed == true`,
//!    only creative voicing stages (20-band EQ, FIR room voicing) crossfade cleanly while
//!    protective HPF/LPF, phase alignment, crossovers, time-align delay, mute/standby silence,
//!    and True-Peak Limiter stay in path.
//! 3. **Zero-Phase-Shift Crossover Bypass**: disabling HPF or LPF genuinely bypasses
//!    the filter stages instead of leaving 1000 Hz Allpass phase shifters in path!

use super::dsp::*;
use super::fir::PartitionedFirConvolver;
use super::params::{ActiveCrossoverConfig, SpeakerZone};

const GAIN_TAU: f32 = 0.015;
const BYPASS_TAU: f32 = 0.012;
const BUTTERWORTH_Q_DB: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Heap-boxed per-rail 3-Way LR24 Crossover & 3-Mode Deep SuperBass (strictly isolated to one OutputRail).
struct RailThreeWayCrossover {
    active: bool,
    was_bypassed: bool,
    sub_lp1: SmoothBiquad,
    sub_lp2: SmoothBiquad,
    sub_ap: SmoothBiquad,
    sub_hpf: SmoothBiquad,
    sub_hpf2: SmoothBiquad,
    super_bass: SmoothBiquad,
    sb_mode: u8,
    sb_enabled: bool,
    sb_boost_lin: Smoother,
    sb_prev_l: f64,
    sb_prev_r: f64,
    sb_dc_l: f64,
    sb_dc_r: f64,
    sub_gain: Smoother,
    sub_delay: DelayLine,
    mid_hp1: SmoothBiquad,
    mid_hp2: SmoothBiquad,
    mid_lp1: SmoothBiquad,
    mid_lp2: SmoothBiquad,
    mid_gain: Smoother,
    mid_delay: DelayLine,
    high_hp1: SmoothBiquad,
    high_hp2: SmoothBiquad,
    high_gain: Smoother,
    high_delay: DelayLine,
    bypass_gain: Smoother,
    sub_buf: Vec<(f32, f32)>,
    mid_buf: Vec<(f32, f32)>,
    high_buf: Vec<(f32, f32)>,
}

impl RailThreeWayCrossover {
    fn new(fs: f32) -> Self {
        let mk = |kind, f, q, g, q_db| SmoothBiquad::new(kind, fs, f, q, g, q_db);
        let mut sub_hpf = mk(BiquadKind::Highpass, 28.0, BUTTERWORTH_Q_DB, 0.0, false);
        sub_hpf.snap_bypassed(true);
        let mut sub_hpf2 = mk(BiquadKind::Highpass, 28.0, BUTTERWORTH_Q_DB, 0.0, false);
        sub_hpf2.snap_bypassed(true);
        RailThreeWayCrossover {
            active: false,
            was_bypassed: true,
            sub_lp1: mk(BiquadKind::Lowpass, 85.0, BUTTERWORTH_Q_DB, 0.0, false),
            sub_lp2: mk(BiquadKind::Lowpass, 85.0, BUTTERWORTH_Q_DB, 0.0, false),
            sub_ap: mk(BiquadKind::Allpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, false),
            sub_hpf,
            sub_hpf2,
            super_bass: mk(BiquadKind::Peaking, 62.0, 2.1, 0.0, false),
            sb_mode: 0,
            sb_enabled: false,
            sb_boost_lin: Smoother::new(0.0, GAIN_TAU),
            sb_prev_l: 0.0,
            sb_prev_r: 0.0,
            sb_dc_l: 0.0,
            sb_dc_r: 0.0,
            sub_gain: Smoother::new(0.0, GAIN_TAU),
            sub_delay: DelayLine::new(fs, 0.2),
            mid_hp1: mk(BiquadKind::Highpass, 85.0, BUTTERWORTH_Q_DB, 0.0, false),
            mid_hp2: mk(BiquadKind::Highpass, 85.0, BUTTERWORTH_Q_DB, 0.0, false),
            mid_lp1: mk(BiquadKind::Lowpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, false),
            mid_lp2: mk(BiquadKind::Lowpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, false),
            mid_gain: Smoother::new(0.0, GAIN_TAU),
            mid_delay: DelayLine::new(fs, 0.2),
            high_hp1: mk(BiquadKind::Highpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, false),
            high_hp2: mk(BiquadKind::Highpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, false),
            high_gain: Smoother::new(0.0, GAIN_TAU),
            high_delay: DelayLine::new(fs, 0.2),
            bypass_gain: Smoother::new(1.0, GAIN_TAU),
            sub_buf: Vec::with_capacity(256),
            mid_buf: Vec::with_capacity(256),
            high_buf: Vec::with_capacity(256),
        }
    }

    fn reset(&mut self) {
        self.sub_lp1.reset_and_snap();
        self.sub_lp2.reset_and_snap();
        self.sub_ap.reset_and_snap();
        self.sub_hpf.reset_and_snap();
        self.sub_hpf2.reset_and_snap();
        self.super_bass.reset_and_snap();
        self.sb_prev_l = 0.0;
        self.sb_prev_r = 0.0;
        self.sb_dc_l = 0.0;
        self.sb_dc_r = 0.0;
        self.sub_delay.reset();
        self.mid_hp1.reset_and_snap();
        self.mid_hp2.reset_and_snap();
        self.mid_lp1.reset_and_snap();
        self.mid_lp2.reset_and_snap();
        self.mid_delay.reset();
        self.high_hp1.reset_and_snap();
        self.high_hp2.reset_and_snap();
        self.high_delay.reset();
    }

    fn apply(&mut self, x: &ActiveCrossoverConfig) {
        let nyq = (nominal_fs() * 0.45).max(4000.0);
        self.active = x.enabled;
        let sub_to_mid = x.sub_to_mid_hz.clamp(40.0, (nyq as f64) * 0.4) as f32;
        let mid_to_high = x
            .mid_to_high_hz
            .clamp((sub_to_mid + 200.0) as f64, nyq as f64) as f32;
        self.sub_lp1.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.sub_lp2.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.sub_ap.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.mid_hp1.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.mid_hp2.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.mid_lp1.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.mid_lp2.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.high_hp1.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.high_hp2.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);

        let sb = x.super_bass.unwrap_or_default();
        self.sb_mode = sb.mode.min(2);
        self.sb_enabled = sb.enabled;
        let (sb_kind, sb_f, sb_q, sb_gain_scale) = match self.sb_mode {
            0 => (BiquadKind::Peaking, 62.0f32, 2.1f32, 1.0f32),
            1 => (BiquadKind::Lowshelf, 46.0f32, 0.85f32, 0.85f32),
            _ => (BiquadKind::Peaking, 40.0f32, 1.35f32, 1.0f32),
        };
        let sb_gain = if sb.enabled {
            (sb.boost_db.clamp(-12.0, 12.0) as f32) * sb_gain_scale
        } else {
            0.0
        };
        self.super_bass.set_kind(sb_kind, false);
        self.super_bass.set(sb_f, sb_q, sb_gain, GAIN_TAU);
        let harm_amt = if sb.enabled && self.sb_mode == 1 && sb.boost_db > 0.2 {
            (sb.boost_db.clamp(0.0, 12.0) / 12.0) as f32
        } else {
            0.0
        };
        self.sb_boost_lin.set_target(harm_amt);

        // 24 dB/oct LR24 infrasonic protection protects drivers when boosting sub-bass!
        let infra_on = sb.enabled && sb.sub_infrasound_hpf_hz > 15.0;
        self.sub_hpf.set_bypassed(!infra_on);
        self.sub_hpf2.set_bypassed(!infra_on);
        if infra_on {
            let infra = sb.sub_infrasound_hpf_hz.clamp(16.0, 80.0) as f32;
            self.sub_hpf.set(infra, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
            self.sub_hpf2.set(infra, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        }

        let any_solo = x.sub.solo || x.mid.solo || x.high.solo;
        let band_gain = |b: &super::params::CrossoverBandConfig| -> f32 {
            let muted = b.mute || (any_solo && !b.solo);
            let g = if muted {
                0.0
            } else {
                db_to_gain_f32(b.gain_db.clamp(-36.0, 12.0) as f32)
            };
            g * if b.polarity_inverted { -1.0 } else { 1.0 }
        };
        self.sub_gain
            .set_target(if self.active { band_gain(&x.sub) } else { 0.0 });
        self.mid_gain
            .set_target(if self.active { band_gain(&x.mid) } else { 0.0 });
        self.high_gain
            .set_target(if self.active { band_gain(&x.high) } else { 0.0 });
        self.bypass_gain
            .set_target(if self.active { 0.0 } else { 1.0 });
        self.sub_delay
            .set_delay_sec((x.sub.delay_ms / 1000.0).clamp(0.0, 0.2) as f32, 0.025);
        self.mid_delay
            .set_delay_sec((x.mid.delay_ms / 1000.0).clamp(0.0, 0.2) as f32, 0.025);
        self.high_delay
            .set_delay_sec((x.high.delay_ms / 1000.0).clamp(0.0, 0.2) as f32, 0.025);
    }

    fn max_active_delay_sec(&self) -> f64 {
        self.sub_delay
            .max_active_delay_sec()
            .max(self.mid_delay.max_active_delay_sec())
            .max(self.high_delay.max_active_delay_sec())
    }

    #[inline]
    fn bass_subharmonic_shape(x: f64) -> f64 {
        // Gentle even+odd psychoacoustic bass warmth without harsh odd-order buzz
        let t = (x * 1.15).tanh();
        t + 0.14 * (x * x) / (1.0 + x * x)
    }

    #[inline]
    fn soft_sub_cushion(x: f32) -> f32 {
        let ax = x.abs();
        if ax <= 0.90 {
            x
        } else {
            let headroom = 0.08_f32;
            let over = (ax - 0.90) / headroom;
            (0.90 + headroom * over.tanh()).copysign(x)
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)], fs: f64) {
        let run = self.active
            || !self.bypass_gain.is_settled()
            || self.bypass_gain.value_f64() < 0.999;
        if !run {
            self.was_bypassed = true;
            return;
        }
        // Flush stale filter integrators cleanly when waking from bypassed sleep!
        if self.was_bypassed && self.active {
            self.was_bypassed = false;
            self.reset();
        }
        self.sub_buf.clear();
        self.sub_buf.extend_from_slice(block);
        self.sub_lp1.process_block(&mut self.sub_buf);
        self.sub_lp2.process_block(&mut self.sub_buf);
        self.sub_ap.process_block(&mut self.sub_buf);
        self.sub_hpf.process_block(&mut self.sub_buf);
        self.sub_hpf2.process_block(&mut self.sub_buf);
        self.super_bass.process_block(&mut self.sub_buf);

        let a_harm = self.sb_boost_lin.sample_alpha(fs);
        if self.sb_enabled || !self.sb_boost_lin.is_settled() {
            let dc_c = (-1.0 / (0.018 * fs.max(8000.0))).exp();
            for (sl, sr) in self.sub_buf.iter_mut() {
                let harm = self.sb_boost_lin.next_sample(a_harm);
                if harm > 1e-4 {
                    let xl = *sl as f64;
                    let xr = *sr as f64;
                    let mid_l = 0.5 * (self.sb_prev_l + xl);
                    let mid_r = 0.5 * (self.sb_prev_r + xr);
                    self.sb_prev_l = xl;
                    self.sb_prev_r = xr;
                    let gen_l = 0.5 * (Self::bass_subharmonic_shape(mid_l) + Self::bass_subharmonic_shape(xl)) - xl;
                    let gen_r = 0.5 * (Self::bass_subharmonic_shape(mid_r) + Self::bass_subharmonic_shape(xr)) - xr;
                    self.sb_dc_l = dc_c * self.sb_dc_l + (1.0 - dc_c) * gen_l;
                    self.sb_dc_r = dc_c * self.sb_dc_r + (1.0 - dc_c) * gen_r;
                    let warm = 0.24 * harm;
                    *sl = Self::soft_sub_cushion((xl + (gen_l - self.sb_dc_l) * warm) as f32);
                    *sr = Self::soft_sub_cushion((xr + (gen_r - self.sb_dc_r) * warm) as f32);
                }
                // No cushion when the SuperBass boost is idle: an undriven sub band
                // must stay bit-transparent (the old path compressed it from 0.80 up).
            }
        }
        self.sub_delay.process_block(&mut self.sub_buf);

        self.mid_buf.clear();
        self.mid_buf.extend_from_slice(block);
        self.mid_hp1.process_block(&mut self.mid_buf);
        self.mid_hp2.process_block(&mut self.mid_buf);
        self.mid_lp1.process_block(&mut self.mid_buf);
        self.mid_lp2.process_block(&mut self.mid_buf);
        self.mid_delay.process_block(&mut self.mid_buf);

        self.high_buf.clear();
        self.high_buf.extend_from_slice(block);
        self.high_hp1.process_block(&mut self.high_buf);
        self.high_hp2.process_block(&mut self.high_buf);
        self.high_delay.process_block(&mut self.high_buf);

        let a_bp = self.bypass_gain.sample_alpha(fs);
        let a_s = self.sub_gain.sample_alpha(fs);
        let a_m = self.mid_gain.sample_alpha(fs);
        let a_h = self.high_gain.sample_alpha(fs);
        for (i, dst) in block.iter_mut().enumerate() {
            let bp = self.bypass_gain.next_sample(a_bp) as f32;
            let gs = self.sub_gain.next_sample(a_s) as f32;
            let gm = self.mid_gain.next_sample(a_m) as f32;
            let gh = self.high_gain.next_sample(a_h) as f32;
            let (wl, wr) = *dst;
            *dst = (
                wl * bp + self.sub_buf[i].0 * gs + self.mid_buf[i].0 * gm + self.high_buf[i].0 * gh,
                wr * bp + self.sub_buf[i].1 * gs + self.mid_buf[i].1 * gm + self.high_buf[i].1 * gh,
            );
        }
    }
}

pub const OUTPUT_EQ_20_FREQUENCIES: [f32; 20] = [
    31.0, 50.0, 80.0, 125.0, 180.0, 250.0, 350.0, 500.0, 700.0, 1000.0, 1400.0, 2000.0, 2800.0,
    4000.0, 5600.0, 8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

struct RailDspProcessor {
    enabled: bool,
    engage: Smoother,
    input_trim: Smoother,
    gate_enabled: bool,
    gate_thresh_db: f64,
    gate_range_lin: f64,
    gate_env_sq: f64,
    gate_gain: Smoother,
    comp: Compressor,
    comp_makeup: Smoother,
    width: WidthMatrix,
    clarity: Option<Box<super::clarity::ClarityKitchen>>,
    dry: Vec<(f32, f32)>,
}

impl RailDspProcessor {
    fn new(fs: f32) -> Self {
        let mut comp = Compressor::new_with_sidechain_hpf(fs, Some(80.0));
        comp.set_auto_makeup(false);
        RailDspProcessor {
            enabled: false,
            engage: Smoother::new(0.0, BYPASS_TAU),
            input_trim: Smoother::new(1.0, GAIN_TAU),
            gate_enabled: false,
            gate_thresh_db: -50.0,
            gate_range_lin: db_to_gain_f32(-30.0) as f64,
            gate_env_sq: 0.0,
            gate_gain: Smoother::new(1.0, GAIN_TAU),
            comp,
            comp_makeup: Smoother::new(1.0, GAIN_TAU),
            width: WidthMatrix::new(),
            clarity: None,
            dry: Vec::with_capacity(256),
        }
    }

    fn reset_state(&mut self) {
        self.gate_env_sq = 0.0;
        self.comp.reset_state();
        if let Some(c) = self.clarity.as_mut() {
            c.reset_state();
        }
    }

    fn apply(&mut self, cfg: &super::params::RailDspConfig) {
        self.enabled = cfg.enabled;
        self.engage.set_target(if cfg.enabled { 1.0 } else { 0.0 });
        let trim_lin = if cfg.enabled && cfg.input_trim_db.is_finite() {
            db_to_gain_f32(cfg.input_trim_db.clamp(-36.0, 24.0) as f32)
        } else {
            1.0
        };
        self.input_trim.set_target(trim_lin);
        self.gate_enabled = cfg.enabled && cfg.gate_enabled;
        self.gate_thresh_db = if cfg.gate_threshold_db.is_finite() {
            cfg.gate_threshold_db.clamp(-80.0, -5.0)
        } else {
            -50.0
        };
        self.gate_range_lin = if cfg.gate_range_db.is_finite() {
            db_to_gain_f32(cfg.gate_range_db.clamp(-60.0, 0.0) as f32) as f64
        } else {
            0.0316
        };
        let comp_on = cfg.enabled && cfg.comp_enabled && cfg.comp_ratio > 1.02;
        self.comp.set_enabled(comp_on);
        if comp_on {
            self.comp.set_params(
                cfg.comp_threshold_db.clamp(-60.0, 0.0) as f32,
                6.0,
                cfg.comp_ratio.clamp(1.0, 20.0) as f32,
                (cfg.comp_attack_ms / 1000.0).clamp(0.001, 0.5) as f32,
                (cfg.comp_release_ms / 1000.0).clamp(0.01, 2.0) as f32,
                0.020,
            );
            let mk = if cfg.comp_makeup_db.is_finite() {
                db_to_gain_f32(cfg.comp_makeup_db.clamp(-12.0, 18.0) as f32)
            } else {
                1.0
            };
            self.comp_makeup.set_target(mk);
        } else {
            self.comp.set_params(0.0, 6.0, 1.0, 0.012, 0.14, 0.020);
            self.comp_makeup.set_target(1.0);
        }
        let w = if cfg.enabled && cfg.stereo_width.is_finite() {
            cfg.stereo_width.clamp(0.0, 1.5) as f32
        } else {
            1.0
        };
        self.width.set_width(w);
        if cfg.enabled && (cfg.clarity.enabled || self.clarity.is_some()) {
            let fs = nominal_fs();
            let ck = self
                .clarity
                .get_or_insert_with(|| Box::new(super::clarity::ClarityKitchen::new(fs)));
            ck.apply(&cfg.clarity, false);
        } else if let Some(ck) = self.clarity.as_mut() {
            ck.apply(&super::params::ClarityConfig::default(), true);
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)], dt: f32) {
        if block.is_empty() {
            return;
        }
        if !self.enabled && self.engage.is_settled() && self.engage.value_f64() < 1e-6 {
            return;
        }
        let fs = nominal_fs() as f64;
        let fading = !self.engage.is_settled() || self.engage.value_f64() < 0.9999;
        if fading {
            self.dry.clear();
            self.dry.extend_from_slice(block);
        }

        let a_trim = self.input_trim.sample_alpha(fs);
        let a_gate = self.gate_gain.sample_alpha(fs);
        let a_mk = self.comp_makeup.sample_alpha(fs);
        let env_c = (-1.0 / (0.025 * fs)).exp();

        if !self.input_trim.is_settled()
            || (self.input_trim.value_f64() - 1.0).abs() > 1e-6
            || self.gate_enabled
            || !self.gate_gain.is_settled()
            || self.gate_gain.value_f64() < 0.9999
        {
            for (l, r) in block.iter_mut() {
                let trim = self.input_trim.next_sample(a_trim) as f32;
                let mut xl = *l * trim;
                let mut xr = *r * trim;
                let g_tgt = if self.gate_enabled {
                    let sq = 0.5 * ((xl as f64) * (xl as f64) + (xr as f64) * (xr as f64));
                    self.gate_env_sq = env_c * self.gate_env_sq + (1.0 - env_c) * sq;
                    let env_db = gain_to_db_f64(self.gate_env_sq.sqrt().max(1e-12));
                    if env_db >= self.gate_thresh_db {
                        1.0
                    } else {
                        self.gate_range_lin as f32
                    }
                } else {
                    1.0
                };
                self.gate_gain.set_target(g_tgt);
                let gg = self.gate_gain.next_sample(a_gate) as f32;
                xl *= gg;
                xr *= gg;
                *l = xl;
                *r = xr;
            }
        }

        self.comp.tick(dt);
        self.comp.process_block(block);
        if !self.comp_makeup.is_settled() || (self.comp_makeup.value_f64() - 1.0).abs() > 1e-6 {
            for (l, r) in block.iter_mut() {
                let mk = self.comp_makeup.next_sample(a_mk) as f32;
                *l *= mk;
                *r *= mk;
            }
        }
        self.width.process_block(block);
        if let Some(ck) = self.clarity.as_mut() {
            ck.process_block(block);
        }

        if fading {
            let a_eng = self.engage.sample_alpha(fs);
            for (i, (wl, wr)) in block.iter_mut().enumerate() {
                let eg = self.engage.next_sample(a_eng) as f32;
                let (dl, dr) = self.dry[i];
                *wl = dl * (1.0 - eg) + *wl * eg;
                *wr = dr * (1.0 - eg) + *wr * eg;
            }
        }
    }
}

pub struct OutputRail {
    pub zone_id: String,
    dsp: Option<Box<RailDspProcessor>>,
    eq: Vec<SmoothBiquad>,
    hpf: [SmoothBiquad; 4],
    lpf: [SmoothBiquad; 4],
    phase_ap: [SmoothBiquad; 2],
    three_way: Option<Box<RailThreeWayCrossover>>,
    fir: Option<Box<PartitionedFirConvolver>>,
    matrix_enabled: bool,
    matrix_sends: Vec<Smoother>,
    matrix_bus_sends: [Smoother; super::control::MAX_BUSES],
    bus_source: Option<u8>,
    delay: DelayLine,
    amp_gain: Smoother,
    bypass_mute_gain: Smoother,
    chain_gate: Smoother,
    bypass_wire: Smoother,
    limiter: TruePeakLimiter,
    pub meter: Meter,
    clipping: bool,
    /// Consecutive ~2.7 ms blocks with limiter GR >= 3 dB — drives the CLIP LED
    /// when the limiter is riding constantly (old CLIP only lit at -0.2 dBFS peak,
    /// so 8 dB of steady GR showed as "clean").
    gr_sustain_blocks: u32,
    was_in_fast_bypass: bool,
    silent_samples: usize,
    sleeping: bool,
    dry_scratch: Vec<(f32, f32)>,
}

impl OutputRail {
    pub fn new(zone_id: String) -> Self {
        let fs = nominal_fs();
        let mk = |kind, f, q, g, q_db| SmoothBiquad::new(kind, fs, f, q, g, q_db);
        let mut eq = Vec::with_capacity(20);
        for (i, f) in OUTPUT_EQ_20_FREQUENCIES.iter().enumerate() {
            let (kind, q) = if i == 0 {
                (BiquadKind::Lowshelf, 0.71)
            } else if i == 19 {
                (BiquadKind::Highshelf, 0.71)
            } else {
                (BiquadKind::Peaking, 2.2)
            };
            eq.push(mk(kind, *f, q, 0.0, false));
        }
        let bw = std::f32::consts::FRAC_1_SQRT_2;
        let hpf = std::array::from_fn(|_| {
            let mut f = mk(BiquadKind::Highpass, 20.0, bw, 0.0, false);
            f.snap_bypassed(true);
            f
        });
        let lpf = std::array::from_fn(|_| {
            let mut f = mk(BiquadKind::Lowpass, 20000.0, bw, 0.0, false);
            f.snap_bypassed(true);
            f
        });
        let phase_ap = std::array::from_fn(|_| {
            let mut f = mk(BiquadKind::Allpass, 100.0, bw, 0.0, false);
            f.snap_bypassed(true);
            f
        });

        OutputRail {
            zone_id,
            dsp: None,
            eq,
            hpf,
            lpf,
            phase_ap,
            three_way: None,
            fir: None,
            matrix_enabled: false,
            matrix_sends: (0..super::control::MAX_STRIPS)
                .map(|_| Smoother::new(0.0, GAIN_TAU))
                .collect(),
            matrix_bus_sends: std::array::from_fn(|_| Smoother::new(0.0, GAIN_TAU)),
            bus_source: None,
            delay: DelayLine::new(fs, 2.0),
            amp_gain: Smoother::new(1.0, GAIN_TAU),
            bypass_mute_gain: Smoother::new(1.0, GAIN_TAU),
            chain_gate: Smoother::new(1.0, BYPASS_TAU),
            bypass_wire: Smoother::new(0.0, BYPASS_TAU),
            limiter: TruePeakLimiter::new(fs),
            meter: Meter::with_window(256),
            clipping: false,
            gr_sustain_blocks: 0,
            was_in_fast_bypass: false,
            silent_samples: 0,
            sleeping: false,
            dry_scratch: Vec::with_capacity(256),
        }
    }

    pub fn set_limiter_zero_latency(&mut self, zero_latency: bool) {
        self.limiter.set_zero_latency(zero_latency);
    }

    pub fn limiter_enabled(&self) -> bool {
        self.limiter.is_enabled()
    }

    #[inline]
    pub fn is_matrix_enabled(&self) -> bool {
        self.matrix_enabled
    }

    #[inline]
    pub fn bus_source(&self) -> Option<u8> {
        self.bus_source
    }

    /// Mix per-strip post-fader buffers and Mix Bus outputs into `dst` using per-sample smoothed
    /// `N x M` matrix send gains (zero zipper noise, zero allocations!).
    pub fn mix_matrix_inputs(
        &mut self,
        strip_outs: &[Vec<(f32, f32)>],
        strip_count: usize,
        bus_outs: &[Vec<(f32, f32)>],
        n: usize,
        dst: &mut Vec<(f32, f32)>,
        fs: f64,
    ) {
        dst.clear();
        dst.resize(n, (0.0, 0.0));
        let count = strip_count
            .min(strip_outs.len())
            .min(self.matrix_sends.len());
        for (si, send) in self.matrix_sends.iter_mut().enumerate().take(count) {
            if send.is_settled() && send.value_f64() <= 1e-7 {
                continue;
            }
            let src = &strip_outs[si];
            if src.len() < n {
                continue;
            }
            let alpha = send.sample_alpha(fs);
            for (d, &(sl, sr)) in dst.iter_mut().zip(src.iter().take(n)) {
                let g = send.next_sample(alpha) as f32;
                d.0 += sl * g;
                d.1 += sr * g;
            }
        }
        let bcount = bus_outs.len().min(self.matrix_bus_sends.len());
        for (bi, send) in self.matrix_bus_sends.iter_mut().enumerate().take(bcount) {
            if send.is_settled() && send.value_f64() <= 1e-7 {
                continue;
            }
            let src = &bus_outs[bi];
            if src.len() < n {
                continue;
            }
            let alpha = send.sample_alpha(fs);
            for (d, &(bl, br)) in dst.iter_mut().zip(src.iter().take(n)) {
                let g = send.next_sample(alpha) as f32;
                d.0 += bl * g;
                d.1 += br * g;
            }
        }
    }

    /// Rebind this pre-allocated rail slot to a different zone ID in-place
    /// without allocating a new `OutputRail` or `DelayLine` on the render thread.
    pub fn rebind_zone_id(&mut self, new_id: &str) {
        if self.zone_id == new_id {
            return;
        }
        self.zone_id.clear();
        self.zone_id.push_str(new_id);
        self.reset_state();
    }

    /// Flush all rail filter/delay/limiter state cleanly after an engine fault unwind (`N-1`).
    pub fn reset_state(&mut self) {
        if let Some(d) = self.dsp.as_mut() {
            d.reset_state();
        }
        for band in self.eq.iter_mut() {
            band.reset_and_snap();
        }
        for s in self.hpf.iter_mut() {
            s.reset_and_snap();
        }
        for s in self.lpf.iter_mut() {
            s.reset_and_snap();
        }
        for s in self.phase_ap.iter_mut() {
            s.reset_and_snap();
        }
        if let Some(tw) = self.three_way.as_mut() {
            tw.reset();
        }
        if let Some(fir) = self.fir.as_mut() {
            fir.reset();
        }
        self.delay.reset();
        self.limiter.reset();
        self.meter.reset();
        self.clipping = false;
        self.gr_sustain_blocks = 0;
        self.silent_samples = 0;
    }

    pub fn apply(&mut self, zone: &SpeakerZone) {
        if let Some(zdsp) = zone.dsp.as_ref() {
            if zdsp.enabled || self.dsp.is_some() {
                let fs = nominal_fs();
                let d = self
                    .dsp
                    .get_or_insert_with(|| Box::new(RailDspProcessor::new(fs)));
                d.apply(zdsp);
            }
        } else if let Some(d) = self.dsp.as_mut() {
            d.apply(&super::params::RailDspConfig::default());
        }

        let eq_enabled = zone.eq_enabled.unwrap_or(true);
        for (i, band) in self.eq.iter_mut().enumerate() {
            let b = zone.eq_bands.get(i);
            let default_kind = if i == 0 {
                BiquadKind::Lowshelf
            } else if i == 19 {
                BiquadKind::Highshelf
            } else {
                BiquadKind::Peaking
            };
            let active = eq_enabled
                && b.map(|bb| {
                    bb.enabled
                        && (matches!(
                            bb.type_,
                            super::params::EqFilterType::Highpass
                                | super::params::EqFilterType::Lowpass
                                | super::params::EqFilterType::Notch
                                | super::params::EqFilterType::Allpass
                        ) || bb.gain_db.abs() >= 0.01)
                })
                .unwrap_or(false);
            let gain = if active {
                b.map(|bb| bb.gain_db.clamp(-18.0, 18.0) as f32).unwrap_or(0.0)
            } else {
                0.0
            };
            let f = b
                .map(|bb| bb.frequency.clamp(20.0, 20000.0) as f32)
                .unwrap_or(OUTPUT_EQ_20_FREQUENCIES[i]);
            let q = b
                .map(|bb| bb.q.clamp(0.2, 18.0) as f32)
                .unwrap_or(if i == 0 || i == 19 { 0.71 } else { 2.2 });
            let kind = b
                .map(|bb| match bb.type_ {
                    super::params::EqFilterType::Peaking => BiquadKind::Peaking,
                    super::params::EqFilterType::Lowshelf => BiquadKind::Lowshelf,
                    super::params::EqFilterType::Highshelf => BiquadKind::Highshelf,
                    super::params::EqFilterType::Highpass => BiquadKind::Highpass,
                    super::params::EqFilterType::Lowpass => BiquadKind::Lowpass,
                    super::params::EqFilterType::Notch => BiquadKind::Notch,
                    super::params::EqFilterType::Allpass => BiquadKind::Allpass,
                })
                .unwrap_or(default_kind);
            band.set_kind(kind, false);
            // REAL bypass for every band type (old behavior only zeroed `gain`, which
            // left cut-type bands (highpass/lowpass/notch/allpass) actively filtering
            // with their BAND OFF toggle and the zone EQ BYPASS switch both cosmetic).
            // Mirrors the correct MasterChain EQ pattern: click-free bypass crossfade.
            band.set_bypassed(!active);
            band.set(f, q, gain, GAIN_TAU);
        }

        // Stage 5 Pro Crossover Library + Hardware ProtectionProfile enforcement (`R-1`).
        let mut x = zone.crossover.clone().unwrap_or_default();
        let prot = zone.protection.as_ref().filter(|p| p.enabled && !p.commissioning_override);
        if let Some(p) = prot {
            if p.min_hpf_hz.is_finite() && p.min_hpf_hz > 20.5 {
                let min_f = p.min_hpf_hz.clamp(21.0, 12000.0);
                if !x.enabled || !x.hpf_enabled {
                    x.enabled = true;
                    x.hpf_enabled = true;
                    x.hpf_hz = min_f;
                    x.hpf_slope = super::params::OutputCrossoverSlope::LR24;
                } else {
                    x.hpf_hz = x.hpf_hz.max(min_f);
                }
            }
        }
        let invalid_passband =
            x.enabled && x.hpf_enabled && x.lpf_enabled && x.hpf_hz >= x.lpf_hz;
        let passband_valid = !invalid_passband;
        let hp_on = x.enabled && passband_valid && x.hpf_enabled && x.hpf_hz > 20.5;
        let lp_on =
            x.enabled && passband_valid && x.lpf_enabled && x.lpf_hz < (nominal_fs() as f64 * 0.47);
        let hp_f = x.hpf_hz.clamp(20.0, 12000.0) as f32;
        let lp_f = x.lpf_hz.clamp(40.0, 20000.0) as f32;

        let hp_stages = x.hpf_slope.stages();
        for (i, filt) in self.hpf.iter_mut().enumerate() {
            if hp_on && i < hp_stages.len() {
                let st = hp_stages[i];
                let kind = if st.first_order {
                    BiquadKind::Highpass1
                } else {
                    BiquadKind::Highpass
                };
                filt.set_kind(kind, false);
                filt.set_bypassed(false);
                filt.set(hp_f, st.q, 0.0, GAIN_TAU);
            } else {
                filt.set_bypassed(true);
            }
        }

        let lp_stages = x.lpf_slope.stages();
        for (i, filt) in self.lpf.iter_mut().enumerate() {
            if lp_on && i < lp_stages.len() {
                let st = lp_stages[i];
                let kind = if st.first_order {
                    BiquadKind::Lowpass1
                } else {
                    BiquadKind::Lowpass
                };
                filt.set_kind(kind, false);
                filt.set_bypassed(false);
                filt.set(lp_f, st.q, 0.0, GAIN_TAU);
            } else {
                filt.set_bypassed(true);
            }
        }

        // Per-rail All-Pass Phase Alignment bank (1st or 2nd order, exact 0 dB magnitude!)
        for (i, ap) in self.phase_ap.iter_mut().enumerate() {
            if let Some(cfg_ap) = zone.phase_allpass.get(i).filter(|a| a.enabled) {
                let kind = if cfg_ap.order <= 1 {
                    BiquadKind::Allpass1
                } else {
                    BiquadKind::Allpass
                };
                let f = cfg_ap.frequency_hz.clamp(20.0, nominal_fs() as f64 * 0.46) as f32;
                let q = cfg_ap.q.clamp(0.25, 12.0) as f32;
                ap.set_kind(kind, false);
                ap.set_bypassed(false);
                ap.set(f, q, 0.0, GAIN_TAU);
            } else {
                ap.set_bypassed(true);
            }
        }

        // Per-rail Linear-Phase Partitioned FIR Convolution (lock-free Arc swap!)
        if zone.fir.enabled && zone.fir.kernel.is_some() {
            let fir = self
                .fir
                .get_or_insert_with(|| Box::new(PartitionedFirConvolver::new()));
            fir.apply(true, zone.fir.kernel.as_ref());
        } else if let Some(fir) = self.fir.as_mut() {
            fir.apply(false, zone.fir.kernel.as_ref());
        }

        // Per-rail N x M Matrix Send levels (per-sample smoothed, zero zipper noise!)
        self.matrix_enabled = zone.matrix_enabled;
        self.bus_source = zone
            .bus_source
            .filter(|&b| (b as usize) < super::control::MAX_BUSES);
        for (i, send) in self.matrix_sends.iter_mut().enumerate() {
            let db = zone.matrix_sends_db.get(i).copied().unwrap_or(-96.0);
            let lin = if !zone.matrix_enabled || !db.is_finite() || db <= -79.0 {
                0.0
            } else {
                db_to_gain_f32(db.clamp(-78.0, 12.0) as f32)
            };
            send.set_target(lin);
        }
        for (i, send) in self.matrix_bus_sends.iter_mut().enumerate() {
            let db = zone.matrix_bus_sends_db.get(i).copied().unwrap_or(-96.0);
            let lin = if !zone.matrix_enabled || !db.is_finite() || db <= -79.0 {
                0.0
            } else {
                db_to_gain_f32(db.clamp(-78.0, 12.0) as f32)
            };
            send.set_target(lin);
        }

        if let Some(ax) = zone.active_crossover.as_ref() {
            if ax.enabled || self.three_way.is_some() {
                let fs = nominal_fs();
                let tw = self
                    .three_way
                    .get_or_insert_with(|| Box::new(RailThreeWayCrossover::new(fs)));
                tw.apply(ax);
            }
        } else if let Some(tw) = self.three_way.as_mut() {
            tw.apply(&ActiveCrossoverConfig::default());
        }

        self.delay
            .set_delay_sec((zone.delay_ms / 1000.0).clamp(0.0, 2.0) as f32, 0.025);

        // Stage 6 amp (gain strictly BEFORE mastering TruePeakLimiter!)
        let amp = zone.amp.clone().unwrap_or_default();
        // A malformed/collapsed crossover mutes this rail, even under global
        // DSP bypass. Sending full-range signal to a sub or high-frequency
        // driver is a worse failure mode than silence.
        let muted_or_standby = zone.mute || amp.standby || invalid_passband;
        let g = if muted_or_standby {
            0.0
        } else {
            db_to_gain_f32(zone.level_db.clamp(-48.0, 12.0) as f32)
                * if zone.polarity_inverted { -1.0 } else { 1.0 }
        };
        self.amp_gain.set_target(g);
        self.bypass_mute_gain
            .set_target(if muted_or_standby { 0.0 } else { 1.0 });

        let (eff_lim_enabled, eff_lim_ceiling) = if let Some(p) = prot {
            let forced_lim = amp.limiter_enabled || p.limiter_mandatory;
            let cap_ceil = if p.max_ceiling_db.is_finite() {
                amp.limiter_ceiling_db.min(p.max_ceiling_db)
            } else {
                amp.limiter_ceiling_db
            };
            (forced_lim, cap_ceil.clamp(-24.0, -0.2) as f32)
        } else {
            (amp.limiter_enabled, amp.limiter_ceiling_db.clamp(-24.0, -0.2) as f32)
        };
        self.limiter.configure(
            eff_lim_enabled,
            eff_lim_ceiling,
            amp.limiter_release_ms.clamp(35.0, 500.0) as f32,
        );
    }

    /// Process one <=128-frame chunk in place with click-free creative bypass.
    ///
    /// **Safety-critical split (H-1):**
    /// - *Creative voicing* (20-band EQ, FIR room voicing) is bypassed cleanly when `dsp_bypassed` is true.
    /// - *Loudspeaker protection & alignment* (protective HPF/LPF, phase all-pass, 3-way LR24 crossover,
    ///   time alignment delay, mute/standby/invalid-passband silence, amp trim/polarity, and final 4x
    ///   oversampled True-Peak Limiter) ALWAYS stay in path so no bypassed toggle can send full-range or
    ///   unlimited program into a protected driver.
    pub fn process(&mut self, block: &mut [(f32, f32)], dt: f32, dsp_bypassed: bool) {
        if block.is_empty() {
            return;
        }
        let fs = nominal_fs() as f64;
        self.chain_gate
            .set_target(if dsp_bypassed { 0.0 } else { 1.0 });
        self.bypass_wire
            .set_target(if dsp_bypassed { 1.0 } else { 0.0 });

        let a_amp = self.amp_gain.sample_alpha(fs);
        let a_bmute = self.bypass_mute_gain.sample_alpha(fs);
        let a_chain = self.chain_gate.sample_alpha(fs);
        let a_wire = self.bypass_wire.sample_alpha(fs);

        // Zero-CPU digital-silence fast path (waits until delay + limiter + EQ tails decay!)
        if block_peak_abs(block) < SILENCE_THRESH {
            self.silent_samples = self.silent_samples.saturating_add(block.len());
            let extra_delay = self
                .three_way
                .as_ref()
                .map(|tw| tw.max_active_delay_sec())
                .unwrap_or(0.0);
            let tail_samples =
                ((0.25 + self.delay.max_active_delay_sec().max(extra_delay)) * fs) as usize;
            if self.silent_samples > tail_samples
                && self.amp_gain.is_settled()
                && self.bypass_mute_gain.is_settled()
                && self.chain_gate.is_settled()
                && self.bypass_wire.is_settled()
            {
                if !self.sleeping {
                    for band in self.eq.iter_mut() {
                        band.reset_and_snap();
                    }
                    for s in self.hpf.iter_mut() {
                        s.reset_and_snap();
                    }
                    for s in self.lpf.iter_mut() {
                        s.reset_and_snap();
                    }
                    for s in self.phase_ap.iter_mut() {
                        s.reset_and_snap();
                    }
                    if let Some(tw) = self.three_way.as_mut() {
                        tw.reset();
                    }
                    if let Some(d) = self.dsp.as_mut() {
                        d.reset_state();
                    }
                    if let Some(fir) = self.fir.as_mut() {
                        fir.reset();
                    }
                    self.delay.reset();
                    self.limiter.reset();
                    self.sleeping = true;
                }
                block.fill((0.0, 0.0));
                self.meter.feed_silence(block.len());
                self.clipping = false;
                return;
            }
        } else {
            self.silent_samples = 0;
            self.sleeping = false;
        }

        // Phase 1: Creative voicing stages ONLY (20-band EQ + optional FIR) — safely bypassable!
        if dsp_bypassed
            && self.chain_gate.is_settled()
            && self.chain_gate.value_f64() < 1e-6
            && self.bypass_wire.is_settled()
        {
            self.was_in_fast_bypass = true;
            for _ in 0..block.len() {
                let _ = self.chain_gate.next_sample(a_chain);
                let _ = self.bypass_wire.next_sample(a_wire);
                let _ = self.bypass_mute_gain.next_sample(a_bmute);
            }
        } else {
            // Transitioning out of settled creative bypass: flush stale creative EQ/FIR states
            // cleanly BEFORE crossfading wet in from 0.000 (ZERO un-bypass pop/scratch!)
            if self.was_in_fast_bypass {
                self.was_in_fast_bypass = false;
                if let Some(d) = self.dsp.as_mut() {
                    d.reset_state();
                }
                for band in self.eq.iter_mut() {
                    band.reset_and_snap();
                }
                if let Some(fir) = self.fir.as_mut() {
                    fir.reset();
                }
            }

            let need_blend = !self.chain_gate.is_settled()
                || !self.bypass_wire.is_settled()
                || self.bypass_wire.value_f64() > 1e-6;
            if need_blend {
                self.dry_scratch.clear();
                self.dry_scratch.extend_from_slice(block);
            }

            if let Some(d) = self.dsp.as_mut() {
                d.process(block, dt);
            }
            for band in self.eq.iter_mut() {
                if band.is_active_or_modulating() {
                    band.tick(dt);
                    band.process_block(block);
                }
            }
            if let Some(fir) = self.fir.as_mut() {
                fir.process_block(block, fs);
            }

            if need_blend {
                for (i, (wl, wr)) in block.iter_mut().enumerate() {
                    let cg = self.chain_gate.next_sample(a_chain) as f32;
                    let wg = self.bypass_wire.next_sample(a_wire) as f32;
                    let _ = self.bypass_mute_gain.next_sample(a_bmute);
                    let (dl, dr) = self.dry_scratch[i];
                    *wl = *wl * cg + dl * wg;
                    *wr = *wr * cg + dr * wg;
                }
            } else {
                for _ in 0..block.len() {
                    let _ = self.bypass_mute_gain.next_sample(a_bmute);
                }
            }
        }

        // Phase 2: Loudspeaker Protection, Alignment & Final Limiting (NEVER bypassed by global DSP toggle!)
        for s in self.hpf.iter_mut() {
            if s.is_active_or_modulating() {
                s.tick(dt);
                s.process_block(block);
            }
        }
        for s in self.lpf.iter_mut() {
            if s.is_active_or_modulating() {
                s.tick(dt);
                s.process_block(block);
            }
        }
        for ap in self.phase_ap.iter_mut() {
            if ap.is_active_or_modulating() {
                ap.tick(dt);
                ap.process_block(block);
            }
        }
        if let Some(tw) = self.three_way.as_mut() {
            tw.process(block, fs);
        }
        self.delay.process_block(block);

        // Per-sample smoothed Amp Gain (includes mute/standby/invalid-passband silence & polarity)
        for (l, r) in block.iter_mut() {
            let g = self.amp_gain.next_sample(a_amp) as f32;
            *l *= g;
            *r *= g;
        }

        // Mastering 4x Oversampled True-Peak Limiter (STRICTLY FINAL STAGE — zero DAC clipping!)
        self.limiter.process_block(block);

        self.meter.feed(block);
        // Sustained-GR CLIP indication: >= 3 dB of gain reduction held for ~21 ms means
        // the limiter is riding the program (running out of headroom), even though the
        // output peaks never exceed the ceiling. Operators need to SEE that.
        if self.limiter.reduction_db() <= -3.0 {
            self.gr_sustain_blocks = self.gr_sustain_blocks.saturating_add(1);
        } else {
            self.gr_sustain_blocks = 0;
        }
        self.clipping = self.meter.read_peak_db() >= -0.2
            || self.limiter.last_true_peak_db() >= -0.15
            || self.gr_sustain_blocks >= 8;
    }

    pub fn telemetry(&self) -> super::params::RailMeter {
        super::params::RailMeter {
            rms_db: self.meter.read_rms_db(),
            peak_db: self.meter.read_peak_db(),
            limiter_reduction_db: -self.limiter.reduction_db(),
            clipping: self.clipping,
        }
    }
}
