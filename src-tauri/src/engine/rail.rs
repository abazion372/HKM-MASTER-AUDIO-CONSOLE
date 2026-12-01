//! Output rail — per-zone Stage 4 (20-band 64-bit SVF EQ) → Stage 5 (phase-coherent
//! LR24/LR12 crossover) → Stage 6 (zero-off-by-one Delay → Per-Sample Amp Gain
//! → Mastering 4× Oversampled True-Peak Limiter) + live decaying telemetry.
//!
//! Critical audio-quality invariants enforced here:
//! 1. **`amp_gain` runs STRICTLY BEFORE `TruePeakLimiter`**: boosting zone gain
//!    (+1 dB to +12 dB) NEVER hard-clips the DAC!
//! 2. **True Wire Bypass**: when global `dsp_bypassed == true`, smoothly crossfades
//!    around all 20 EQ bands, crossovers, delay, positive amp gain, and limiter —
//!    honoring only mute/standby safely!
//! 3. **Zero-Phase-Shift Crossover Bypass**: disabling HPF or LPF genuinely bypasses
//!    the filter stages instead of leaving 1000 Hz Allpass phase shifters in path!

use super::dsp::*;
use super::params::{ActiveCrossoverConfig, OutputCrossoverSlope, SpeakerZone};

const GAIN_TAU: f32 = 0.015;
const BYPASS_TAU: f32 = 0.012;
const BUTTERWORTH_Q_DB: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Heap-boxed per-rail 3-Way LR24 Crossover & Super Bass (strictly isolated to one OutputRail).
struct RailThreeWayCrossover {
    active: bool,
    sub_lp1: SmoothBiquad,
    sub_lp2: SmoothBiquad,
    sub_ap: SmoothBiquad,
    sub_hpf: SmoothBiquad,
    super_bass: SmoothBiquad,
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
        RailThreeWayCrossover {
            active: false,
            sub_lp1: mk(BiquadKind::Lowpass, 85.0, BUTTERWORTH_Q_DB, 0.0, false),
            sub_lp2: mk(BiquadKind::Lowpass, 85.0, BUTTERWORTH_Q_DB, 0.0, false),
            sub_ap: mk(BiquadKind::Allpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, false),
            sub_hpf,
            super_bass: mk(BiquadKind::Peaking, 63.0, 2.5, 0.0, false),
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
        self.super_bass.reset_and_snap();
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
        let (sb_f, sb_q) = match sb.mode {
            0 => (63.0f32, 2.5f32),
            1 => (40.0, 1.8),
            _ => (45.0, 1.8),
        };
        let sb_gain = if sb.enabled {
            sb.boost_db.clamp(-12.0, 12.0) as f32
        } else {
            0.0
        };
        self.super_bass.set(sb_f, sb_q, sb_gain, GAIN_TAU);
        let infra_on = sb.enabled && sb.sub_infrasound_hpf_hz > 15.0;
        self.sub_hpf.set_bypassed(!infra_on);
        if infra_on {
            let infra = sb.sub_infrasound_hpf_hz.clamp(15.0, 80.0) as f32;
            self.sub_hpf.set(infra, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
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

    fn process(&mut self, block: &mut [(f32, f32)], fs: f64) {
        let run = self.active
            || !self.bypass_gain.is_settled()
            || self.bypass_gain.value_f64() < 0.999;
        if !run {
            return;
        }
        self.sub_buf.clear();
        self.sub_buf.extend_from_slice(block);
        self.sub_lp1.process_block(&mut self.sub_buf);
        self.sub_lp2.process_block(&mut self.sub_buf);
        self.sub_ap.process_block(&mut self.sub_buf);
        self.sub_hpf.process_block(&mut self.sub_buf);
        self.super_bass.process_block(&mut self.sub_buf);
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

pub struct OutputRail {
    pub zone_id: String,
    eq: Vec<SmoothBiquad>,
    hpf_a: SmoothBiquad,
    hpf_b: SmoothBiquad,
    lpf_a: SmoothBiquad,
    lpf_b: SmoothBiquad,
    three_way: Option<Box<RailThreeWayCrossover>>,
    delay: DelayLine,
    amp_gain: Smoother,
    bypass_mute_gain: Smoother,
    chain_gate: Smoother,
    bypass_wire: Smoother,
    limiter: TruePeakLimiter,
    pub meter: Meter,
    clipping: bool,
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
        let mut hpf_a = mk(BiquadKind::Highpass, 20.0, bw, 0.0, false);
        let mut hpf_b = mk(BiquadKind::Highpass, 20.0, bw, 0.0, false);
        let mut lpf_a = mk(BiquadKind::Lowpass, 20000.0, bw, 0.0, false);
        let mut lpf_b = mk(BiquadKind::Lowpass, 20000.0, bw, 0.0, false);
        hpf_a.snap_bypassed(true);
        hpf_b.snap_bypassed(true);
        lpf_a.snap_bypassed(true);
        lpf_b.snap_bypassed(true);

        OutputRail {
            zone_id,
            eq,
            hpf_a,
            hpf_b,
            lpf_a,
            lpf_b,
            three_way: None,
            delay: DelayLine::new(fs, 2.0),
            amp_gain: Smoother::new(1.0, GAIN_TAU),
            bypass_mute_gain: Smoother::new(1.0, GAIN_TAU),
            chain_gate: Smoother::new(1.0, BYPASS_TAU),
            bypass_wire: Smoother::new(0.0, BYPASS_TAU),
            limiter: TruePeakLimiter::new(fs),
            meter: Meter::with_window(256),
            clipping: false,
            was_in_fast_bypass: false,
            silent_samples: 0,
            sleeping: false,
            dry_scratch: Vec::with_capacity(256),
        }
    }

    pub fn limiter_enabled(&self) -> bool {
        self.limiter.is_enabled()
    }

    /// Rebind this pre-allocated rail slot to a different zone ID in-place
    /// without allocating a new `OutputRail` or `DelayLine` on the render thread.
    pub fn rebind_zone_id(&mut self, new_id: &str) {
        if self.zone_id == new_id {
            return;
        }
        self.zone_id.clear();
        self.zone_id.push_str(new_id);
        for band in self.eq.iter_mut() {
            band.reset_and_snap();
        }
        self.hpf_a.reset_and_snap();
        self.hpf_b.reset_and_snap();
        self.lpf_a.reset_and_snap();
        self.lpf_b.reset_and_snap();
        if let Some(tw) = self.three_way.as_mut() {
            tw.reset();
        }
        self.delay.reset();
        self.limiter.reset();
        self.meter.reset();
        self.clipping = false;
    }

    pub fn apply(&mut self, zone: &SpeakerZone) {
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
            band.set(f, q, gain, GAIN_TAU);
        }

        // Stage 5 crossover (exact Butterworth Q = 0.70710678 for LR24; genuine bypass when OFF)
        let x = zone.crossover.clone().unwrap_or_default();
        let invalid_passband =
            x.enabled && x.hpf_enabled && x.lpf_enabled && x.hpf_hz >= x.lpf_hz;
        let passband_valid = !invalid_passband;
        let hp_on = x.enabled && passband_valid && x.hpf_enabled && x.hpf_hz > 20.5;
        let lp_on = x.enabled && passband_valid && x.lpf_enabled && x.lpf_hz < (nominal_fs() as f64 * 0.47);
        let hp_f = x.hpf_hz.clamp(20.0, 12000.0) as f32;
        let lp_f = x.lpf_hz.clamp(40.0, 20000.0) as f32;
        let bw = std::f32::consts::FRAC_1_SQRT_2;

        self.hpf_a.set_bypassed(!hp_on);
        if hp_on {
            match x.hpf_slope {
                OutputCrossoverSlope::LR24 => {
                    self.hpf_a.set_kind(BiquadKind::Highpass, false);
                    self.hpf_b.set_kind(BiquadKind::Highpass, false);
                    self.hpf_b.set_bypassed(false);
                    self.hpf_a.set(hp_f, bw, 0.0, GAIN_TAU);
                    self.hpf_b.set(hp_f, bw, 0.0, GAIN_TAU);
                }
                OutputCrossoverSlope::LR12 => {
                    self.hpf_a.set_kind(BiquadKind::Highpass, false);
                    self.hpf_b.set_bypassed(true);
                    self.hpf_a.set(hp_f, 0.5, 0.0, GAIN_TAU);
                }
            }
        } else {
            self.hpf_b.set_bypassed(true);
        }

        self.lpf_a.set_bypassed(!lp_on);
        if lp_on {
            match x.lpf_slope {
                OutputCrossoverSlope::LR24 => {
                    self.lpf_a.set_kind(BiquadKind::Lowpass, false);
                    self.lpf_b.set_kind(BiquadKind::Lowpass, false);
                    self.lpf_b.set_bypassed(false);
                    self.lpf_a.set(lp_f, bw, 0.0, GAIN_TAU);
                    self.lpf_b.set(lp_f, bw, 0.0, GAIN_TAU);
                }
                OutputCrossoverSlope::LR12 => {
                    self.lpf_a.set_kind(BiquadKind::Lowpass, false);
                    self.lpf_b.set_bypassed(true);
                    self.lpf_a.set(lp_f, 0.5, 0.0, GAIN_TAU);
                }
            }
        } else {
            self.lpf_b.set_bypassed(true);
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

        self.limiter.configure(
            amp.limiter_enabled,
            amp.limiter_ceiling_db.clamp(-24.0, -0.2) as f32,
            80.0,
        );
    }

    /// Process one <=128-frame chunk in place with per-sample smoothing & true wire bypass.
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
                    self.hpf_a.reset_and_snap();
                    self.hpf_b.reset_and_snap();
                    self.lpf_a.reset_and_snap();
                    self.lpf_b.reset_and_snap();
                    if let Some(tw) = self.three_way.as_mut() {
                        tw.reset();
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

        // Fast bit-exact wire bypass once crossfade settles (zero EQ/xover/limiter CPU!)
        // Keeps delay & limiter lookahead rings continuously warm so un-bypass NEVER scratches!
        if dsp_bypassed
            && self.chain_gate.is_settled()
            && self.chain_gate.value_f64() < 1e-6
            && self.bypass_wire.is_settled()
        {
            self.was_in_fast_bypass = true;
            for (l, r) in block.iter_mut() {
                let _ = self.amp_gain.next_sample(a_amp);
                let bm = self.bypass_mute_gain.next_sample(a_bmute) as f32;
                *l *= bm;
                *r *= bm;
            }
            self.delay.warm_passthrough(block);
            self.limiter.warm_bypass_block(block);
            self.meter.feed(block);
            self.clipping = self.meter.read_peak_db() >= -0.2;
            return;
        }

        // Transitioning out of settled fast bypass: flush stale EQ/crossover states
        // cleanly BEFORE crossfading wet in from 0.000 (ZERO un-bypass pop/scratch!)
        if self.was_in_fast_bypass {
            self.was_in_fast_bypass = false;
            for band in self.eq.iter_mut() {
                band.reset_and_snap();
            }
            self.hpf_a.reset_and_snap();
            self.hpf_b.reset_and_snap();
            self.lpf_a.reset_and_snap();
            self.lpf_b.reset_and_snap();
            if let Some(tw) = self.three_way.as_mut() {
                tw.reset();
            }
        }

        let need_blend = !self.chain_gate.is_settled()
            || !self.bypass_wire.is_settled()
            || self.bypass_wire.value_f64() > 1e-6;
        if need_blend {
            self.dry_scratch.clear();
            self.dry_scratch.extend_from_slice(block);
        }

        for band in self.eq.iter_mut() {
            band.tick(dt);
            band.process_block(block);
        }
        self.hpf_a.tick(dt);
        self.hpf_b.tick(dt);
        self.lpf_a.tick(dt);
        self.lpf_b.tick(dt);
        self.hpf_a.process_block(block);
        self.hpf_b.process_block(block);
        self.lpf_a.process_block(block);
        self.lpf_b.process_block(block);
        if let Some(tw) = self.three_way.as_mut() {
            tw.process(block, fs);
        }
        self.delay.process_block(block);

        // Per-sample smoothed Amp Gain STRICTLY BEFORE TruePeakLimiter!
        for (l, r) in block.iter_mut() {
            let g = self.amp_gain.next_sample(a_amp) as f32;
            *l *= g;
            *r *= g;
        }

        // Mastering 4x Oversampled True-Peak Limiter (STRICTLY FINAL STAGE — zero DAC clipping!)
        self.limiter.process_block(block);

        if need_blend {
            for (i, (wl, wr)) in block.iter_mut().enumerate() {
                let cg = self.chain_gate.next_sample(a_chain) as f32;
                let wg = self.bypass_wire.next_sample(a_wire) as f32;
                let bm = self.bypass_mute_gain.next_sample(a_bmute) as f32;
                let (dl, dr) = self.dry_scratch[i];
                *wl = *wl * cg + dl * wg * bm;
                *wr = *wr * cg + dr * wg * bm;
            }
        } else {
            // Keep bypass smoothers synced
            for _ in 0..block.len() {
                let _ = self.bypass_mute_gain.next_sample(a_bmute);
            }
        }

        self.meter.feed(block);
        self.clipping =
            self.meter.read_peak_db() >= -0.2 || self.limiter.last_true_peak_db() >= -0.15;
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
