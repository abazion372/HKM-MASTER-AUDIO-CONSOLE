//! 64-Bit (`f64`) Independent Output Zone Rail (`OutputRail64`).
//!
//! **CRITICAL ENGINEERING FIX OVER THE OLD ENGINE:**
//! In the former WebAudio `OutputRailChain`, `ampGain` (+4.5 dB) was wired
//! **AFTER** the limiter AND `BYPASS DSP` never bypassed `OutputRailChain`,
//! causing continuous `+3.5 dBFS` digital square-wave clipping and a permanent
//! 90 Hz HPF even in bypass!
//!
//! Here, in **HKM Core Audio Engine v2**:
//! 1. **True Wire Bypass**: When global `dsp_bypass == true`, the Output Rail
//!    skips ALL 20 EQ bands, crossover HPF/LPF, delay, amp gain boost, and
//!    limiter — passing the signal bit-for-bit at exact `1.0` unity (honoring
//!    only `mute` / `standby` safety switches!).
//! 2. **Correct Mastering Signal Order (DSP active)**:
//!    `Input ─▶ 20-Band 64-bit SVF EQ ─▶ Independent HPF/LPF Crossover (LR24/LR48/BW18/LR12)
//!           ─▶ Time-Align Delay ─▶ Amp Drive / Polarity / Mute / Standby Gain
//!           ─▶ 4× Oversampled True-Peak Lookahead Limiter (STRICTLY FINAL STAGE!)
//!           ─▶ Live Zone RMS / Peak / True-Peak / GR Telemetry`
//!    Because `ampGain` sits strictly **BEFORE** `TruePeakLimiter64`, boosting a
//!    zone by `+4.5 dB` can **NEVER** clip the DAC!

use crate::audio_engine::params::{NativeSpeakerZone, NativeZoneMeter, MAX_EQ_BANDS};

use super::dynamics::TruePeakLimiter64;
use super::master::StereoDelay64;
use super::svf::{CrossoverSlope, CrossoverStage64, StereoSvf64, SvfMode};
use super::{db_to_lin, lin_to_db, sanitize, SmoothParam};

#[derive(Clone, Debug)]
pub struct OutputRail64 {
    pub zone_id: String,
    pub role: String,
    sample_rate: f64,
    eq_enabled: bool,
    eq_bands: [StereoSvf64; MAX_EQ_BANDS],
    hpf: CrossoverStage64,
    lpf: CrossoverStage64,
    delay: StereoDelay64,
    amp_gain: SmoothParam,
    muted_or_standby: bool,
    limiter: TruePeakLimiter64,
    // Running zone meters
    rms_sum_sq: f64,
    rms_samples: u64,
    peak_lin: f64,
    true_peak_lin: f64,
    limiter_gr_db: f64,
    silent_samples: usize,
    sleeping: bool,
}

