//! 64-Bit (`f64`) Master Bus DSP Engine (`MasterDsp64`).
//!
//! When `dsp.bypassed == true`:
//!   **Bit-exact wire bypass**: returns `(in_l, in_r)` untouched (0 dB error,
//!   0° phase shift, 0 samples of lookahead delay).
//!
//! When `dsp.bypassed == false`:
//!   Input Trim & Polarity
//!     ─▶ Optional 18 Hz DC Blocker (Clean Standby)
//!     ─▶ Optional 50/60 Hz 3-Harmonic Hum Notches (skipped when 'off')
//!     ─▶ Master Noise Gate64
//!     ─▶ Dynamic De-Esser64 (0 dB flat unless sibilance exceeds threshold)
//!     ─▶ Master HPF / LPF (64-bit SVF)
//!     ─▶ 8-Band Parametric EQ (64-bit SVF, 0 dB bands skipped)
//!     ─▶ 31-Band Graphic EQ Insert (64-bit SVF, 0 dB bands skipped)
//!     ─▶ Transparent VCA Bus Compressor64 (with 80 Hz sidechain HPF)
//!     ─▶ Stereo Width Mid/Side Matrix (bit-exact passthrough at width == 1.0)
//!     ─▶ Master Time-Align Delay (pre-allocated 500 ms stereo ring buffer)
//!     ─▶ Master Output Gain
//!     ─▶ Optional 4× Oversampled True-Peak Limiter64

use crate::audio_engine::params::{
    NativeDspConfig, ISO_31_FREQUENCIES, MAX_MASTER_PEQ_BANDS,
};

use super::dynamics::{Compressor64, DynamicDeEsser64, NoiseGate64, TruePeakLimiter64};
use super::svf::{StereoSvf64, SvfMode, BUTTERWORTH_Q};
use super::{db_to_lin, sanitize, SmoothParam};

const MAX_DELAY_SAMPLES: usize = 96_000; // 500 ms @ 192 kHz, 2.0 s @ 48 kHz

#[derive(Clone, Debug)]
pub struct StereoDelay64 {
    buf_l: Vec<f64>,
    buf_r: Vec<f64>,
    write_pos: usize,
    delay_samples: usize,
    sample_rate: f64,
}

impl StereoDelay64 {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            buf_l: vec![0.0; MAX_DELAY_SAMPLES],
            buf_r: vec![0.0; MAX_DELAY_SAMPLES],
            write_pos: 0,
            delay_samples: 0,
            sample_rate: sample_rate.max(8000.0),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        self.sample_rate = sample_rate.max(8000.0);
    }

    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write_pos = 0;
    }

    #[inline(always)]
    pub fn delay_samples(&self) -> usize {
        self.delay_samples
    }

    pub fn set_delay_ms(&mut self, ms: f64) {
        let clamped_ms = ms.clamp(0.0, 500.0);
        if clamped_ms < 0.05 {
            self.delay_samples = 0;
        } else {
            self.delay_samples = ((clamped_ms * 0.001 * self.sample_rate).round() as usize)
                .min(MAX_DELAY_SAMPLES - 1);
        }
    }

    #[inline(always)]
    pub fn process_stereo(&mut self, l: f64, r: f64) -> (f64, f64) {
        if self.delay_samples == 0 {
            return (l, r);
        }
        let read_pos = if self.write_pos >= self.delay_samples {
            self.write_pos - self.delay_samples
        } else {
            MAX_DELAY_SAMPLES + self.write_pos - self.delay_samples
        };
        let out_l = self.buf_l[read_pos];
        let out_r = self.buf_r[read_pos];
        self.buf_l[self.write_pos] = l;
        self.buf_r[self.write_pos] = r;
        self.write_pos += 1;
        if self.write_pos >= MAX_DELAY_SAMPLES {
            self.write_pos = 0;
        }
        (out_l, out_r)
    }
}

