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
use super::params::{OutputCrossoverSlope, SpeakerZone};

const GAIN_TAU: f32 = 0.015;
const BYPASS_TAU: f32 = 0.012;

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
            delay: DelayLine::new(fs, 0.5),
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

        self.delay
            .set_delay_sec((zone.delay_ms / 1000.0).clamp(0.0, 0.5) as f32, 0.025);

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
            let tail_samples = ((0.25 + self.delay.max_active_delay_sec()) * fs) as usize;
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
