//! Master DSP chain — the full Stage 2/3 signal path ported from
//! `masterDspGraph.ts`:
//!
//! bus → inputGain(trim×polarity) → [pre meter] → chainGate → subSonic →
//! humNotch×3 → AGC → Gate → Standby → DeEsser → HPF → 8×PEQ → LPF →
//! autoRumble → autoMud → surgical×4 → Comp → makeup → Limiter → Delay →
//! Width → GEQ31 → 3-way LR24 crossover → masterOut → SafetyLimiter → [post]
//! plus a true-bypass wire (chainGate 0 / bypassWire 1, τ 10 ms).
//!
//! Analyzer-driven nodes (AGC/gate/standby/de-esser/rumble/mud/notches) get
//! their targets from the watchdog thread through `AdaptiveTargets`; the
//! chain smooths them with the exact τ constants the JS analyzer used.

use super::dsp::*;
use super::params::{DspConfig, EqFilterType};

const GAIN_TAU: f32 = 0.015;
const BYPASS_TAU: f32 = 0.01;
const COMP_TAU: f32 = 0.02;
const LIM_TAU: f32 = 0.01;

pub const ISO_31_FREQUENCIES: [f32; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

/// Adaptive (analyzer-driven) control targets, refreshed by the watchdog.
#[derive(Clone, Copy, Debug)]
pub struct AdaptiveTargets {
    pub agc_gain: f32,
    pub gate_gain: f32,
    pub standby_gain: f32,
    pub de_ess_cut_db: f32,
    pub rumble_hz: f32,
    pub mud_cut_db: f32,
    pub notch_freq_hz: [f32; 4],
    pub notch_cut_db: [f32; 4],
    /// Quality-gate master attenuation (dB, ≤ 0).
    pub quality_attenuation_db: f32,
}

impl Default for AdaptiveTargets {
    fn default() -> Self {
        AdaptiveTargets {
            agc_gain: 1.0,
            gate_gain: 1.0,
            standby_gain: 1.0,
            de_ess_cut_db: 0.0,
            rumble_hz: 18.0,
            mud_cut_db: 0.0,
            notch_freq_hz: [1000.0; 4],
            notch_cut_db: [0.0; 4],
            quality_attenuation_db: 0.0,
        }
    }
}

pub struct MasterChain {
    // head
    input_gain: Smoother,
    chain_gate: Smoother,
    bypass_wire: Smoother,
    // clean standby / protection front
    subsonic: SmoothBiquad,
    hum_notches: [SmoothBiquad; 3],
    hum_notch_on: bool,
    agc_gain: Smoother,
    gate_gain: Smoother,
    standby_gain: Smoother,
    de_esser: SmoothBiquad,
    // master EQ
    hpf: SmoothBiquad,
    eq: Vec<SmoothBiquad>,
    lpf: SmoothBiquad,
    auto_rumble: SmoothBiquad,
    auto_mud: SmoothBiquad,
    surgical: Vec<SmoothBiquad>,
    // dynamics
    comp: Compressor,
    makeup: Smoother,
    limiter: Compressor,
    master_delay: DelayLine,
    width: WidthMatrix,
    // graphic EQ insert
    eq31: Vec<SmoothBiquad>,
    eq31_active: bool,
    // 3-way crossover
    xover_sub_hpf: SmoothBiquad,
    xover_super_bass: SmoothBiquad,
    xover_sub_lp1: SmoothBiquad,
    xover_sub_lp2: SmoothBiquad,
    xover_sub_delay: DelayLine,
    xover_sub_gain: Smoother,
    xover_mid_hp1: SmoothBiquad,
    xover_mid_hp2: SmoothBiquad,
    xover_mid_lp1: SmoothBiquad,
    xover_mid_lp2: SmoothBiquad,
    xover_mid_delay: DelayLine,
    xover_mid_gain: Smoother,
    xover_high_hp1: SmoothBiquad,
    xover_high_hp2: SmoothBiquad,
    xover_high_delay: DelayLine,
    xover_high_gain: Smoother,
    xover_active: bool,
    xover_bypass_gain: Smoother,
    // tail
    master_out: Smoother,
    base_master_gain: f32,
    safety: Compressor,
    // meters
    pub pre_meter: Meter,
    pub post_meter: Meter,
    pub post_l_meter: Meter,
    pub post_r_meter: Meter,
    // scratch
    wet: Vec<(f32, f32)>,
    sub_out: Vec<(f32, f32)>,
    mid_out: Vec<(f32, f32)>,
    high_out: Vec<(f32, f32)>,
}

impl MasterChain {
    pub fn new() -> Self {
        let fs = nominal_fs();
        let mk = |kind, f, q, g, q_db| SmoothBiquad::new(kind, fs, f, q, g, q_db);
        MasterChain {
            input_gain: Smoother::new(1.0, GAIN_TAU),
            chain_gate: Smoother::new(1.0, BYPASS_TAU),
            bypass_wire: Smoother::new(0.0, BYPASS_TAU),
            subsonic: mk(BiquadKind::Highpass, 18.0, BUTTERWORTH_Q_DB, 0.0, true),
            hum_notches: [
                mk(BiquadKind::Notch, 60.0, 14.0, 0.0, false),
                mk(BiquadKind::Notch, 120.0, 14.0, 0.0, false),
                mk(BiquadKind::Notch, 180.0, 14.0, 0.0, false),
            ],
            hum_notch_on: false,
            agc_gain: Smoother::new(1.0, 0.04),
            gate_gain: Smoother::new(1.0, 0.015),
            standby_gain: Smoother::new(1.0, 0.015),
            de_esser: mk(BiquadKind::Peaking, 6200.0, 2.8, 0.0, false),
            hpf: mk(BiquadKind::Highpass, 95.0, BUTTERWORTH_Q_DB, 0.0, true),
            eq: (0..8)
                .map(|_| mk(BiquadKind::Peaking, 1000.0, 1.0, 0.0, false))
                .collect(),
            lpf: mk(BiquadKind::Lowpass, 18500.0, BUTTERWORTH_Q_DB, 0.0, true),
            auto_rumble: mk(BiquadKind::Highpass, 18.0, BUTTERWORTH_Q_DB, 0.0, true),
            auto_mud: mk(BiquadKind::Peaking, 220.0, 2.0, 0.0, false),
            surgical: (0..4)
                .map(|_| mk(BiquadKind::Peaking, 1000.0, 18.0, 0.0, false))
                .collect(),
            comp: Compressor::new(fs),
            makeup: Smoother::new(1.0, GAIN_TAU),
            limiter: Compressor::new(fs),
            master_delay: DelayLine::new(fs, 0.5),
            width: WidthMatrix::new(),
            eq31: ISO_31_FREQUENCIES
                .iter()
                .map(|f| mk(BiquadKind::Peaking, *f, 4.31, 0.0, false))
                .collect(),
            eq31_active: false,
            xover_sub_hpf: mk(BiquadKind::Highpass, 28.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_super_bass: mk(BiquadKind::Peaking, 63.0, 2.5, 0.0, false),
            xover_sub_lp1: mk(BiquadKind::Lowpass, 80.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_sub_lp2: mk(BiquadKind::Lowpass, 80.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_sub_delay: DelayLine::new(fs, 0.05),
            xover_sub_gain: Smoother::new(0.0, GAIN_TAU),
            xover_mid_hp1: mk(BiquadKind::Highpass, 80.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_mid_hp2: mk(BiquadKind::Highpass, 80.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_mid_lp1: mk(BiquadKind::Lowpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_mid_lp2: mk(BiquadKind::Lowpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_mid_delay: DelayLine::new(fs, 0.05),
            xover_mid_gain: Smoother::new(0.0, GAIN_TAU),
            xover_high_hp1: mk(BiquadKind::Highpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_high_hp2: mk(BiquadKind::Highpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_high_delay: DelayLine::new(fs, 0.02),
            xover_high_gain: Smoother::new(0.0, GAIN_TAU),
            xover_active: false,
            xover_bypass_gain: Smoother::new(1.0, GAIN_TAU),
            master_out: Smoother::new(1.0, GAIN_TAU),
            base_master_gain: 1.0,
            safety: Compressor::new(fs),
            pre_meter: Meter::with_window(4096),
            post_meter: Meter::with_window(4096),
            post_l_meter: Meter::with_window(1024),
            post_r_meter: Meter::with_window(1024),
            wet: Vec::new(),
            sub_out: Vec::new(),
            mid_out: Vec::new(),
            high_out: Vec::new(),
        }
    }

    /// Apply the master DSP configuration (control plane).
    pub fn apply(&mut self, dsp: &DspConfig) {
        let fs = nominal_fs();
        let nyq = fs * 0.48;

        // bypass crossfade + input trim
        self.chain_gate.set_target(if dsp.bypassed { 0.0 } else { 1.0 });
        self.bypass_wire.set_target(if dsp.bypassed { 1.0 } else { 0.0 });
        let trim = if dsp.bypassed {
            1.0
        } else {
            super::params::db_to_linear(dsp.input_trim_db) as f32
                * if dsp.polarity_inverted { -1.0 } else { 1.0 }
        };
        self.input_gain.set_target(if trim.is_finite() { trim } else { 1.0 });

        // clean standby front
        let dc_hz = if dsp.clean_standby.dc_blocker_enabled { 18.0 } else { 5.0 };
        self.subsonic.set(dc_hz, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        let base = match dsp.clean_standby.mains_hum_notch.as_str() {
            "50hz" => 50.0,
            "60hz" => 60.0,
            _ => 0.0,
        };
        self.hum_notch_on = base > 0.0 && !dsp.bypassed;
        for (i, n) in self.hum_notches.iter_mut().enumerate() {
            n.set(base * (i + 1) as f32, 14.0, 0.0, GAIN_TAU);
        }

        // de-esser static freq (gain is dynamic)
        let de_f = dsp.de_esser.frequency_hz.clamp(2000.0, nyq as f64) as f32;
        self.de_esser.set(de_f, 2.8, 0.0, GAIN_TAU);

        // master HPF/LPF
        let hpf_hz = if dsp.hpf_enabled {
            dsp.hpf_hz.clamp(20.0, nyq as f64) as f32
        } else {
            10.0
        };
        self.hpf.set(hpf_hz, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        let lpf_hz = if dsp.lpf_enabled {
            dsp.lpf_hz.clamp(200.0, nyq as f64) as f32
        } else {
            nyq
        };
        self.lpf.set(lpf_hz, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);

        // 8-band PEQ (mono-linked, like the JS graph)
        for (i, band) in self.eq.iter_mut().enumerate() {
            if let Some(b) = dsp.eq_bands.get(i) {
                let kind = match b.type_ {
                    EqFilterType::Peaking => BiquadKind::Peaking,
                    EqFilterType::Lowshelf => BiquadKind::Lowshelf,
                    EqFilterType::Highshelf => BiquadKind::Highshelf,
                    EqFilterType::Highpass => BiquadKind::Highpass,
                    EqFilterType::Lowpass => BiquadKind::Lowpass,
                };
                let f = b.frequency.clamp(20.0, nyq as f64) as f32;
                let q = b.q.clamp(0.1, 24.0) as f32;
                let g = if b.enabled && !dsp.bypassed { b.gain_db as f32 } else { 0.0 };
                // type changes are instant in WebAudio; re-design immediately
                band.filter.coeffs = BiquadCoeffs::design(kind, fs, f, q, g, false);
                band.kind = kind;
                band.q_db_units = false;
                band.set(f, q, g, GAIN_TAU);
            } else {
                band.set(1000.0, 1.0, 0.0, GAIN_TAU);
            }
        }

        // dynamics
        let c = &dsp.compressor;
        let comp_on = c.enabled && !dsp.bypassed;
        self.comp.set_enabled(comp_on);
        if comp_on {
            self.comp.set_params(
                c.threshold_db.clamp(-60.0, 0.0) as f32,
                30.0, // WebAudio default knee (JS never set it)
                c.ratio.clamp(1.0, 20.0) as f32,
                (c.attack_ms / 1000.0).clamp(0.001, 0.5) as f32,
                (c.release_ms / 1000.0).clamp(0.01, 1.0) as f32,
                COMP_TAU,
            );
            self.makeup
                .set_target(db_to_gain_f32(c.makeup_db as f32));
        } else {
            self.comp.set_params(0.0, 30.0, 1.0, 0.003, 0.25, COMP_TAU);
            self.makeup.set_target(1.0);
        }

        let l = &dsp.limiter;
        let lim_on = l.enabled && !dsp.bypassed;
        self.limiter.set_enabled(lim_on);
        self.limiter.set_params(
            if lim_on { l.ceiling_db.min(0.0) as f32 } else { 0.0 },
            0.0,
            20.0,
            0.001,
            (l.release_ms / 1000.0).clamp(0.01, 0.5) as f32,
            LIM_TAU,
        );

        self.master_delay
            .set_delay_sec((dsp.master_delay_ms / 1000.0).clamp(0.0, 0.45) as f32, LIM_TAU);

        self.width.set_width(dsp.stereo_width as f32);

        // GEQ31 — spliced only when enabled and non-flat
        let geq = &dsp.graphic_eq31;
        let any_band = geq
            .bands
            .iter()
            .any(|b| b.gain_db.abs() >= 0.05);
        self.eq31_active = geq.enabled && any_band && !dsp.bypassed;
        for (i, band) in self.eq31.iter_mut().enumerate() {
            let g = if self.eq31_active {
                geq.bands
                    .get(i)
                    .map(|b| b.gain_db.clamp(-12.0, 12.0) as f32)
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            band.set(ISO_31_FREQUENCIES[i], 4.31, g, GAIN_TAU);
        }

        // 3-way crossover
        let x = &dsp.crossover;
        self.xover_active = x.enabled && !dsp.bypassed;
        let sub_to_mid = x.sub_to_mid_hz.clamp(40.0, (nyq as f64) * 0.4) as f32;
        let mid_to_high = x.mid_to_high_hz.clamp((sub_to_mid + 200.0) as f64, nyq as f64) as f32;
        self.xover_sub_hpf.set(28.0, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_sub_lp1.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_sub_lp2.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_mid_hp1.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_mid_hp2.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_mid_lp1.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_mid_lp2.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_high_hp1.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_high_hp2.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        // super bass voicing
        let sb = x.super_bass.unwrap_or_default();
        let (sb_f, sb_q) = match sb.mode {
            0 => (63.0f32, 2.5f32), // punch-808
            1 => (40.0, 1.8),       // subharmonic
            _ => (45.0, 1.8),       // deep-sub
        };
        let sb_gain = if sb.enabled { sb.boost_db as f32 } else { 0.0 };
        self.xover_super_bass.set(sb_f, sb_q, sb_gain, GAIN_TAU);
        let infra = if sb.sub_infrasound_hpf_hz > 0.0 {
            sb.sub_infrasound_hpf_hz as f32
        } else {
            28.0
        };
        self.xover_sub_hpf.set(infra, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);

        let any_solo = x.sub.solo || x.mid.solo || x.high.solo;
        let band_gain = |b: &super::params::CrossoverBandConfig| -> f32 {
            let muted = b.mute || (any_solo && !b.solo);
            let g = if muted {
                0.0
            } else {
                db_to_gain_f32(b.gain_db as f32)
            };
            g * if b.polarity_inverted { -1.0 } else { 1.0 }
        };
        self.xover_sub_gain
            .set_target(if self.xover_active { band_gain(&x.sub) } else { 0.0 });
        self.xover_mid_gain
            .set_target(if self.xover_active { band_gain(&x.mid) } else { 0.0 });
        self.xover_high_gain
            .set_target(if self.xover_active { band_gain(&x.high) } else { 0.0 });
        self.xover_bypass_gain
            .set_target(if self.xover_active { 0.0 } else { 1.0 });
        self.xover_sub_delay
            .set_delay_sec((x.sub.delay_ms / 1000.0).clamp(0.0, 0.045) as f32, GAIN_TAU);
        self.xover_mid_delay
            .set_delay_sec((x.mid.delay_ms / 1000.0).clamp(0.0, 0.045) as f32, GAIN_TAU);
        self.xover_high_delay
            .set_delay_sec((x.high.delay_ms / 1000.0).clamp(0.0, 0.02) as f32, GAIN_TAU);

        // master out (quality-gate attenuation is applied on top dynamically)
        self.base_master_gain =
            db_to_gain_f32(dsp.master_output_gain_db.clamp(-36.0, 6.0) as f32);
        self.master_out.set_target(self.base_master_gain);

        // safety limiter stays armed at −0.3 dBFS (or the ceiling if lower)
        let safety_thr = if dsp.limiter.enabled {
            (-0.3f32).min(dsp.limiter.ceiling_db as f32)
        } else {
            -0.3
        };
        self.safety.set_enabled(true);
        self.safety.set_params(safety_thr, 0.0, 20.0, 0.001, 0.05, LIM_TAU);
    }

    /// Process one ≤128-frame chunk: bus in → master out.
    pub fn process(
        &mut self,
        bus: &[(f32, f32)],
        out: &mut [(f32, f32)],
        dt: f32,
        adaptive: &AdaptiveTargets,
    ) {
        if bus.is_empty() {
            return;
        }
        // tick all smoothers
        self.input_gain.tick(dt);
        self.chain_gate.tick(dt);
        self.bypass_wire.tick(dt);
        self.subsonic.tick(dt);
        for n in self.hum_notches.iter_mut() {
            n.tick(dt);
        }
        self.agc_gain.set_target(adaptive.agc_gain);
        self.gate_gain.set_target(adaptive.gate_gain);
        self.standby_gain.set_target(adaptive.standby_gain);
        self.agc_gain.tick(dt);
        self.gate_gain.tick(dt);
        self.standby_gain.tick(dt);
        self.de_esser
            .set_gain_only(adaptive.de_ess_cut_db, 0.02);
        self.de_esser.tick(dt);
        self.hpf.tick(dt);
        for b in self.eq.iter_mut() {
            b.tick(dt);
        }
        self.lpf.tick(dt);
        self.auto_rumble
            .set_freq_only(adaptive.rumble_hz.max(10.0), 0.06);
        self.auto_rumble.tick(dt);
        self.auto_mud.set_gain_only(adaptive.mud_cut_db, 0.05);
        self.auto_mud.tick(dt);
        for (i, s) in self.surgical.iter_mut().enumerate() {
            s.set(adaptive.notch_freq_hz[i].min(nominal_fs() * 0.45), 18.0, adaptive.notch_cut_db[i], 0.02);
            s.tick(dt);
        }
        self.comp.tick(dt);
        self.makeup.tick(dt);
        self.limiter.tick(dt);
        self.master_delay.tick(dt);
        self.width.tick(dt);
        for b in self.eq31.iter_mut() {
            b.tick(dt);
        }
        self.xover_sub_hpf.tick(dt);
        self.xover_super_bass.tick(dt);
        self.xover_sub_lp1.tick(dt);
        self.xover_sub_lp2.tick(dt);
        self.xover_sub_delay.tick(dt);
        self.xover_sub_gain.tick(dt);
        self.xover_mid_hp1.tick(dt);
        self.xover_mid_hp2.tick(dt);
        self.xover_mid_lp1.tick(dt);
        self.xover_mid_lp2.tick(dt);
        self.xover_mid_delay.tick(dt);
        self.xover_mid_gain.tick(dt);
        self.xover_high_hp1.tick(dt);
        self.xover_high_hp2.tick(dt);
        self.xover_high_delay.tick(dt);
        self.xover_high_gain.tick(dt);
        self.xover_bypass_gain.tick(dt);
        self.master_out.set_target(
            self.base_master_gain * db_to_gain_f32(adaptive.quality_attenuation_db),
        );
        self.master_out.tick(dt);
        self.safety.tick(dt);

        // ---- wet chain ----
        let trim = self.input_gain.value();
        self.wet.clear();
        self.wet.reserve(bus.len());
        for s in bus.iter() {
            self.wet.push((s.0 * trim, s.1 * trim));
        }

        let chain = self.chain_gate.value();
        if chain > 1e-4 {
            self.subsonic.process_block(&mut self.wet);
            if self.hum_notch_on {
                for n in self.hum_notches.iter_mut() {
                    n.process_block(&mut self.wet);
                }
            }
            let agc = self.agc_gain.value();
            let gate = self.gate_gain.value();
            let standby = self.standby_gain.value();
            for s in self.wet.iter_mut() {
                *s = (s.0 * agc * gate * standby, s.1 * agc * gate * standby);
            }
            self.de_esser.process_block(&mut self.wet);
            self.hpf.process_block(&mut self.wet);
            for b in self.eq.iter_mut() {
                b.process_block(&mut self.wet);
            }
            self.lpf.process_block(&mut self.wet);
            self.auto_rumble.process_block(&mut self.wet);
            self.auto_mud.process_block(&mut self.wet);
            for s in self.surgical.iter_mut() {
                s.process_block(&mut self.wet);
            }
            self.comp.process_block(&mut self.wet);
            let makeup = self.makeup.value();
            for s in self.wet.iter_mut() {
                *s = (s.0 * makeup, s.1 * makeup);
            }
            self.limiter.process_block(&mut self.wet);
            self.master_delay.process_block(&mut self.wet);
            self.width.process_block(&mut self.wet);
            if self.eq31_active {
                for b in self.eq31.iter_mut() {
                    b.process_block(&mut self.wet);
                }
            }
            if self.xover_active {
                self.process_crossover(dt);
            }
        }

        // ---- bypass mix + tail ----
        let wire = self.bypass_wire.value();
        let bypass_leg = self.xover_bypass_gain.value();
        let master = self.master_out.value();
        let xg_sub = self.xover_sub_gain.value();
        let xg_mid = self.xover_mid_gain.value();
        let xg_high = self.xover_high_gain.value();
        for (i, s) in bus.iter().enumerate() {
            let (wl, wr) = self.wet[i];
            let dry_bypass = (s.0 * trim, s.1 * trim);
            let mut l = wl * chain + dry_bypass.0 * wire;
            let mut r = wr * chain + dry_bypass.1 * wire;
            if self.xover_active {
                l = l * bypass_leg
                    + self.sub_out[i].0 * xg_sub
                    + self.mid_out[i].0 * xg_mid
                    + self.high_out[i].0 * xg_high;
                r = r * bypass_leg
                    + self.sub_out[i].1 * xg_sub
                    + self.mid_out[i].1 * xg_mid
                    + self.high_out[i].1 * xg_high;
            }
            self.wet[i] = (l * master, r * master);
        }
        self.safety.process_block(&mut self.wet);

        for (i, s) in self.wet.iter().enumerate() {
            if let Some(dst) = out.get_mut(i) {
                *dst = *s;
            }
        }
        // post meters
        self.post_meter.feed(&self.wet);
        for s in self.wet.iter() {
            self.post_l_meter.push_sample(s.0);
            self.post_r_meter.push_sample(s.1);
        }
    }

    fn process_crossover(&mut self, _dt: f32) {
        let n = self.wet.len();
        self.sub_out.clear();
        self.sub_out.resize(n, (0.0, 0.0));
        self.mid_out.clear();
        self.mid_out.resize(n, (0.0, 0.0));
        self.high_out.clear();
        self.high_out.resize(n, (0.0, 0.0));
        self.sub_out.copy_from_slice(&self.wet);
        self.mid_out.copy_from_slice(&self.wet);
        self.high_out.copy_from_slice(&self.wet);
        self.xover_sub_hpf.process_block(&mut self.sub_out);
        self.xover_super_bass.process_block(&mut self.sub_out);
        self.xover_sub_lp1.process_block(&mut self.sub_out);
        self.xover_sub_lp2.process_block(&mut self.sub_out);
        self.xover_sub_delay.process_block(&mut self.sub_out);
        self.xover_mid_hp1.process_block(&mut self.mid_out);
        self.xover_mid_hp2.process_block(&mut self.mid_out);
        self.xover_mid_lp1.process_block(&mut self.mid_out);
        self.xover_mid_lp2.process_block(&mut self.mid_out);
        self.xover_mid_delay.process_block(&mut self.mid_out);
        self.xover_high_hp1.process_block(&mut self.high_out);
        self.xover_high_hp2.process_block(&mut self.high_out);
        self.xover_high_delay.process_block(&mut self.high_out);
    }

    pub fn pre_meter_feed(&mut self, bus: &[(f32, f32)]) {
        self.pre_meter.feed(bus);
    }

    pub fn comp_reduction_db(&self) -> f32 {
        -self.comp.reduction_db()
    }

    pub fn limiter_reduction_db(&self) -> f32 {
        -self.limiter.reduction_db()
    }
}
