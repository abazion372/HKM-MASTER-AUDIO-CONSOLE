//! Master DSP chain — Stage 2/3 64-bit studio signal path:
//!
//!   bus ─▶ inputGain (per-sample smoothed) ─▶ [pre meter] ─▶ subsonic DC blocker
//!       ─▶ optional 50/60 Hz true notches ─▶ AGC / Gate / Standby (per-sample)
//!       ─▶ Dynamic De-Esser ─▶ Master HPF ─▶ 8× 64-bit SVF PEQ ─▶ Master LPF
//!       ─▶ Auto-Rumble / Auto-Mud / 4× Surgical Notches
//!       ─▶ 64-bit Soft-Knee Bus Comp (80 Hz SC HPF) ─▶ Makeup (per-sample)
//!       ─▶ Zero-Off-By-One Delay ─▶ Stereo Width (per-sample)
//!       ─▶ 31-Band Graphic EQ ─▶ Optional 3-Way LR24 Crossover
//!       ─▶ Master Output Gain (per-sample)
//!       ─▶ Mastering 4× True-Peak Limiter (deferred to OutputRail when active
//!          so we NEVER double- or triple-limit!)
//!       ─▶ Smooth 10 ms True Wire Bypass crossfade ─▶ [post meters]

use super::afs::AFS_MAX_FILTERS;
use super::clarity::ClarityKitchen;
use super::dsp::*;
use super::params::{DspConfig, EqFilterType};

const GAIN_TAU: f32 = 0.015;
const BYPASS_TAU: f32 = 0.012;
const COMP_TAU: f32 = 0.020;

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
    pub afs_freq_hz: [f32; AFS_MAX_FILTERS],
    pub afs_cut_db: [f32; AFS_MAX_FILTERS],
    pub afs_q: [f32; AFS_MAX_FILTERS],
    /// Quality-gate master attenuation (dB, <= 0).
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
            afs_freq_hz: [1000.0; AFS_MAX_FILTERS],
            afs_cut_db: [0.0; AFS_MAX_FILTERS],
            afs_q: [28.8; AFS_MAX_FILTERS],
            quality_attenuation_db: 0.0,
        }
    }
}

pub struct MasterChain {
    // head
    bypassed: bool,
    was_in_fast_bypass: bool,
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
    afs_notches: Vec<SmoothBiquad>,
    // HKM Clarity Kitchen (64-bit studio & broadcast enhancer)
    clarity: ClarityKitchen,
    // dynamics
    comp: Compressor,
    makeup: Smoother,
    master_delay: DelayLine,
    width: WidthMatrix,
    // graphic EQ insert
    eq31: Vec<SmoothBiquad>,
    eq31_active: bool,
    // 3-way crossover (phase-coherent LR24 with all-pass alignment on sub!)
    xover_sub_hpf: SmoothBiquad,
    xover_super_bass: SmoothBiquad,
    xover_sub_lp1: SmoothBiquad,
    xover_sub_lp2: SmoothBiquad,
    xover_sub_ap: SmoothBiquad,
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
    limiter: TruePeakLimiter,
    // meters
    pub pre_meter: Meter,
    pub post_meter: Meter,
    pub post_l_meter: Meter,
    pub post_r_meter: Meter,
    // pre-allocated scratch buffers (zero heap allocs in process())
    wet: Vec<(f32, f32)>,
    sub_out: Vec<(f32, f32)>,
    mid_out: Vec<(f32, f32)>,
    high_out: Vec<(f32, f32)>,
    silent_samples: usize,
    sleeping: bool,
}

