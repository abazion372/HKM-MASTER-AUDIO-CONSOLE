//! 64-Bit (`f64`) Console Channel Strip (`ChannelStrip64`).
//!
//! Signal chain (DSP active):
//!   Input (L, R) ─▶ Preamp/Pad/Polarity ─▶ Pre-Fader Meter
//!                ─▶ 64-bit SVF HPF ─▶ 3-Band SVF Tone EQ
//!                ─▶ NoiseGate64 ─▶ VCA Compressor64
//!                ─▶ Constant-Power Stereo Pan ─▶ Smoothed Fader ─▶ Bus Sum
//!
//! Signal chain (`dsp_bypass == true` — True Wire Bypass):
//!   Input (L, R) ─▶ Pure Unity (or safe fader attenuation ≤ 0 dB / Mute) ─▶ Bus Sum
//!   Zero preamp boost, zero filters, zero compression, zero coloration.

use std::f64::consts::FRAC_PI_2;

use crate::audio_engine::params::NativeChannelParam;

use super::dynamics::{Compressor64, NoiseGate64};
use super::svf::{StereoSvf64, SvfMode, BUTTERWORTH_Q};
use super::{db_to_lin, lin_to_db, sanitize, SmoothParam};

#[derive(Clone, Debug)]
pub struct ChannelStrip64 {
    sample_rate: f64,
    preamp_gain: SmoothParam,
    fader_gain: SmoothParam,
    bypass_fader_gain: SmoothParam,
    pan_l: SmoothParam,
    pan_r: SmoothParam,
    hpf: StereoSvf64,
    eq_low: StereoSvf64,
    eq_mid: StereoSvf64,
    eq_high: StereoSvf64,
    gate: NoiseGate64,
    comp: Compressor64,
    /// True when the strip is muted/off and contributes zero energy.
    suppressed: bool,
    /// True when routed to Main PA bus.
    main_pa_assign: bool,
    /// True when an actual live input stream is bound to this strip.
    pub input_connected: bool,
    // Running block meter accumulators (reset after telemetry harvest)
    rms_sum_sq: f64,
    rms_samples: u64,
    peak_lin: f64,
    comp_gr_db: f64,
}

