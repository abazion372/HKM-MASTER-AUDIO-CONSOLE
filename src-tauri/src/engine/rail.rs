//! Output rail — per-zone Stage 4 (20-band EQ) → Stage 5 (HPF/LPF crossover)
//! → Stage 6 (delay, limiter, amp gain) + telemetry, ported from
//! `outputRailChain.ts`.
//!
//! Fix documented: the JS chain set low/high-pass Q as 0.7071 in WebAudio's
//! dB-Q convention (actual linear Q ≈ 1.085 — a mis-shaped LR24). The native
//! rail uses true Butterworth Q = 0.7071, so LR24 slopes are now exact.

use super::dsp::*;
use super::params::{OutputCrossoverSlope, SpeakerZone};

const GAIN_TAU: f32 = 0.015;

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
    limiter: Compressor,
    amp_gain: Smoother,
    pub meter: Meter,
    clipping: bool,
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
        OutputRail {
            zone_id,
            eq,
            hpf_a: mk(BiquadKind::Allpass, 1000.0, 1.0, 0.0, false),
            hpf_b: mk(BiquadKind::Allpass, 1000.0, 1.0, 0.0, false),
            lpf_a: mk(BiquadKind::Allpass, 1000.0, 1.0, 0.0, false),
            lpf_b: mk(BiquadKind::Allpass, 1000.0, 1.0, 0.0, false),
            delay: DelayLine::new(fs, 0.5),
            limiter: Compressor::new(fs),
            amp_gain: Smoother::new(1.0, GAIN_TAU),
            meter: Meter::with_window(256),
            clipping: false,
        }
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
            let active =
                eq_enabled && b.map(|bb| bb.enabled && bb.gain_db.abs() >= 0.01).unwrap_or(false);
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
                })
                .unwrap_or(default_kind);
            if band.kind != kind {
                band.kind = kind;
                band.filter.coeffs = BiquadCoeffs::design(kind, nominal_fs(), f, q, gain, false);
            }
            band.set(f, q, gain, GAIN_TAU);
        }

        // Stage 5 crossover
        let x = zone
            .crossover
            .clone()
            .unwrap_or_default();
        let hp_on = x.enabled && x.hpf_enabled;
        let lp_on = x.enabled && x.lpf_enabled;
        let hp_f = x.hpf_hz.clamp(20.0, 12000.0) as f32;
        let lp_f = x.lpf_hz.clamp(40.0, 20000.0) as f32;
        // true Butterworth Q (linear), not the JS dB-unit value
        let bw = 0.7071f32;
        match x.hpf_slope {
            OutputCrossoverSlope::LR24 => {
                self.hpf_a.kind = BiquadKind::Highpass;
                self.hpf_b.kind = BiquadKind::Highpass;
                self.hpf_a.set(hp_f, bw, 0.0, GAIN_TAU);
                self.hpf_b.set(hp_f, bw, 0.0, GAIN_TAU);
            }
            OutputCrossoverSlope::BW18 => {
                self.hpf_a.kind = BiquadKind::Highpass;
                self.hpf_b.kind = BiquadKind::Highpass;
                self.hpf_a.set(hp_f, 1.0, 0.0, GAIN_TAU);
                self.hpf_b.set(hp_f, 0.5, 0.0, GAIN_TAU);
            }
            OutputCrossoverSlope::LR12 => {
                self.hpf_a.kind = BiquadKind::Highpass;
                self.hpf_b.kind = BiquadKind::Allpass;
                self.hpf_a.set(hp_f, bw, 0.0, GAIN_TAU);
                self.hpf_b.set(1000.0, 1.0, 0.0, GAIN_TAU);
            }
        }
        if !hp_on {
            self.hpf_a.kind = BiquadKind::Allpass;
            self.hpf_b.kind = BiquadKind::Allpass;
        }
        match x.lpf_slope {
            OutputCrossoverSlope::LR24 => {
                self.lpf_a.kind = BiquadKind::Lowpass;
                self.lpf_b.kind = BiquadKind::Lowpass;
                self.lpf_a.set(lp_f, bw, 0.0, GAIN_TAU);
                self.lpf_b.set(lp_f, bw, 0.0, GAIN_TAU);
            }
            OutputCrossoverSlope::BW18 => {
                self.lpf_a.kind = BiquadKind::Lowpass;
                self.lpf_b.kind = BiquadKind::Lowpass;
                self.lpf_a.set(lp_f, 1.0, 0.0, GAIN_TAU);
                self.lpf_b.set(lp_f, 0.5, 0.0, GAIN_TAU);
            }
            OutputCrossoverSlope::LR12 => {
                self.lpf_a.kind = BiquadKind::Lowpass;
                self.lpf_b.kind = BiquadKind::Allpass;
                self.lpf_a.set(lp_f, bw, 0.0, GAIN_TAU);
                self.lpf_b.set(1000.0, 1.0, 0.0, GAIN_TAU);
            }
        }
        if !lp_on {
            self.lpf_a.kind = BiquadKind::Allpass;
            self.lpf_b.kind = BiquadKind::Allpass;
        }

        self.delay
            .set_delay_sec((zone.delay_ms / 1000.0).clamp(0.0, 0.5) as f32, GAIN_TAU);

        // Stage 6 amp
        let amp = zone.amp.clone().unwrap_or_default();
        self.limiter.set_enabled(true);
        self.limiter.set_params(
            if amp.limiter_enabled {
                amp.limiter_ceiling_db.clamp(-24.0, 0.0) as f32
            } else {
                0.0
            },
            0.0,
            if amp.limiter_enabled { 20.0 } else { 1.0 },
            0.001,
            0.08,
            GAIN_TAU,
        );
        let muted_or_standby = zone.mute || amp.standby;
        let g = if muted_or_standby {
            0.0
        } else {
            db_to_gain_f32(zone.level_db.clamp(-48.0, 12.0) as f32)
                * if zone.polarity_inverted { -1.0 } else { 1.0 }
        };
        self.amp_gain.set_target(g);
    }

    /// Process one ≤128-frame chunk in place.
    pub fn process(&mut self, block: &mut [(f32, f32)], dt: f32) {
        for band in self.eq.iter_mut() {
            band.tick(dt);
        }
        self.hpf_a.tick(dt);
        self.hpf_b.tick(dt);
        self.lpf_a.tick(dt);
        self.lpf_b.tick(dt);
        self.delay.tick(dt);
        self.limiter.tick(dt);
        self.amp_gain.tick(dt);

        for band in self.eq.iter_mut() {
            band.process_block(block);
        }
        self.hpf_a.process_block(block);
        self.hpf_b.process_block(block);
        self.lpf_a.process_block(block);
        self.lpf_b.process_block(block);
        self.delay.process_block(block);
        self.limiter.process_block(block);
        let g = self.amp_gain.value();
        for s in block.iter_mut() {
            *s = (s.0 * g, s.1 * g);
        }
        self.meter.feed(block);
        self.clipping = self.meter.read_peak_db() >= -0.3;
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
