//! Channel strip — one console input processing path.
//!
//! Signal order (mirrors channelStripBank.ts):
//! preamp → [dspGate | bypassWire] → HPF → low/mid/high EQ → FX rack →
//! comp → pan → fader → bus. Pre-fader (pre-HPF) meter tap.

use super::dsp::*;
use super::fx::FxRack;
use super::params::InputChannel;

const GAIN_TAU: f32 = 0.015;
const BYPASS_TAU: f32 = 0.01;
const COMP_TAU: f32 = 0.02;

pub struct ChannelStrip {
    pub id: String,
    preamp: Smoother, // linear gain incl. polarity sign
    chain_gate: Smoother, // 1 = DSP path
    bypass_wire: Smoother, // 1 = dry path
    hpf: SmoothBiquad,
    eq_low: SmoothBiquad,
    eq_mid: SmoothBiquad,
    eq_high: SmoothBiquad,
    pub fx: FxRack,
    comp: Compressor,
    panner: StereoPanner,
    fader: Smoother,
    pub meter: Meter,
    comp_gr: f32,
    dsp_bypassed: bool,
    active: bool,
    scratch: Vec<(f32, f32)>,
    dry: Vec<(f32, f32)>,
}

impl ChannelStrip {
    pub fn new(id: String) -> Self {
        let fs = nominal_fs();
        ChannelStrip {
            id,
            preamp: Smoother::new(1.0, GAIN_TAU),
            chain_gate: Smoother::new(1.0, BYPASS_TAU),
            bypass_wire: Smoother::new(0.0, BYPASS_TAU),
            hpf: SmoothBiquad::new(BiquadKind::Highpass, fs, 20.0, BUTTERWORTH_Q_DB, 0.0, true),
            eq_low: SmoothBiquad::new(BiquadKind::Lowshelf, fs, 110.0, 0.71, 0.0, false),
            eq_mid: SmoothBiquad::new(BiquadKind::Peaking, fs, 400.0, 1.4, 0.0, false),
            eq_high: SmoothBiquad::new(BiquadKind::Highshelf, fs, 8000.0, 0.71, 0.0, false),
            fx: FxRack::new(),
            comp: Compressor::new(fs),
            panner: StereoPanner::new(),
            fader: Smoother::new(0.0, GAIN_TAU),
            meter: Meter::with_window(1024),
            comp_gr: 0.0,
            dsp_bypassed: false,
            active: false,
            scratch: Vec::new(),
            dry: Vec::new(),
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

    /// Apply a channel's parameters (control-plane values already trusted).
    #[allow(clippy::too_many_arguments)]
    pub fn apply(&mut self, ch: &InputChannel, any_solo: bool, bridge_strip: bool, dsp_bypassed: bool) {
        let fs = nominal_fs();
        let nyq = fs * 0.48;
        // preamp: (gainDb − 24) + pad(−20) — bridge strips (desktop/pink into ch0) run at unity
        let preamp_db = if bridge_strip {
            if ch.pad_db { -20.0 } else { 0.0 }
        } else {
            (ch.gain_db - 24.0) + if ch.pad_db { -20.0 } else { 0.0 }
        };
        let sign = if ch.polarity_inverted { -1.0 } else { 1.0 };
        self.preamp
            .set_target(db_to_gain_f32(preamp_db as f32) * sign);

        self.dsp_bypassed = dsp_bypassed;
        let hpf_hz = if ch.hpf_hz.is_finite() && ch.hpf_hz > 0.0 {
            ch.hpf_hz.clamp(20.0, nyq as f64)
        } else {
            20.0
        };
        self.hpf.set(hpf_hz as f32, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);

        self.eq_low.set(110.0, 0.71, ch.eq_low_db as f32, GAIN_TAU);
        let mid_f = if ch.eq_mid_freq_hz.is_finite() && ch.eq_mid_freq_hz > 0.0 {
            ch.eq_mid_freq_hz.clamp(80.0, nyq as f64)
        } else {
            400.0
        };
        self.eq_mid.set(mid_f as f32, 1.4, ch.eq_mid_db as f32, GAIN_TAU);
        self.eq_high.set(8000.0, 0.71, ch.eq_high_db as f32, GAIN_TAU);

        let thr = ch.comp_threshold_db.unwrap_or(-18.0).clamp(-60.0, 0.0);
        let ratio = ch.comp_ratio.unwrap_or(3.0).clamp(1.0, 20.0);
        self.comp
            .set_params(thr as f32, 6.0, ratio as f32, 0.008, 0.14, COMP_TAU);
        self.comp.set_enabled(!dsp_bypassed);

        self.panner.set_pan((ch.pan / 100.0) as f32);

        // fader with mute/solo suppression (−47.5 dB kill floor)
        let suppressed = ch.mute || (any_solo && !ch.solo) || ch.fader_db <= -47.5;
        self.fader
            .set_target(if suppressed { 0.0 } else { db_to_gain_f32(ch.fader_db as f32) });

        if let Some(rack) = ch.fx_rack.as_ref() {
            self.fx.apply_state(rack);
        } else {
            let empty = super::params::FxRackState::default();
            self.fx.apply_state(&empty);
        }
    }

    /// Process one ≤128-frame chunk; adds into the bus accumulator.
    ///
    /// Topology note: the JS dry (bypass) wire ran through the SAME panner and
    /// fader as the wet path, so pan/fader keep working while DSP is bypassed.
    /// The mix therefore happens pre-panner.
    pub fn process_into_bus(&mut self, input: &[(f32, f32)], bus: &mut [(f32, f32)], dt: f32) {
        if input.is_empty() {
            return;
        }
        self.preamp.tick(dt);
        self.chain_gate
            .set_target(if self.dsp_bypassed { 0.0 } else { 1.0 });
        self.bypass_wire
            .set_target(if self.dsp_bypassed { 1.0 } else { 0.0 });
        self.chain_gate.tick(dt);
        self.bypass_wire.tick(dt);
        self.hpf.tick(dt);
        self.eq_low.tick(dt);
        self.eq_mid.tick(dt);
        self.eq_high.tick(dt);
        self.comp.tick(dt);
        self.panner.tick(dt);
        self.fader.tick(dt);

        let pre = self.preamp.value();
        let chain = self.chain_gate.value();
        let wire = self.bypass_wire.value();
        let fader = self.fader.value();

        // stage the dry signal (input × preamp) — also the pre-fader meter tap
        self.dry.clear();
        self.dry.reserve(input.len());
        for s in input.iter() {
            self.dry.push((s.0 * pre, s.1 * pre));
        }
        if self.active {
            self.meter.feed(&self.dry);
        }

        // wet chain processes a copy
        self.scratch.clear();
        self.scratch.extend_from_slice(&self.dry);
        if chain > 1e-4 {
            self.hpf.process_block(&mut self.scratch);
            self.eq_low.process_block(&mut self.scratch);
            self.eq_mid.process_block(&mut self.scratch);
            self.eq_high.process_block(&mut self.scratch);
            self.fx.process(&mut self.scratch, dt);
            self.comp.process_block(&mut self.scratch);
            self.comp_gr = -self.comp.reduction_db();
        }
        // bypass crossfade: wet·chain + dry·wire, then pan, then fader
        for i in 0..self.dry.len() {
            let (dl, dr) = self.dry[i];
            let (wl, wr) = self.scratch[i];
            self.dry[i] = (wl * chain + dl * wire, wr * chain + dr * wire);
        }
        self.panner.process_block(&mut self.dry);

        for (i, s) in self.dry.iter().enumerate() {
            if let Some(dst) = bus.get_mut(i) {
                dst.0 += s.0 * fader;
                dst.1 += s.1 * fader;
            }
        }
    }

    pub fn comp_gr_db(&self) -> f32 {
        self.comp_gr
    }
}