impl ChannelStrip64 {
    pub fn new(sample_rate: f64) -> Self {
        let sr = sample_rate.max(8000.0);
        Self {
            sample_rate: sr,
            preamp_gain: SmoothParam::new(1.0, 0.010, sr),
            fader_gain: SmoothParam::new(0.0, 0.010, sr),
            bypass_fader_gain: SmoothParam::new(0.0, 0.010, sr),
            pan_l: SmoothParam::new(1.0, 0.010, sr),
            pan_r: SmoothParam::new(1.0, 0.010, sr),
            hpf: StereoSvf64::new(sr),
            eq_low: StereoSvf64::new(sr),
            eq_mid: StereoSvf64::new(sr),
            eq_high: StereoSvf64::new(sr),
            gate: NoiseGate64::new(sr),
            comp: Compressor64::new(sr, None),
            suppressed: true,
            main_pa_assign: true,
            input_connected: false,
            rms_sum_sq: 0.0,
            rms_samples: 0,
            peak_lin: 0.0,
            comp_gr_db: 0.0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let sr = sample_rate.max(8000.0);
        self.sample_rate = sr;
        self.preamp_gain.set_time_constant(0.010, sr);
        self.fader_gain.set_time_constant(0.010, sr);
        self.bypass_fader_gain.set_time_constant(0.010, sr);
        self.pan_l.set_time_constant(0.010, sr);
        self.pan_r.set_time_constant(0.010, sr);
        self.hpf.set_sample_rate(sr);
        self.eq_low.set_sample_rate(sr);
        self.eq_mid.set_sample_rate(sr);
        self.eq_high.set_sample_rate(sr);
        self.gate.set_sample_rate(sr);
        self.comp.set_sample_rate(sr);
    }

    pub fn reset_state(&mut self) {
        self.hpf.reset();
        self.eq_low.reset();
        self.eq_mid.reset();
        self.eq_high.reset();
        self.gate.reset();
        self.comp.reset();
        self.rms_sum_sq = 0.0;
        self.rms_samples = 0;
        self.peak_lin = 0.0;
        self.comp_gr_db = 0.0;
    }

    pub fn snap_smoothers(&mut self) {
        let p = self.preamp_gain.target();
        self.preamp_gain.snap(p);
        let f = self.fader_gain.target();
        self.fader_gain.snap(f);
        let b = self.bypass_fader_gain.target();
        self.bypass_fader_gain.snap(b);
        let pl = self.pan_l.target();
        self.pan_l.snap(pl);
        let pr = self.pan_r.target();
        self.pan_r.snap(pr);
    }

    pub fn apply_param(
        &mut self,
        ch: &NativeChannelParam,
        any_solo: bool,
        is_bridge_strip: bool,
    ) {
        let sign = if ch.polarity_inverted { -1.0 } else { 1.0 };
        let pad = if ch.pad_db { -20.0 } else { 0.0 };

        // Honest unity calibration:
        // - In desktop-audio & pink-noise bridge modes, CH1 stays at true 0.0 dB unity.
        // - On normal strips, knob 24 dB = 0.0 dB digital unity (matching the console silkscreen).
        let preamp_db = if is_bridge_strip {
            pad
        } else {
            (ch.gain_db - 24.0).clamp(-36.0, 36.0) + pad
        };
        self.preamp_gain.set_target(db_to_lin(preamp_db) * sign);

        // HPF: 20 Hz = true bypass; >21 Hz engages 64-bit Butterworth HPF
        if ch.hpf_hz > 21.0 {
            self.hpf
                .set_params(SvfMode::Highpass, ch.hpf_hz, BUTTERWORTH_Q, 0.0);
        } else {
            self.hpf
                .set_params(SvfMode::Bypass, 20.0, BUTTERWORTH_Q, 0.0);
        }

        // 3-band channel tone EQ (zero-gain bands automatically bypass!)
        self.eq_low
            .set_params(SvfMode::LowShelf, 110.0, BUTTERWORTH_Q, ch.eq_low_db);
        self.eq_mid
            .set_params(SvfMode::Peak, ch.eq_mid_freq_hz.clamp(80.0, 12000.0), 1.4, ch.eq_mid_db);
        self.eq_high
            .set_params(SvfMode::HighShelf, 8000.0, BUTTERWORTH_Q, ch.eq_high_db);

        // Strip noise gate: only engage when operator raises threshold above -47.5 dB
        // (default -48 dB stays transparently open so soft worship passages never cut out).
        let gate_active = ch.gate_threshold_db > -47.5;
        self.gate.configure(gate_active, ch.gate_threshold_db, -24.0);

        // Strip transparent VCA compressor: disabled cleanly if threshold >= -0.5 dB or ratio <= 1.05
        let comp_active = ch.comp_threshold_db < -0.5 && ch.comp_ratio > 1.05;
        self.comp.configure(
            comp_active,
            ch.comp_threshold_db,
            ch.comp_ratio,
            8.0,
            140.0,
            0.0,
            6.0,
        );

        // Balance/Pan law: exact (1.0, 1.0) unity at center so stereo feeds stay bit-exact!
        let pan = (ch.pan / 100.0).clamp(-1.0, 1.0);
        if pan.abs() < 0.005 {
            self.pan_l.set_target(1.0);
            self.pan_r.set_target(1.0);
        } else if pan > 0.0 {
            self.pan_l.set_target(((1.0 - pan) * FRAC_PI_2).sin());
            self.pan_r.set_target(1.0);
        } else {
            self.pan_l.set_target(1.0);
            self.pan_r.set_target(((1.0 + pan) * FRAC_PI_2).sin());
        }

        self.main_pa_assign = ch.main_pa_assign.unwrap_or(true);
        self.suppressed = ch.mute || (any_solo && !ch.solo) || ch.fader_db <= -47.5;

        let fader_lin = if self.suppressed {
            0.0
        } else {
            db_to_lin(ch.fader_db.clamp(-48.0, 10.0))
        };
        self.fader_gain.set_target(fader_lin);

        // In True Wire Bypass mode: muted/pulled-down channels remain quiet/attenuated,
        // while any active channel at >= 0 dB passes at EXACT 1.0000000 unity (zero boost clipping!).
        let bypass_lin = if self.suppressed {
            0.0
        } else {
            fader_lin.min(1.0)
        };
        self.bypass_fader_gain.set_target(bypass_lin);
    }

    #[inline(always)]
    pub fn is_routed_to_main(&self) -> bool {
        self.main_pa_assign
    }

    /// Process a single stereo sample through this channel strip.
    /// When `dsp_bypass == true`, executes a mathematically clean unity wire path
    /// (zero preamp boost, zero filters, zero compressor, zero coloration).
    #[inline(always)]
    pub fn process_sample(&mut self, in_l: f64, in_r: f64, dsp_bypass: bool) -> (f64, f64) {
        let raw_l = sanitize(in_l);
        let raw_r = sanitize(in_r);

        if dsp_bypass {
            // Advance smoothers so un-bypassing never jumps
            let _ = self.preamp_gain.next();
            let _ = self.fader_gain.next();
            let _ = self.pan_l.next();
            let _ = self.pan_r.next();
            let g = self.bypass_fader_gain.next();

            // Meter raw input signal cleanly
            self.rms_sum_sq += 0.5 * (raw_l * raw_l + raw_r * raw_r);
            self.rms_samples += 1;
            let pk = raw_l.abs().max(raw_r.abs());
            if pk > self.peak_lin {
                self.peak_lin = pk;
            }
            self.comp_gr_db = 0.0;

            if g == 0.0 {
                return (0.0, 0.0);
            }
            if (g - 1.0).abs() < 1e-12 {
                // Bit-exact unity passthrough!
                return (raw_l, raw_r);
            }
            return (raw_l * g, raw_r * g);
        }

        let pre = self.preamp_gain.next();
        let mut l = raw_l * pre;
        let mut r = raw_r * pre;

        // Pre-fader input meter (post-preamp, matching real hardware consoles)
        self.rms_sum_sq += 0.5 * (l * l + r * r);
        self.rms_samples += 1;
        let pk = l.abs().max(r.abs());
        if pk > self.peak_lin {
            self.peak_lin = pk;
        }

        let fader = self.fader_gain.next();
        let _ = self.bypass_fader_gain.next();
        let pl = self.pan_l.next();
        let pr = self.pan_r.next();

        if fader <= 1e-9 && self.suppressed {
            self.comp_gr_db = 0.0;
            return (0.0, 0.0);
        }

        (l, r) = self.hpf.process_stereo(l, r);
        (l, r) = self.eq_low.process_stereo(l, r);
        (l, r) = self.eq_mid.process_stereo(l, r);
        (l, r) = self.eq_high.process_stereo(l, r);
        (l, r) = self.gate.process_stereo(l, r);
        (l, r) = self.comp.process_stereo(l, r);
        self.comp_gr_db = self.comp.last_gr_db();

        (l * pl * fader, r * pr * fader)
    }

    /// Harvest and reset running RMS / Peak / Comp-GR meters.
    pub fn harvest_meters(&mut self) -> (f64, f64, f64) {
        let rms_db = if self.rms_samples > 0 {
            lin_to_db((self.rms_sum_sq / self.rms_samples as f64).sqrt()).clamp(-96.0, 6.0)
        } else {
            -96.0
        };
        let peak_db = lin_to_db(self.peak_lin).clamp(-96.0, 6.0);
        let gr = self.comp_gr_db;
        self.rms_sum_sq = 0.0;
        self.rms_samples = 0;
        self.peak_lin = 0.0;
        (rms_db, peak_db, gr)
    }
}