impl MasterChain {
    pub fn new() -> Self {
        let fs = nominal_fs();
        let mk = |kind, f, q, g, q_db| SmoothBiquad::new(kind, fs, f, q, g, q_db);
        let mut subsonic = mk(BiquadKind::Highpass, 18.0, BUTTERWORTH_Q_DB, 0.0, true);
        subsonic.snap_bypassed(true);
        let mut hpf = mk(BiquadKind::Highpass, 20.0, BUTTERWORTH_Q_DB, 0.0, true);
        hpf.snap_bypassed(true);
        let mut lpf = mk(BiquadKind::Lowpass, 20000.0, BUTTERWORTH_Q_DB, 0.0, true);
        lpf.snap_bypassed(true);
        let mut auto_rumble = mk(BiquadKind::Highpass, 18.0, BUTTERWORTH_Q_DB, 0.0, true);
        auto_rumble.snap_bypassed(true);
        let mut xover_sub_hpf = mk(BiquadKind::Highpass, 28.0, BUTTERWORTH_Q_DB, 0.0, true);
        xover_sub_hpf.snap_bypassed(true);

        MasterChain {
            bypassed: false,
            was_in_fast_bypass: false,
            input_gain: Smoother::new(1.0, GAIN_TAU),
            chain_gate: Smoother::new(1.0, BYPASS_TAU),
            bypass_wire: Smoother::new(0.0, BYPASS_TAU),
            subsonic,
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
            hpf,
            eq: (0..8)
                .map(|_| mk(BiquadKind::Peaking, 1000.0, 1.0, 0.0, false))
                .collect(),
            lpf,
            auto_rumble,
            auto_mud: mk(BiquadKind::Peaking, 220.0, 2.0, 0.0, false),
            surgical: (0..4)
                .map(|_| mk(BiquadKind::Peaking, 1000.0, 14.0, 0.0, false))
                .collect(),
            afs_notches: (0..AFS_MAX_FILTERS)
                .map(|_| mk(BiquadKind::Peaking, 1000.0, 28.8, 0.0, false))
                .collect(),
            clarity: ClarityKitchen::new(fs),
            // 80 Hz sidechain HPF prevents sub-bass from pumping midrange vocals
            comp: Compressor::new_with_sidechain_hpf(fs, Some(80.0)),
            makeup: Smoother::new(1.0, GAIN_TAU),
            master_delay: DelayLine::new_preallocated(fs, 2.0),
            width: WidthMatrix::new(),
            eq31: ISO_31_FREQUENCIES
                .iter()
                .map(|f| mk(BiquadKind::Peaking, *f, 4.31, 0.0, false))
                .collect(),
            eq31_active: false,
            xover_sub_hpf,
            xover_super_bass: mk(BiquadKind::Peaking, 63.0, 2.5, 0.0, false),
            xover_sub_lp1: mk(BiquadKind::Lowpass, 80.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_sub_lp2: mk(BiquadKind::Lowpass, 80.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_sub_ap: mk(BiquadKind::Allpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_sub_delay: DelayLine::new(fs, 0.2),
            xover_sub_gain: Smoother::new(0.0, GAIN_TAU),
            xover_mid_hp1: mk(BiquadKind::Highpass, 80.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_mid_hp2: mk(BiquadKind::Highpass, 80.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_mid_lp1: mk(BiquadKind::Lowpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_mid_lp2: mk(BiquadKind::Lowpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_mid_delay: DelayLine::new(fs, 0.2),
            xover_mid_gain: Smoother::new(0.0, GAIN_TAU),
            xover_high_hp1: mk(BiquadKind::Highpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_high_hp2: mk(BiquadKind::Highpass, 2500.0, BUTTERWORTH_Q_DB, 0.0, true),
            xover_high_delay: DelayLine::new(fs, 0.2),
            xover_high_gain: Smoother::new(0.0, GAIN_TAU),
            xover_active: false,
            xover_bypass_gain: Smoother::new(1.0, GAIN_TAU),
            master_out: Smoother::new(1.0, GAIN_TAU),
            base_master_gain: 1.0,
            limiter: TruePeakLimiter::new(fs),
            pre_meter: Meter::with_window(4096),
            post_meter: Meter::with_window(4096),
            post_l_meter: Meter::with_window(1024),
            post_r_meter: Meter::with_window(1024),
            wet: Vec::with_capacity(256),
            sub_out: Vec::with_capacity(256),
            mid_out: Vec::with_capacity(256),
            high_out: Vec::with_capacity(256),
            silent_samples: 0,
            sleeping: false,
        }
    }

    pub fn is_bypassed(&self) -> bool {
        self.bypassed
    }

    /// Apply the master DSP configuration cleanly (NEVER slams filter coeffs!).
    pub fn apply(&mut self, dsp: &DspConfig) {
        let fs = nominal_fs();
        let nyq = fs * 0.48;

        self.bypassed = dsp.bypassed;
        self.chain_gate
            .set_target(if dsp.bypassed { 0.0 } else { 1.0 });
        self.bypass_wire
            .set_target(if dsp.bypassed { 1.0 } else { 0.0 });
        let trim = if dsp.bypassed {
            1.0
        } else {
            super::params::db_to_linear(dsp.input_trim_db) as f32
                * if dsp.polarity_inverted { -1.0 } else { 1.0 }
        };
        self.input_gain
            .set_target(if trim.is_finite() { trim } else { 1.0 });

        // Clean Standby front (true bypass when disabled)
        let dc_on = dsp.clean_standby.dc_blocker_enabled && !dsp.bypassed;
        self.subsonic.set_bypassed(!dc_on);
        if dc_on {
            self.subsonic.set(18.0, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        }

        let base = match dsp.clean_standby.mains_hum_notch.to_ascii_lowercase().as_str() {
            "50hz" => 50.0,
            "60hz" => 60.0,
            _ => 0.0,
        };
        self.hum_notch_on = base > 0.0 && !dsp.bypassed;
        if self.hum_notch_on {
            for (i, n) in self.hum_notches.iter_mut().enumerate() {
                n.set_bypassed(false);
                n.set(base * (i + 1) as f32, 14.0, 0.0, GAIN_TAU);
            }
        } else {
            for n in self.hum_notches.iter_mut() {
                n.set_bypassed(true);
            }
        }

        // De-esser static center frequency (dynamic cut applied smoothly in process())
        let de_f = dsp.de_esser.frequency_hz.clamp(2000.0, nyq as f64) as f32;
        self.de_esser.set_freq_only(de_f, GAIN_TAU);

        // Master HPF / LPF (genuine zero-phase bypass when disabled)
        let hpf_on = dsp.hpf_enabled && dsp.hpf_hz > 20.5 && !dsp.bypassed;
        self.hpf.set_bypassed(!hpf_on);
        if hpf_on {
            let hpf_hz = dsp.hpf_hz.clamp(20.0, nyq as f64) as f32;
            self.hpf.set(hpf_hz, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        }

        let lpf_on = dsp.lpf_enabled && dsp.lpf_hz < (nyq as f64 * 0.98) && !dsp.bypassed;
        self.lpf.set_bypassed(!lpf_on);
        if lpf_on {
            let lpf_hz = dsp.lpf_hz.clamp(200.0, nyq as f64) as f32;
            self.lpf.set(lpf_hz, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        }

        // 8-band Parametric EQ — FIXED: NEVER slam coeffs directly! Let SmoothBiquad glide!
        for (i, band) in self.eq.iter_mut().enumerate() {
            if let Some(b) = dsp.eq_bands.get(i) {
                let kind = match b.type_ {
                    EqFilterType::Peaking => BiquadKind::Peaking,
                    EqFilterType::Lowshelf => BiquadKind::Lowshelf,
                    EqFilterType::Highshelf => BiquadKind::Highshelf,
                    EqFilterType::Highpass => BiquadKind::Highpass,
                    EqFilterType::Lowpass => BiquadKind::Lowpass,
                    EqFilterType::Notch => BiquadKind::Notch,
                    EqFilterType::Allpass => BiquadKind::Allpass,
                };
                let f = b.frequency.clamp(20.0, nyq as f64) as f32;
                let q = b.q.clamp(0.1, 24.0) as f32;
                let g = if b.enabled && !dsp.bypassed {
                    b.gain_db.clamp(-24.0, 24.0) as f32
                } else {
                    0.0
                };
                let is_cut_filter = matches!(
                    kind,
                    BiquadKind::Highpass
                        | BiquadKind::Lowpass
                        | BiquadKind::Notch
                        | BiquadKind::Allpass
                );
                band.set_bypassed(is_cut_filter && (!b.enabled || dsp.bypassed));
                band.set_kind(kind, false);
                band.set(f, q, g, GAIN_TAU);
            } else {
                band.set_bypassed(false);
                band.set_kind(BiquadKind::Peaking, false);
                band.set(1000.0, 1.0, 0.0, GAIN_TAU);
            }
        }

        // HKM Clarity Kitchen (64-bit studio/broadcast clarity & richness engine)
        self.clarity.apply(&dsp.clarity, dsp.bypassed);

        // Bus Compressor (transparent 64-bit RMS+Peak VCA with 80 Hz SC HPF)
        let c = &dsp.compressor;
        let comp_on = c.enabled && !dsp.bypassed && c.ratio > 1.02;
        self.comp.set_enabled(comp_on);
        if comp_on {
            self.comp.set_params(
                c.threshold_db.clamp(-60.0, 0.0) as f32,
                8.0,
                c.ratio.clamp(1.0, 20.0) as f32,
                (c.attack_ms / 1000.0).clamp(0.001, 0.5) as f32,
                (c.release_ms / 1000.0).clamp(0.01, 2.0) as f32,
                COMP_TAU,
            );
            self.makeup
                .set_target(db_to_gain_f32(c.makeup_db.clamp(-12.0, 18.0) as f32));
        } else {
            self.comp.set_params(0.0, 8.0, 1.0, 0.012, 0.14, COMP_TAU);
            self.makeup.set_target(1.0);
        }

        // Master Time-Align Delay (0..2000 ms, zero-off-by-one at 0 ms, click-free cosine crossfade)
        self.master_delay
            .set_delay_sec((dsp.master_delay_ms / 1000.0).clamp(0.0, 2.0) as f32, 0.025);

        // Stereo Width
        self.width.set_width(dsp.stereo_width as f32);

        // 31-Band Graphic EQ — skipped completely when flat or disabled
        let geq = &dsp.graphic_eq31;
        let any_band = geq.bands.iter().any(|b| b.gain_db.abs() >= 0.05);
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

        // 3-Way Active Crossover
        let x = &dsp.crossover;
        self.xover_active = x.enabled && !dsp.bypassed;
        let sub_to_mid = x.sub_to_mid_hz.clamp(40.0, (nyq as f64) * 0.4) as f32;
        let mid_to_high = x
            .mid_to_high_hz
            .clamp((sub_to_mid + 200.0) as f64, nyq as f64) as f32;
        self.xover_sub_lp1.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_sub_lp2.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_sub_ap.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_mid_hp1.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_mid_hp2.set(sub_to_mid, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_mid_lp1.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_mid_lp2.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_high_hp1.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
        self.xover_high_hp2.set(mid_to_high, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);

        let sb = x.super_bass.unwrap_or_default();
        let (sb_f, sb_q) = match sb.mode {
            0 => (63.0f32, 2.5f32),
            1 => (40.0, 1.8),
            _ => (45.0, 1.8),
        };
        let sb_gain = if sb.enabled { sb.boost_db.clamp(-12.0, 12.0) as f32 } else { 0.0 };
        self.xover_super_bass.set(sb_f, sb_q, sb_gain, GAIN_TAU);
        let infra_on = sb.enabled && sb.sub_infrasound_hpf_hz > 15.0;
        self.xover_sub_hpf.set_bypassed(!infra_on);
        if infra_on {
            let infra = sb.sub_infrasound_hpf_hz.clamp(15.0, 80.0) as f32;
            self.xover_sub_hpf.set(infra, BUTTERWORTH_Q_DB, 0.0, GAIN_TAU);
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
        self.xover_sub_gain
            .set_target(if self.xover_active { band_gain(&x.sub) } else { 0.0 });
        self.xover_mid_gain
            .set_target(if self.xover_active { band_gain(&x.mid) } else { 0.0 });
        self.xover_high_gain
            .set_target(if self.xover_active { band_gain(&x.high) } else { 0.0 });
        self.xover_bypass_gain
            .set_target(if self.xover_active { 0.0 } else { 1.0 });
        self.xover_sub_delay
            .set_delay_sec((x.sub.delay_ms / 1000.0).clamp(0.0, 0.2) as f32, 0.025);
        self.xover_mid_delay
            .set_delay_sec((x.mid.delay_ms / 1000.0).clamp(0.0, 0.2) as f32, 0.025);
        self.xover_high_delay
            .set_delay_sec((x.high.delay_ms / 1000.0).clamp(0.0, 0.2) as f32, 0.025);

        // Master output gain (per-sample smoothed)
        // Clamp extended to +12 dB to match the console UI (the old +6 dB engine clamp
        // left the top half of the BUS OUT knob dead — operators cranked it for nothing).
        self.base_master_gain =
            db_to_gain_f32(dsp.master_output_gain_db.clamp(-36.0, 12.0) as f32);
        self.master_out.set_target(self.base_master_gain);

        // Single clean mastering True-Peak Limiter (0.00 ms out-of-box when zero_latency = true!)
        let l = &dsp.limiter;
        self.limiter.set_zero_latency(l.zero_latency);
        let ceil = if l.enabled {
            l.ceiling_db.clamp(-24.0, -0.3) as f32
        } else {
            -0.3
        };
        let rel = if l.enabled {
            l.release_ms.clamp(40.0, 500.0) as f32
        } else {
            80.0
        };
        // Creative DSP bypass NEVER turns off protective peak limiting!
        self.limiter.configure(l.enabled, ceil, rel);
    }

    /// Process one <=128-frame chunk: bus in -> master out.
    /// When `defer_limiter_to_zone` is true, final true-peak brickwall limiting
    /// is performed ONLY once at the downstream OutputRail (post-ampGain) so we
    /// never double-limit or double lookahead latency!
    pub fn process(
        &mut self,
        bus: &[(f32, f32)],
        out: &mut [(f32, f32)],
        dt: f32,
        adaptive: &AdaptiveTargets,
        defer_limiter_to_zone: bool,
    ) {
        if bus.is_empty() {
            return;
        }
        let fs = nominal_fs() as f64;
        let a_in = self.input_gain.sample_alpha(fs);
        let a_chain = self.chain_gate.sample_alpha(fs);
        let a_wire = self.bypass_wire.sample_alpha(fs);
        let a_agc = self.agc_gain.sample_alpha(fs);
        let a_gate = self.gate_gain.sample_alpha(fs);
        let a_stby = self.standby_gain.sample_alpha(fs);
        let a_mk = self.makeup.sample_alpha(fs);
        let a_mout = self.master_out.sample_alpha(fs);

        // Zero-CPU digital-silence fast path (waits until all delay, crossover,
        // Clarity Kitchen, and limiter tails decay completely to 0.0!)
        let n_out = bus.len().min(out.len());
        if block_peak_abs(bus) < SILENCE_THRESH {
            self.silent_samples = self.silent_samples.saturating_add(bus.len());
            let max_delay = self
                .master_delay
                .max_active_delay_sec()
                .max(self.xover_sub_delay.max_active_delay_sec())
                .max(self.xover_mid_delay.max_active_delay_sec())
                .max(self.xover_high_delay.max_active_delay_sec());
            let tail_samples = ((0.35 + max_delay) * fs) as usize;
            if self.silent_samples > tail_samples
                && self.input_gain.is_settled()
                && self.chain_gate.is_settled()
                && self.bypass_wire.is_settled()
                && self.agc_gain.is_settled()
                && self.gate_gain.is_settled()
                && self.standby_gain.is_settled()
                && self.makeup.is_settled()
                && self.master_out.is_settled()
                && self.xover_bypass_gain.is_settled()
            {
                if !self.sleeping {
                    self.reset_wet_state();
                    self.master_delay.reset();
                    self.limiter.reset();
                    self.sleeping = true;
                }
                out[..n_out].fill((0.0, 0.0));
                self.post_meter.feed_silence(n_out);
                self.post_l_meter.feed_silence(n_out);
                self.post_r_meter.feed_silence(n_out);
                return;
            }
        } else {
            self.silent_samples = 0;
            self.sleeping = false;
        }

        // Fast bit-exact wire bypass once crossfade settles (0.000000 dB error, 0 deg phase!)
        // Keeps delay & limiter lookahead buffers continuously warm so leaving bypass NEVER pops!
        if self.bypassed
            && self.chain_gate.is_settled()
            && self.chain_gate.value_f64() < 1e-6
            && self.bypass_wire.is_settled()
        {
            self.was_in_fast_bypass = true;
            for (i, &(bl, br)) in bus.iter().enumerate() {
                let _ = self.input_gain.next_sample(a_in);
                let _ = self.master_out.next_sample(a_mout);
                if let Some(dst) = out.get_mut(i) {
                    *dst = (sanitize_f32(bl), sanitize_f32(br));
                }
            }
            let n = bus.len().min(out.len());
            self.master_delay.warm_passthrough(&out[..n]);
            if !defer_limiter_to_zone {
                self.limiter.process_block(&mut out[..n]);
            } else {
                self.limiter.warm_bypass_block(&out[..n]);
            }
            self.post_meter.feed(&out[..n]);
            for s in out[..n].iter() {
                self.post_l_meter.push_sample(s.0);
                self.post_r_meter.push_sample(s.1);
            }
            self.post_l_meter.decay_peak(n as u64);
            self.post_r_meter.decay_peak(n as u64);
            return;
        }

        // Transitioning out of settled fast bypass: flush all stale filter/comp/clarity
        // states cleanly BEFORE crossfading wet in from 0.000 (ZERO scratch/pop!)
        if self.was_in_fast_bypass {
            self.was_in_fast_bypass = false;
            self.reset_wet_state();
        }

        // Update adaptive targets smoothly
        self.agc_gain.set_target(adaptive.agc_gain.clamp(0.12, 5.0));
        self.gate_gain.set_target(adaptive.gate_gain.clamp(0.0, 1.0));
        self.standby_gain.set_target(adaptive.standby_gain.clamp(0.0, 1.0));
        self.de_esser.set_gain_only(adaptive.de_ess_cut_db.clamp(-12.0, 0.0), 0.025);
        let rumble_on = adaptive.rumble_hz > 22.0;
        self.auto_rumble.set_bypassed(!rumble_on);
        if rumble_on {
            self.auto_rumble.set_freq_only(adaptive.rumble_hz.clamp(22.0, 140.0), 0.06);
        }
        self.auto_mud.set_gain_only(adaptive.mud_cut_db.clamp(-9.0, 0.0), 0.05);
        for (i, s) in self.surgical.iter_mut().enumerate() {
            let cut = adaptive.notch_cut_db[i].clamp(-12.0, 0.0);
            let hz = adaptive.notch_freq_hz[i].clamp(180.0, nominal_fs() * 0.45);
            s.set(hz, 14.0, cut, 0.035);
        }
        for (i, s) in self.afs_notches.iter_mut().enumerate() {
            let cut = adaptive.afs_cut_db[i].clamp(-24.0, 0.0);
            let hz = adaptive.afs_freq_hz[i].clamp(60.0, nominal_fs() * 0.45);
            let q = adaptive.afs_q[i].clamp(4.0, 140.0);
            s.set(hz, q, cut, 0.025);
        }
        self.comp.tick(dt);
        self.master_out.set_target(
            self.base_master_gain * db_to_gain_f32(adaptive.quality_attenuation_db.clamp(-6.0, 0.0)),
        );

        // Stage 1: Per-sample smoothed input trim + adaptive front gains (ZERO zipper!)
        self.wet.clear();
        for &(bl, br) in bus.iter() {
            let g = self.input_gain.next_sample(a_in)
                * self.agc_gain.next_sample(a_agc)
                * self.gate_gain.next_sample(a_gate)
                * self.standby_gain.next_sample(a_stby);
            self.wet.push((
                (sanitize_f32(bl) as f64 * g) as f32,
                (sanitize_f32(br) as f64 * g) as f32,
            ));
        }

        // Stage 2: 64-bit SVF Filter Bank
        // Always let SmoothBiquad finish its click-free 15 ms crossfade when toggled OFF
        // (SmoothBiquad returns in O(1) at 0% CPU once settled bypassed/identity!).
        self.subsonic.process_block(&mut self.wet);
        for n in self.hum_notches.iter_mut() {
            n.process_block(&mut self.wet);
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
        for s in self.afs_notches.iter_mut() {
            s.process_block(&mut self.wet);
        }

        // Stage 2B: HKM Clarity Kitchen (Dynamic EQ, Transient Focus, Air/Bass, 3-Band Glue, Space)
        // Loudness-match must never chase a downstream true-peak limiter into a slow
        // positive-feedback boost loop (whole-program 0.3-1 Hz breathing — `P-3` fix):
        // freeze the boost side at unity whenever limiting runs downstream of clarity.
        self.clarity
            .set_loudness_boost_locked(defer_limiter_to_zone || self.limiter.is_enabled());
        self.clarity.process_block(&mut self.wet);

        // Stage 3: Bus Compressor + Per-sample smoothed makeup gain
        self.comp.process_block(&mut self.wet);
        for (l, r) in self.wet.iter_mut() {
            let mk = self.makeup.next_sample(a_mk) as f32;
            *l *= mk;
            *r *= mk;
        }

        // Stage 4: Zero-off-by-one Delay + Stereo Width + 31-Band Graphic EQ
        // Run GEQ bands while active OR still gliding smoothly back to 0 dB after toggle OFF!
        self.master_delay.process_block(&mut self.wet);
        self.width.process_block(&mut self.wet);
        if self.eq31_active || self.eq31.iter().any(|b| b.is_active_or_modulating()) {
            for b in self.eq31.iter_mut() {
                b.process_block(&mut self.wet);
            }
        }

        // Stage 5: Optional 3-Way LR24 Crossover (run while active OR finishing crossfade!)
        let run_xover = self.xover_active
            || !self.xover_bypass_gain.is_settled()
            || self.xover_bypass_gain.value_f64() < 0.999;
        if run_xover {
            self.process_crossover();
            let a_xb = self.xover_bypass_gain.sample_alpha(fs);
            let a_xs = self.xover_sub_gain.sample_alpha(fs);
            let a_xm = self.xover_mid_gain.sample_alpha(fs);
            let a_xh = self.xover_high_gain.sample_alpha(fs);
            for i in 0..self.wet.len() {
                let bp = self.xover_bypass_gain.next_sample(a_xb) as f32;
                let gs = self.xover_sub_gain.next_sample(a_xs) as f32;
                let gm = self.xover_mid_gain.next_sample(a_xm) as f32;
                let gh = self.xover_high_gain.next_sample(a_xh) as f32;
                let (wl, wr) = self.wet[i];
                self.wet[i] = (
                    wl * bp + self.sub_out[i].0 * gs + self.mid_out[i].0 * gm + self.high_out[i].0 * gh,
                    wr * bp + self.sub_out[i].1 * gs + self.mid_out[i].1 * gm + self.high_out[i].1 * gh,
                );
            }
        }

        // Stage 6: Per-sample Master Output Gain + True Wire Bypass Crossfade
        for (i, &(bl, br)) in bus.iter().enumerate() {
            let cg = self.chain_gate.next_sample(a_chain);
            let wg = self.bypass_wire.next_sample(a_wire);
            let mg = self.master_out.next_sample(a_mout);
            let (wl, wr) = self.wet[i];
            let l = (wl as f64) * mg * cg + (sanitize_f32(bl) as f64) * wg;
            let r = (wr as f64) * mg * cg + (sanitize_f32(br) as f64) * wg;
            self.wet[i] = (l as f32, r as f32);
        }

        // Stage 7: Single Mastering True-Peak Limiter (deferred when OutputRail limits downstream!)
        if !defer_limiter_to_zone {
            self.limiter.process_block(&mut self.wet);
        } else {
            self.limiter.warm_bypass_block(&self.wet);
        }

        let n = self.wet.len().min(out.len());
        out[..n].copy_from_slice(&self.wet[..n]);

        // Post meters (with clean decaying peak hold)
        self.post_meter.feed(&out[..n]);
        for s in out[..n].iter() {
            self.post_l_meter.push_sample(s.0);
            self.post_r_meter.push_sample(s.1);
        }
        self.post_l_meter.decay_peak(n as u64);
        self.post_r_meter.decay_peak(n as u64);
    }

    fn reset_wet_state(&mut self) {
        self.subsonic.reset_and_snap();
        for n in self.hum_notches.iter_mut() {
            n.reset_and_snap();
        }
        self.de_esser.reset_and_snap();
        self.hpf.reset_and_snap();
        for b in self.eq.iter_mut() {
            b.reset_and_snap();
        }
        self.lpf.reset_and_snap();
        self.auto_rumble.reset_and_snap();
        self.auto_mud.reset_and_snap();
        for s in self.surgical.iter_mut() {
            s.reset_and_snap();
        }
        for s in self.afs_notches.iter_mut() {
            s.reset_and_snap();
        }
        self.clarity.reset_state();
        self.comp.reset_state();
        for b in self.eq31.iter_mut() {
            b.reset_and_snap();
        }
        self.xover_sub_hpf.reset_and_snap();
        self.xover_super_bass.reset_and_snap();
        self.xover_sub_lp1.reset_and_snap();
        self.xover_sub_lp2.reset_and_snap();
        self.xover_sub_ap.reset_and_snap();
        self.xover_mid_hp1.reset_and_snap();
        self.xover_mid_hp2.reset_and_snap();
        self.xover_mid_lp1.reset_and_snap();
        self.xover_mid_lp2.reset_and_snap();
        self.xover_high_hp1.reset_and_snap();
        self.xover_high_hp2.reset_and_snap();
        self.xover_sub_delay.snap_to_target();
        self.xover_mid_delay.snap_to_target();
        self.xover_high_delay.snap_to_target();
    }

    fn process_crossover(&mut self) {
        let n = self.wet.len();
        self.sub_out.clear();
        self.sub_out.extend_from_slice(&self.wet[..n]);
        self.mid_out.clear();
        self.mid_out.extend_from_slice(&self.wet[..n]);

        // Phase-coherent 3-way Linkwitz-Riley 24 dB/oct network:
        //   Sub       = LP4(f1) * AP2(f2)
        //   Mid+High  = HP4(f1)
        //   Mid       = HP4(f1) * LP4(f2)
        //   High      = HP4(f1) * HP4(f2)
        // Sum: (LP4(f1) + HP4(f1)) * AP2(f2) = AP2(f1) * AP2(f2) => 0.000 dB flat magnitude!
        self.xover_sub_hpf.process_block(&mut self.sub_out);
        self.xover_super_bass.process_block(&mut self.sub_out);
        self.xover_sub_lp1.process_block(&mut self.sub_out);
        self.xover_sub_lp2.process_block(&mut self.sub_out);
        self.xover_sub_ap.process_block(&mut self.sub_out);
        self.xover_sub_delay.process_block(&mut self.sub_out);

        self.xover_mid_hp1.process_block(&mut self.mid_out);
        self.xover_mid_hp2.process_block(&mut self.mid_out);
        self.high_out.clear();
        self.high_out.extend_from_slice(&self.mid_out);

        self.xover_mid_lp1.process_block(&mut self.mid_out);
        self.xover_mid_lp2.process_block(&mut self.mid_out);
        self.xover_mid_delay.process_block(&mut self.mid_out);

        self.xover_high_hp1.process_block(&mut self.high_out);
        self.xover_high_hp2.process_block(&mut self.high_out);
        self.xover_high_delay.process_block(&mut self.high_out);
    }

    pub fn pre_meter_feed(&mut self, bus: &[(f32, f32)]) {
        if block_peak_abs(bus) < SILENCE_THRESH {
            self.pre_meter.feed_silence(bus.len());
        } else {
            self.pre_meter.feed(bus);
        }
    }

    pub fn comp_reduction_db(&self) -> f32 {
        -self.comp.reduction_db()
    }

    pub fn limiter_reduction_db(&self) -> f32 {
        -self.limiter.reduction_db()
    }

    /// Full state reset used after an audio-thread panic unwind (`N-1`).
    pub fn reset_state(&mut self) {
        self.reset_wet_state();
        self.master_delay.reset();
        self.limiter.reset();
        self.pre_meter.reset();
        self.post_meter.reset();
        self.post_l_meter.reset();
        self.post_r_meter.reset();
        self.silent_samples = 0;
    }
}

impl Default for MasterChain {
    fn default() -> Self {
        Self::new()
    }
}