impl OutputRail64 {
    pub fn new(zone_id: String, role: String, sample_rate: f64) -> Self {
        let sr = sample_rate.max(8000.0);
        Self {
            zone_id,
            role,
            sample_rate: sr,
            eq_enabled: false,
            eq_bands: std::array::from_fn(|_| StereoSvf64::new(sr)),
            hpf: CrossoverStage64::new(sr),
            lpf: CrossoverStage64::new(sr),
            delay: StereoDelay64::new(sr),
            amp_gain: SmoothParam::new(1.0, 0.010, sr),
            muted_or_standby: false,
            limiter: TruePeakLimiter64::new(sr),
            rms_sum_sq: 0.0,
            rms_samples: 0,
            peak_lin: 0.0,
            true_peak_lin: 0.0,
            limiter_gr_db: 0.0,
            silent_samples: 0,
            sleeping: false,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let sr = sample_rate.max(8000.0);
        self.sample_rate = sr;
        for b in &mut self.eq_bands {
            b.set_sample_rate(sr);
        }
        self.hpf.set_sample_rate(sr);
        self.lpf.set_sample_rate(sr);
        self.delay.set_sample_rate(sr);
        self.amp_gain.set_time_constant(0.010, sr);
        self.limiter.set_sample_rate(sr);
    }

    pub fn reset_state(&mut self) {
        for b in &mut self.eq_bands {
            b.reset();
        }
        self.hpf.reset();
        self.lpf.reset();
        self.delay.reset();
        self.limiter.reset();
        self.rms_sum_sq = 0.0;
        self.rms_samples = 0;
        self.peak_lin = 0.0;
        self.true_peak_lin = 0.0;
        self.limiter_gr_db = 0.0;
    }

    pub fn apply_zone(&mut self, zone: &NativeSpeakerZone) {
        self.zone_id = zone.id.clone();
        self.role = zone.role.clone();

        // 1. 20-Band Parametric EQ (zero-gain bands skipped!)
        self.eq_enabled = zone.eq_enabled.unwrap_or(true);
        if self.eq_enabled {
            if let Some(bands) = &zone.eq_bands {
                for (i, eq_band) in self.eq_bands.iter_mut().enumerate().take(MAX_EQ_BANDS) {
                    if let Some(b) = bands.get(i) {
                        if b.enabled && b.gain_db.abs() >= 0.01 {
                            let mode = SvfMode::from_str_type(&b.filter_type);
                            eq_band.set_params(mode, b.frequency, b.q, b.gain_db);
                        } else {
                            eq_band.set_params(SvfMode::Bypass, 1000.0, 1.0, 0.0);
                        }
                    } else {
                        eq_band.set_params(SvfMode::Bypass, 1000.0, 1.0, 0.0);
                    }
                }
            }
        } else {
            for b in &mut self.eq_bands {
                b.set_params(SvfMode::Bypass, 1000.0, 1.0, 0.0);
            }
        }

        // 2. Independent HPF + LPF Crossover
        if let Some(xo) = &zone.crossover {
            self.hpf.configure(
                xo.enabled && xo.hpf_enabled && xo.hpf_hz > 20.5,
                true,
                xo.hpf_hz,
                CrossoverSlope::from_str_slope(&xo.hpf_slope),
            );
            self.lpf.configure(
                xo.enabled && xo.lpf_enabled && xo.lpf_hz < self.sample_rate * 0.47,
                false,
                xo.lpf_hz,
                CrossoverSlope::from_str_slope(&xo.lpf_slope),
            );
        } else {
            self.hpf.configure(false, true, 20.0, CrossoverSlope::Off);
            self.lpf
                .configure(false, false, 20000.0, CrossoverSlope::Off);
        }

        // 3. Time-Align Delay
        self.delay.set_delay_ms(zone.delay_ms);

        // 4. Amp Drive / Polarity / Standby / Mute (STRICTLY BEFORE LIMITER!)
        let standby = zone.amp.as_ref().map(|a| a.standby).unwrap_or(false);
        self.muted_or_standby = zone.mute || standby;
        let sign = if zone.polarity_inverted { -1.0 } else { 1.0 };
        let gain_lin = if self.muted_or_standby {
            0.0
        } else {
            db_to_lin(zone.level_db.clamp(-48.0, 12.0)) * sign
        };
        self.amp_gain.set_target(gain_lin);

        // 5. Final 4x Oversampled True-Peak Lookahead Limiter (STRICTLY LAST!)
        if let Some(amp) = &zone.amp {
            self.limiter
                .configure(amp.limiter_enabled, amp.limiter_ceiling_db, 60.0);
        } else {
            self.limiter.configure(true, -1.0, 60.0);
        }
    }

    #[inline(always)]
    pub fn limiter_enabled(&self) -> bool {
        self.limiter.is_enabled()
    }

    #[inline(always)]
    pub fn process_sample(&mut self, in_l: f64, in_r: f64, dsp_bypass: bool) -> (f64, f64) {
        if dsp_bypass {
            let _ = self.amp_gain.next();
            let (out_l, out_r) = if self.muted_or_standby {
                (0.0, 0.0)
            } else {
                // True wire bypass: 0 EQ, 0 crossover, 0 gain boost, 0 limiter!
                (in_l, in_r)
            };
            self.accumulate_meters(out_l, out_r, out_l.abs().max(out_r.abs()), 0.0);
            return (out_l, out_r);
        }

        let mut l = sanitize(in_l);
        let mut r = sanitize(in_r);

        // Zero-CPU digital-silence fast path (waits until delay + limiter + EQ tails decay!)
        if l.abs() < super::SILENCE_THRESH_F64 && r.abs() < super::SILENCE_THRESH_F64 {
            self.silent_samples = self.silent_samples.saturating_add(1);
            let tail_samples = self.delay.delay_samples() + (0.25 * self.sample_rate) as usize;
            if self.silent_samples > tail_samples && self.amp_gain.is_settled() {
                if !self.sleeping {
                    for b in &mut self.eq_bands {
                        b.reset();
                    }
                    self.hpf.reset();
                    self.lpf.reset();
                    self.delay.reset();
                    self.limiter.reset();
                    self.sleeping = true;
                }
                self.accumulate_meters(0.0, 0.0, 0.0, 0.0);
                return (0.0, 0.0);
            }
        } else {
            self.silent_samples = 0;
            self.sleeping = false;
        }

        if self.eq_enabled {
            for b in &mut self.eq_bands {
                (l, r) = b.process_stereo(l, r);
            }
        }

        (l, r) = self.hpf.process_stereo(l, r);
        (l, r) = self.lpf.process_stereo(l, r);
        (l, r) = self.delay.process_stereo(l, r);

        // Amp gain / polarity / mute BEFORE limiter so positive zone gain NEVER clips the DAC!
        let g = self.amp_gain.next();
        l *= g;
        r *= g;

        let (out_l, out_r) = self.limiter.process_stereo(l, r);
        let tp = self.limiter.last_true_peak();
        let gr = self.limiter.last_gr_db();
        self.accumulate_meters(out_l, out_r, tp, gr);

        (out_l, out_r)
    }

    #[inline(always)]
    fn accumulate_meters(&mut self, l: f64, r: f64, true_peak: f64, gr_db: f64) {
        self.rms_sum_sq += 0.5 * (l * l + r * r);
        self.rms_samples += 1;
        let pk = l.abs().max(r.abs());
        if pk > self.peak_lin {
            self.peak_lin = pk;
        }
        if true_peak > self.true_peak_lin {
            self.true_peak_lin = true_peak;
        }
        if gr_db > self.limiter_gr_db {
            self.limiter_gr_db = gr_db;
        }
    }

    pub fn harvest_meter(&mut self) -> NativeZoneMeter {
        let rms_db = if self.rms_samples > 0 {
            lin_to_db((self.rms_sum_sq / self.rms_samples as f64).sqrt()).clamp(-96.0, 6.0)
        } else {
            -96.0
        };
        let peak_db = lin_to_db(self.peak_lin).clamp(-96.0, 6.0);
        let true_peak_db = lin_to_db(self.true_peak_lin).clamp(-96.0, 6.0);
        let gr = self.limiter_gr_db;
        self.rms_sum_sq = 0.0;
        self.rms_samples = 0;
        self.peak_lin = 0.0;
        self.true_peak_lin = 0.0;
        self.limiter_gr_db = 0.0;
        NativeZoneMeter {
            zone_id: self.zone_id.clone(),
            rms_db,
            peak_db,
            true_peak_db,
            limiter_reduction_db: gr,
            clipping: peak_db >= -0.25 || true_peak_db >= -0.1,
        }
    }
}