#[derive(Clone, Debug)]
pub struct MasterDsp64 {
    sample_rate: f64,
    pub bypassed: bool,
    input_trim: SmoothParam,
    output_gain: SmoothParam,
    stereo_width: SmoothParam,
    dc_blocker: StereoSvf64,
    hum_notches: [StereoSvf64; 3],
    hum_enabled: bool,
    gate: NoiseGate64,
    de_esser: DynamicDeEsser64,
    hpf: StereoSvf64,
    lpf: StereoSvf64,
    peq: [StereoSvf64; MAX_MASTER_PEQ_BANDS],
    geq31_enabled: bool,
    geq31: Vec<StereoSvf64>,
    bus_comp: Compressor64,
    delay: StereoDelay64,
    limiter: TruePeakLimiter64,
    silent_samples: usize,
    sleeping: bool,
}

impl MasterDsp64 {
    pub fn new(sample_rate: f64) -> Self {
        let sr = sample_rate.max(8000.0);
        Self {
            sample_rate: sr,
            bypassed: false,
            input_trim: SmoothParam::new(1.0, 0.010, sr),
            output_gain: SmoothParam::new(1.0, 0.010, sr),
            stereo_width: SmoothParam::new(1.0, 0.015, sr),
            dc_blocker: StereoSvf64::new(sr),
            hum_notches: [
                StereoSvf64::new(sr),
                StereoSvf64::new(sr),
                StereoSvf64::new(sr),
            ],
            hum_enabled: false,
            gate: NoiseGate64::new(sr),
            de_esser: DynamicDeEsser64::new(sr),
            hpf: StereoSvf64::new(sr),
            lpf: StereoSvf64::new(sr),
            peq: std::array::from_fn(|_| StereoSvf64::new(sr)),
            geq31_enabled: false,
            geq31: (0..31).map(|_| StereoSvf64::new(sr)).collect(),
            // 80 Hz sidechain HPF prevents sub-bass from pumping midrange vocals/guitars
            bus_comp: Compressor64::new(sr, Some(80.0)),
            delay: StereoDelay64::new(sr),
            limiter: TruePeakLimiter64::new(sr),
            silent_samples: 0,
            sleeping: false,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let sr = sample_rate.max(8000.0);
        self.sample_rate = sr;
        self.input_trim.set_time_constant(0.010, sr);
        self.output_gain.set_time_constant(0.010, sr);
        self.stereo_width.set_time_constant(0.015, sr);
        self.dc_blocker.set_sample_rate(sr);
        for h in &mut self.hum_notches {
            h.set_sample_rate(sr);
        }
        self.gate.set_sample_rate(sr);
        self.de_esser.set_sample_rate(sr);
        self.hpf.set_sample_rate(sr);
        self.lpf.set_sample_rate(sr);
        for eq in &mut self.peq {
            eq.set_sample_rate(sr);
        }
        for eq in &mut self.geq31 {
            eq.set_sample_rate(sr);
        }
        self.bus_comp.set_sample_rate(sr);
        self.delay.set_sample_rate(sr);
        self.limiter.set_sample_rate(sr);
    }

    pub fn reset_state(&mut self) {
        self.dc_blocker.reset();
        for h in &mut self.hum_notches {
            h.reset();
        }
        self.gate.reset();
        self.de_esser.reset();
        self.hpf.reset();
        self.lpf.reset();
        for eq in &mut self.peq {
            eq.reset();
        }
        for eq in &mut self.geq31 {
            eq.reset();
        }
        self.bus_comp.reset();
        self.delay.reset();
        self.limiter.reset();
    }

    pub fn apply_config(&mut self, cfg: &NativeDspConfig) {
        let was_bypassed = self.bypassed;
        self.bypassed = cfg.bypassed;
        if was_bypassed && !self.bypassed {
            self.reset_state();
        }

        let sign = if cfg.polarity_inverted { -1.0 } else { 1.0 };
        self.input_trim
            .set_target(db_to_lin(cfg.input_trim_db.clamp(-24.0, 24.0)) * sign);
        self.output_gain
            .set_target(db_to_lin(cfg.master_output_gain_db.unwrap_or(0.0).clamp(-24.0, 12.0)));
        self.stereo_width
            .set_target(cfg.stereo_width.clamp(0.0, 1.5));

        // Clean Standby: DC Blocker & Optional Mains Hum Notches
        if let Some(cs) = &cfg.clean_standby {
            if cs.dc_blocker_enabled {
                self.dc_blocker
                    .set_params(SvfMode::Highpass, 18.0, BUTTERWORTH_Q, 0.0);
            } else {
                self.dc_blocker
                    .set_params(SvfMode::Bypass, 18.0, BUTTERWORTH_Q, 0.0);
            }
            match cs.mains_hum_notch.to_ascii_lowercase().as_str() {
                "50hz" => {
                    self.hum_enabled = true;
                    self.hum_notches[0].set_params(SvfMode::Notch, 50.0, 14.0, 0.0);
                    self.hum_notches[1].set_params(SvfMode::Notch, 100.0, 14.0, 0.0);
                    self.hum_notches[2].set_params(SvfMode::Notch, 150.0, 14.0, 0.0);
                }
                "60hz" => {
                    self.hum_enabled = true;
                    self.hum_notches[0].set_params(SvfMode::Notch, 60.0, 14.0, 0.0);
                    self.hum_notches[1].set_params(SvfMode::Notch, 120.0, 14.0, 0.0);
                    self.hum_notches[2].set_params(SvfMode::Notch, 180.0, 14.0, 0.0);
                }
                _ => {
                    self.hum_enabled = false;
                }
            }
        } else {
            self.dc_blocker
                .set_params(SvfMode::Bypass, 18.0, BUTTERWORTH_Q, 0.0);
            self.hum_enabled = false;
        }

        // Gate & De-Esser
        if let Some(g) = &cfg.gate {
            self.gate.configure(g.enabled, g.threshold_db, g.range_db);
        } else {
            self.gate.configure(false, -48.0, -24.0);
        }

        if let Some(de) = &cfg.de_esser {
            self.de_esser
                .configure(de.enabled, de.frequency_hz, de.threshold_db);
        } else {
            self.de_esser.configure(false, 6200.0, -22.0);
        }

        // Master HPF & LPF
        if cfg.hpf_enabled && cfg.hpf_hz > 20.5 {
            self.hpf
                .set_params(SvfMode::Highpass, cfg.hpf_hz, BUTTERWORTH_Q, 0.0);
        } else {
            self.hpf
                .set_params(SvfMode::Bypass, 20.0, BUTTERWORTH_Q, 0.0);
        }

        if cfg.lpf_enabled && cfg.lpf_hz < self.sample_rate * 0.47 {
            self.lpf
                .set_params(SvfMode::Lowpass, cfg.lpf_hz, BUTTERWORTH_Q, 0.0);
        } else {
            self.lpf
                .set_params(SvfMode::Bypass, 20000.0, BUTTERWORTH_Q, 0.0);
        }

        // 8-Band Parametric EQ
        for (i, peq_band) in self.peq.iter_mut().enumerate().take(MAX_MASTER_PEQ_BANDS) {
            if let Some(band) = cfg.eq_bands.get(i) {
                if band.enabled && band.gain_db.abs() >= 0.01 {
                    let mode = SvfMode::from_str_type(&band.filter_type);
                    peq_band.set_params(mode, band.frequency, band.q, band.gain_db);
                } else {
                    peq_band.set_params(SvfMode::Bypass, 1000.0, 1.0, 0.0);
                }
            } else {
                peq_band.set_params(SvfMode::Bypass, 1000.0, 1.0, 0.0);
            }
        }

        // 31-Band Graphic EQ
        if let Some(geq) = &cfg.graphic_eq31 {
            self.geq31_enabled = geq.enabled;
            if geq.enabled {
                for i in 0..31 {
                    let hz = geq
                        .bands
                        .get(i)
                        .and_then(|b| b.hz.or(b.frequency_hz))
                        .unwrap_or(ISO_31_FREQUENCIES[i]);
                    let gain = geq.bands.get(i).map(|b| b.gain_db).unwrap_or(0.0);
                    if gain.abs() >= 0.01 {
                        self.geq31[i].set_params(SvfMode::Peak, hz, 4.31, gain);
                    } else {
                        self.geq31[i].set_params(SvfMode::Bypass, hz, 4.31, 0.0);
                    }
                }
            }
        } else {
            self.geq31_enabled = false;
        }

        // Bus Compressor
        if let Some(c) = &cfg.compressor {
            self.bus_comp.configure(
                c.enabled,
                c.threshold_db,
                c.ratio,
                c.attack_ms,
                c.release_ms,
                c.makeup_db,
                6.0,
            );
        } else {
            self.bus_comp
                .configure(false, -18.0, 3.0, 12.0, 140.0, 0.0, 6.0);
        }

        // Delay
        self.delay.set_delay_ms(cfg.master_delay_ms);

        // Master True-Peak Limiter
        if let Some(lim) = &cfg.limiter {
            self.limiter
                .configure(lim.enabled, lim.ceiling_db, lim.release_ms);
        } else {
            self.limiter.configure(false, -1.0, 60.0);
        }
    }

    #[inline(always)]
    pub fn last_gr_db(&self) -> f64 {
        if self.bypassed {
            0.0
        } else {
            self.bus_comp.last_gr_db() + self.limiter.last_gr_db()
        }
    }

    #[inline(always)]
    pub fn process_sample(&mut self, in_l: f64, in_r: f64, defer_limiter_to_zone: bool) -> (f64, f64) {
        if self.bypassed {
            // Advance smoothers silently so disabling bypass never jumps
            let _ = self.input_trim.next();
            let _ = self.output_gain.next();
            let _ = self.stereo_width.next();
            // BIT-EXACT WIRE BYPASS: 0.0000000 dB error, 0 deg phase shift!
            return (in_l, in_r);
        }

        let trim = self.input_trim.next();
        let mut l = sanitize(in_l * trim);
        let mut r = sanitize(in_r * trim);

        // Zero-CPU digital-silence fast path (waits until delay + limiter + EQ tails decay!)
        if l.abs() < super::SILENCE_THRESH_F64 && r.abs() < super::SILENCE_THRESH_F64 {
            self.silent_samples = self.silent_samples.saturating_add(1);
            let tail_samples = self.delay.delay_samples() + (0.30 * self.sample_rate) as usize;
            if self.silent_samples > tail_samples
                && self.input_trim.is_settled()
                && self.output_gain.is_settled()
                && self.stereo_width.is_settled()
            {
                if !self.sleeping {
                    self.reset_state();
                    self.sleeping = true;
                }
                return (0.0, 0.0);
            }
        } else {
            self.silent_samples = 0;
            self.sleeping = false;
        }

        (l, r) = self.dc_blocker.process_stereo(l, r);

        if self.hum_enabled {
            for h in &mut self.hum_notches {
                (l, r) = h.process_stereo(l, r);
            }
        }

        (l, r) = self.gate.process_stereo(l, r);
        (l, r) = self.de_esser.process_stereo(l, r);
        (l, r) = self.hpf.process_stereo(l, r);

        for eq in &mut self.peq {
            (l, r) = eq.process_stereo(l, r);
        }

        (l, r) = self.lpf.process_stereo(l, r);

        if self.geq31_enabled {
            for eq in &mut self.geq31 {
                (l, r) = eq.process_stereo(l, r);
            }
        }

        (l, r) = self.bus_comp.process_stereo(l, r);

        // Stereo width Mid/Side matrix (exact bypass when width == 1.0)
        let w = self.stereo_width.next();
        if (w - 1.0).abs() > 1e-4 {
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r) * w;
            l = mid + side;
            r = mid - side;
        }

        (l, r) = self.delay.process_stereo(l, r);

        let out_gain = self.output_gain.next();
        l *= out_gain;
        r *= out_gain;

        // Avoid double-limiting distortion & doubled lookahead latency when the
        // downstream OutputRail64 already runs our mastering 4x TruePeakLimiter64!
        if defer_limiter_to_zone {
            (l, r)
        } else {
            self.limiter.process_stereo(l, r)
        }
    }
}
