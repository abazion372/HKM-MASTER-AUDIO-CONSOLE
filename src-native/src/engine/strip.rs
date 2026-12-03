//! Channel strip — one console input processing path.
//!
//! Signal order (DSP active):
//!   preamp (per-sample smoothed) → [pre-fader meter] → HPF (bypassed <=21 Hz)
//!   → 3-band 64-bit SVF EQ (0 dB bands skipped) → FX rack → 64-bit VCA Comp
//!   → per-sample stereo pan → per-sample fader → bus sum.
//!
//! True Wire Bypass (`dsp_bypassed == true`):
//!   Smooth 10 ms crossfade to pure unity wire (zero preamp boost clipping,
//!   zero EQ/HPF/comp coloration, still honoring mute/solo/fader attenuation <= 0 dB).

use super::dsp::*;
use super::fx::FxRack;
use super::params::InputChannel;

const GAIN_TAU: f32 = 0.015;
const BYPASS_TAU: f32 = 0.010;
const COMP_TAU: f32 = 0.020;

pub struct ChannelStrip {
    pub id: String,
    preamp: Smoother,      // linear gain incl. polarity sign
    chain_gate: Smoother,  // 1 = DSP path
    bypass_wire: Smoother, // 1 = dry wire path
    hpf: SmoothBiquad,
    eq_low: SmoothBiquad,
    eq_mid: SmoothBiquad,
    eq_high: SmoothBiquad,
    pub fx: FxRack,
    comp: Compressor,
    comp_makeup: Smoother,
    panner: StereoPanner,
    fader: Smoother,
    bypass_fader: Smoother,
    pub meter: Meter,
    comp_gr: f32,
    pub pfl_active: bool,
    pub assign_main: bool,
    dyn_pre_eq: bool,
    order_xfade_pos: usize,
    order_xfade_len: usize,
    order_prev: Vec<(f32, f32)>,
    dsp_bypassed: bool,
    was_in_fast_bypass: bool,
    active: bool,
    silent_samples: usize,
    sleeping: bool,
    scratch: Vec<(f32, f32)>,
    dry: Vec<(f32, f32)>,
}

impl ChannelStrip {
    pub fn new(id: String) -> Self {
        let fs = nominal_fs();
        let mut hpf = SmoothBiquad::new(BiquadKind::Highpass, fs, 20.0, BUTTERWORTH_Q_DB, 0.0, true);
        hpf.snap_bypassed(true);
        // 80 Hz sidechain HPF (matches master/mix-bus comps): bass-heavy channels
        // (kick, bass DI, desktop-audio bridge) no longer modulate full-band gain
        // at note rate — the classic channel-compressor PA bass-pumping failure.
        let mut comp = Compressor::new_with_sidechain_hpf(fs, Some(80.0));
        comp.set_auto_makeup(false);
        ChannelStrip {
            id,
            preamp: Smoother::new(1.0, GAIN_TAU),
            chain_gate: Smoother::new(1.0, BYPASS_TAU),
            bypass_wire: Smoother::new(0.0, BYPASS_TAU),
            hpf,
            eq_low: SmoothBiquad::new(BiquadKind::Lowshelf, fs, 110.0, 0.71, 0.0, false),
            eq_mid: SmoothBiquad::new(BiquadKind::Peaking, fs, 400.0, 1.4, 0.0, false),
            eq_high: SmoothBiquad::new(BiquadKind::Highshelf, fs, 8000.0, 0.71, 0.0, false),
            fx: FxRack::new(),
            comp,
            comp_makeup: Smoother::new(1.0, COMP_TAU),
            panner: StereoPanner::new(),
            fader: Smoother::new(0.0, GAIN_TAU),
            bypass_fader: Smoother::new(0.0, GAIN_TAU),
            meter: Meter::with_window(1024),
            comp_gr: 0.0,
            pfl_active: false,
            assign_main: true,
            dyn_pre_eq: false,
            order_xfade_pos: 0,
            order_xfade_len: 0,
            order_prev: Vec::with_capacity(256),
            dsp_bypassed: false,
            was_in_fast_bypass: false,
            active: false,
            silent_samples: 0,
            sleeping: false,
            scratch: Vec::with_capacity(256),
            dry: Vec::with_capacity(256),
        }
    }

    pub fn set_active(&mut self, active: bool) {
        if !active && self.active {
            self.meter.reset();
        }
        self.active = active;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn set_dsp_bypass(&mut self, bypassed: bool) {
        self.dsp_bypassed = bypassed;
    }

    /// Apply a channel's parameters (control-plane values).
    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &mut self,
        ch: &InputChannel,
        any_solo: bool,
        bridge_strip: bool,
        dsp_bypassed: bool,
    ) {
        self.apply_with_groups(ch, any_solo, false, bridge_strip, dsp_bypassed);
    }

    /// Apply channel parameters with explicit Solo-In-Place / Mute-Group control.
    /// NOTE: `any_sip_solo` MUST be `false` during normal PFL/Cue mode so engaging PFL
    /// never suppresses other channels on the Main PA mix (`HKM-001`).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_with_groups(
        &mut self,
        ch: &InputChannel,
        any_sip_solo: bool,
        mute_group_muted: bool,
        bridge_strip: bool,
        dsp_bypassed: bool,
    ) {
        let fs = nominal_fs();
        let nyq = fs * 0.48;
        let gain_db = if ch.gain_db.is_finite() { ch.gain_db } else { 24.0 };
        // preamp: (gainDb - 24) + pad(-20) — bridge strips (desktop/pink into ch0) stay at unity
        let preamp_db = if bridge_strip {
            if ch.pad_db { -20.0 } else { 0.0 }
        } else {
            (gain_db - 24.0).clamp(-36.0, 36.0) + if ch.pad_db { -20.0 } else { 0.0 }
        };
        let sign = if ch.polarity_inverted { -1.0 } else { 1.0 };
        self.preamp
            .set_target(db_to_gain_f32(preamp_db as f32) * sign);

        self.pfl_active = ch.solo;
        self.assign_main = ch.assign_main.unwrap_or(true);
        self.dsp_bypassed = dsp_bypassed;
        let hpf_hz = if ch.hpf_hz.is_finite() && ch.hpf_hz > 21.0 {
            ch.hpf_hz.clamp(21.0, nyq as f64)
        } else {
            20.0
        };
        self.hpf.set_bypassed(hpf_hz <= 21.0);
        self.hpf.set(hpf_hz as f32, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);

        let eq_low_db = if ch.eq_low_db.is_finite() { ch.eq_low_db.clamp(-18.0, 18.0) } else { 0.0 };
        let eq_mid_db = if ch.eq_mid_db.is_finite() { ch.eq_mid_db.clamp(-18.0, 18.0) } else { 0.0 };
        let eq_high_db = if ch.eq_high_db.is_finite() { ch.eq_high_db.clamp(-18.0, 18.0) } else { 0.0 };

        self.eq_low.set(110.0, 0.71, eq_low_db as f32, GAIN_TAU);
        let mid_f = if ch.eq_mid_freq_hz.is_finite() && ch.eq_mid_freq_hz > 0.0 {
            ch.eq_mid_freq_hz.clamp(80.0, nyq as f64)
        } else {
            400.0
        };
        self.eq_mid.set(mid_f as f32, 1.4, eq_mid_db as f32, GAIN_TAU);
        self.eq_high.set(8000.0, 0.71, eq_high_db as f32, GAIN_TAU);

        let thr = ch.comp_threshold_db.unwrap_or(-18.0).clamp(-60.0, 0.0);
        let ratio = ch.comp_ratio.unwrap_or(3.0).clamp(1.0, 20.0);
        let atk_s = (ch.comp_attack_ms.unwrap_or(12.0) / 1000.0).clamp(0.0005, 0.5);
        let rel_s = (ch.comp_release_ms.unwrap_or(140.0) / 1000.0).clamp(0.010, 2.0);
        let makeup_db = ch.comp_makeup_db.unwrap_or(0.0).clamp(-12.0, 18.0);
        let auto_makeup = ch.comp_auto_makeup.unwrap_or(false);
        // Strip compressor ONLY runs when explicitly enabled so full-range music,
        // desktop audio, and virtual-cable feeds are NEVER silently squashed!
        // Auto-makeup defaults to FALSE so set threshold & ratio match textbook curves (HKM-011).
        let comp_needed =
            !dsp_bypassed && ch.comp_enabled.unwrap_or(false) && thr < -0.5 && ratio > 1.05;
        self.comp.set_auto_makeup(auto_makeup);
        self.comp
            .set_params(thr as f32, 2.0, ratio as f32, atk_s as f32, rel_s as f32, COMP_TAU);
        self.comp.set_enabled(comp_needed);
        self.comp_makeup.set_target(if comp_needed {
            db_to_gain_f32(makeup_db as f32)
        } else {
            1.0
        });
        if self.dyn_pre_eq != ch.dyn_pre_eq {
            self.dyn_pre_eq = ch.dyn_pre_eq;
            if self.active && !dsp_bypassed {
                self.order_xfade_pos = 0;
                self.order_xfade_len = ((fs * 0.011).round() as usize).clamp(128, 1024);
            }
        }

        let pan = if ch.pan.is_finite() { ch.pan / 100.0 } else { 0.0 };
        self.panner.set_pan(pan as f32);

        // fader with mute / mute-group / optional SIP solo suppression (-47.5 dB kill floor)
        let fader_db = if ch.fader_db.is_finite() { ch.fader_db } else { -48.0 };
        let suppressed =
            ch.mute || mute_group_muted || (any_sip_solo && !ch.solo) || fader_db <= -47.5;
        let fader_lin = if suppressed {
            0.0
        } else {
            db_to_gain_f32(fader_db.clamp(-48.0, 10.0) as f32)
        };
        self.fader.set_target(fader_lin);
        // In Wire Bypass mode, cap at exact 1.0 unity so positive fader trim cannot clip the DAC.
        self.bypass_fader
            .set_target(if suppressed { 0.0 } else { fader_lin.min(1.0) });

        if let Some(rack) = ch.fx_rack.as_ref() {
            self.fx.apply_state(rack);
        } else {
            let empty = super::params::FxRackState::default();
            self.fx.apply_state(&empty);
        }
    }

    /// Reset dynamic/filter internal integrators cleanly after an unwind fault (`N-1`).
    pub fn reset_state(&mut self) {
        self.hpf.reset_and_snap();
        self.eq_low.reset_and_snap();
        self.eq_mid.reset_and_snap();
        self.eq_high.reset_and_snap();
        self.comp.reset_state();
        self.meter.reset();
        self.comp_gr = 0.0;
        self.silent_samples = 0;
    }

    /// Process one <=128-frame chunk with per-sample smoothing (zero zipper noise!);
    /// adds directly into the stereo bus accumulator.
    pub fn process_into_bus(&mut self, input: &[(f32, f32)], bus: &mut [(f32, f32)], dt: f32) {
        self.process_into_bus_with_taps(input, bus, None, None, dt);
    }

    /// Process one <=128-frame chunk into `bus` AND optionally capture this strip's
    /// exact post-fader stereo output into `strip_tap` (for `N x M` Matrix Routing!).
    pub fn process_into_bus_with_tap(
        &mut self,
        input: &[(f32, f32)],
        bus: &mut [(f32, f32)],
        strip_tap: Option<&mut Vec<(f32, f32)>>,
        dt: f32,
    ) {
        self.process_into_bus_with_taps(input, bus, strip_tap, None, dt);
    }

    /// Full strip processor supporting `bus` (Main L/R if `assign_main`), `strip_tap`
    /// (for Matrix & Mix Bus sends), and pre-fader `cue_bus` (for PFL headphone cue!).
    pub fn process_into_bus_with_taps(
        &mut self,
        input: &[(f32, f32)],
        bus: &mut [(f32, f32)],
        mut strip_tap: Option<&mut Vec<(f32, f32)>>,
        mut cue_bus: Option<&mut [(f32, f32)]>,
        dt: f32,
    ) {
        if let Some(tap) = strip_tap.as_mut() {
            tap.clear();
            tap.resize(input.len(), (0.0, 0.0));
        }
        if input.is_empty() {
            return;
        }
        let fs = nominal_fs() as f64;
        self.chain_gate
            .set_target(if self.dsp_bypassed { 0.0 } else { 1.0 });
        self.bypass_wire
            .set_target(if self.dsp_bypassed { 1.0 } else { 0.0 });

        let a_pre = self.preamp.sample_alpha(fs);
        let a_chain = self.chain_gate.sample_alpha(fs);
        let a_wire = self.bypass_wire.sample_alpha(fs);
        let a_fad = self.fader.sample_alpha(fs);
        let a_bfad = self.bypass_fader.sample_alpha(fs);

        // Zero-CPU digital-silence fast path (never truncates FX/reverb/filter tails!)
        if block_peak_abs(input) < SILENCE_THRESH {
            self.silent_samples = self.silent_samples.saturating_add(input.len());
            let tail_sec = if self.fx.has_active_tail() { 2.2 } else { 0.25 };
            let tail_samples = (tail_sec * fs) as usize;
            if self.silent_samples > tail_samples
                && self.preamp.is_settled()
                && self.chain_gate.is_settled()
                && self.bypass_wire.is_settled()
                && self.fader.is_settled()
                && self.bypass_fader.is_settled()
            {
                if !self.sleeping {
                    self.hpf.reset_and_snap();
                    self.eq_low.reset_and_snap();
                    self.eq_mid.reset_and_snap();
                    self.eq_high.reset_and_snap();
                    self.comp.reset_state();
                    self.sleeping = true;
                }
                if self.active {
                    self.meter.feed_silence(input.len());
                }
                self.comp_gr = 0.0;
                return;
            }
        } else {
            self.silent_samples = 0;
            self.sleeping = false;
        }

        // Fast pure-wire bypass path once settled (zero EQ/comp/preamp boost CPU!)
        if self.dsp_bypassed
            && self.chain_gate.is_settled()
            && self.chain_gate.value_f64() < 1e-6
            && self.bypass_wire.is_settled()
        {
            self.was_in_fast_bypass = true;
            self.dry.clear();
            for (i, &(in_l, in_r)) in input.iter().enumerate() {
                let rl = sanitize_f32(in_l);
                let rr = sanitize_f32(in_r);
                // Keep smoothers warm so leaving bypass never jumps
                let _ = self.preamp.next_sample(a_pre);
                let _ = self.fader.next_sample(a_fad);
                let bf = self.bypass_fader.next_sample(a_bfad) as f32;
                self.dry.push((rl, rr));
                let ol = rl * bf;
                let or = rr * bf;
                if let Some(tap) = strip_tap.as_mut() {
                    if let Some(slot) = tap.get_mut(i) {
                        *slot = (ol, or);
                    }
                }
                if let Some(dst) = bus.get_mut(i) {
                    dst.0 += ol;
                    dst.1 += or;
                }
            }
            if self.active {
                self.meter.feed(&self.dry);
            }
            if self.pfl_active {
                if let Some(cue) = cue_bus.as_mut() {
                    for (dst, &(rl, rr)) in cue.iter_mut().zip(self.dry.iter()) {
                        dst.0 += rl;
                        dst.1 += rr;
                    }
                }
            }
            self.comp_gr = 0.0;
            return;
        }

        // Leaving fast bypass: flush frozen filter/compressor states cleanly BEFORE
        // crossfading wet in from 0.000 (eliminates 100% of un-bypass pops/scratches!)
        if self.was_in_fast_bypass {
            self.was_in_fast_bypass = false;
            self.hpf.reset_and_snap();
            self.eq_low.reset_and_snap();
            self.eq_mid.reset_and_snap();
            self.eq_high.reset_and_snap();
            self.comp.reset_state();
        }

        self.hpf.tick(dt);
        self.eq_low.tick(dt);
        self.eq_mid.tick(dt);
        self.eq_high.tick(dt);
        self.comp.tick(dt);

        // Stage 1: per-sample smoothed preamp into `scratch` (wet) and raw into `dry` (wire)
        self.dry.clear();
        self.scratch.clear();
        for &(in_l, in_r) in input.iter() {
            let rl = sanitize_f32(in_l);
            let rr = sanitize_f32(in_r);
            let pre = self.preamp.next_sample(a_pre) as f32;
            self.dry.push((rl, rr));
            self.scratch.push((rl * pre, rr * pre));
        }
        if self.active {
            // Pre-fader meter tap (post-preamp, matching hardware consoles)
            self.meter.feed(&self.scratch);
        }
        // Pre-fader PFL / Cue tap (post-preamp & polarity, independent of mute/fader!)
        if self.pfl_active {
            if let Some(cue) = cue_bus.as_mut() {
                for (dst, &(pl, pr)) in cue.iter_mut().zip(self.scratch.iter()) {
                    dst.0 += pl;
                    dst.1 += pr;
                }
            }
        }

        // Skip wet DSP + pan completely if fader is fully muted & settled
        if self.fader.is_settled()
            && self.fader.value_f64() <= 1e-7
            && self.bypass_fader.is_settled()
            && self.bypass_fader.value_f64() <= 1e-7
        {
            self.comp_gr = 0.0;
            return;
        }

        // Stage 2: Wet 64-bit SVF HPF -> (EQ/FX <-> Dynamics order selectable, click-free!) -> Per-sample Pan
        self.hpf.process_block(&mut self.scratch);
        let order_fading = self.order_xfade_len > 0 && self.order_xfade_pos < self.order_xfade_len;
        if order_fading {
            self.order_prev.clear();
            self.order_prev.extend_from_slice(&self.scratch);
        }
        let apply_comp_makeup = |scratch: &mut [(f32, f32)], mk: &mut Smoother, fs_f64: f64| {
            if !mk.is_settled() || (mk.value_f64() - 1.0).abs() > 1e-6 {
                let a_mk = mk.sample_alpha(fs_f64);
                for (l, r) in scratch.iter_mut() {
                    let g = mk.next_sample(a_mk) as f32;
                    *l *= g;
                    *r *= g;
                }
            }
        };
        if self.dyn_pre_eq {
            self.comp.process_block(&mut self.scratch);
            apply_comp_makeup(&mut self.scratch, &mut self.comp_makeup, fs);
            self.eq_low.process_block(&mut self.scratch);
            self.eq_mid.process_block(&mut self.scratch);
            self.eq_high.process_block(&mut self.scratch);
            self.fx.process(&mut self.scratch, dt);
        } else {
            self.eq_low.process_block(&mut self.scratch);
            self.eq_mid.process_block(&mut self.scratch);
            self.eq_high.process_block(&mut self.scratch);
            self.fx.process(&mut self.scratch, dt);
            self.comp.process_block(&mut self.scratch);
            apply_comp_makeup(&mut self.scratch, &mut self.comp_makeup, fs);
        }
        if order_fading {
            let len_f = self.order_xfade_len as f32;
            for (s, &(pl, pr)) in self.scratch.iter_mut().zip(self.order_prev.iter()) {
                if self.order_xfade_pos < self.order_xfade_len {
                    let t = (self.order_xfade_pos as f32 / len_f).clamp(0.0, 1.0);
                    let w = 0.5 * (1.0 - (std::f32::consts::PI * t).cos());
                    s.0 = pl * (1.0 - w) + s.0 * w;
                    s.1 = pr * (1.0 - w) + s.1 * w;
                    self.order_xfade_pos += 1;
                } else {
                    break;
                }
            }
            if self.order_xfade_pos >= self.order_xfade_len {
                self.order_xfade_len = 0;
            }
        }
        self.comp_gr = -self.comp.reduction_db();
        self.panner.process_block(&mut self.scratch);

        // Stage 3: Per-sample smoothed bypass crossfade + fader into bus sum (ZERO zipper!)
        for i in 0..self.dry.len() {
            let ch_g = self.chain_gate.next_sample(a_chain);
            let wr_g = self.bypass_wire.next_sample(a_wire);
            let fad = self.fader.next_sample(a_fad);
            let bfad = self.bypass_fader.next_sample(a_bfad);
            let (dl, dr) = self.dry[i];
            let (wl, wr) = self.scratch[i];
            let out_l = ((wl as f64) * ch_g * fad + (dl as f64) * wr_g * bfad) as f32;
            let out_r = ((wr as f64) * ch_g * fad + (dr as f64) * wr_g * bfad) as f32;
            if let Some(tap) = strip_tap.as_mut() {
                if let Some(slot) = tap.get_mut(i) {
                    *slot = (out_l, out_r);
                }
            }
            if self.assign_main {
                if let Some(dst) = bus.get_mut(i) {
                    dst.0 += out_l;
                    dst.1 += out_r;
                }
            }
        }
    }

    pub fn comp_gr_db(&self) -> f32 {
        self.comp_gr
    }
}
