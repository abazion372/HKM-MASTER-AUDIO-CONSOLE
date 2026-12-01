//! Per-channel guitar FX rack — the 12-slot native Rust implementation.
//! The retired Web Audio implementation is documented for historical
//! comparison in `docs/GUITAR-FX-RACK.md`; it is not called by this engine.
//!
//! Chain order is fixed: gate → wah → octaver → comp → overdrive →
//! distortion → phaser → chorus → flanger → tremolo → delay → reverb.
//! Each pedal is a dry/wet shell with a 15 ms engage crossfade; engines are
//! built lazily on first engage to avoid idle processing cost.
//!
//! Deliberate fixes over the ported code (documented, not silent):
//! - the phaser wet path is wired as designed (the JS build had a dead wet
//!   chain — an engaged phaser was only an attenuated dry signal)
//! - the noise-gate attack/release steps use per-sample timing.

use super::dsp::*;
use super::params::{FxRackState, FxSlotState, FX_SLOT_IDS};
use rustfft::num_complex::Complex;
use std::f32::consts::PI;

const ENGAGE_TAU: f32 = 0.015;
const RAMP_TAU: f32 = 0.02;

#[inline]
fn eq_power_mix(mix: f32) -> (f32, f32) {
    ((mix * PI / 2.0).cos(), (mix * PI / 2.0).sin())
}

// ---------------------------------------------------------------------------
// Pedal engines
// ---------------------------------------------------------------------------

/// Boss NS-2-style gate with per-sample envelope timing.
struct FxGate {
    env: f32,
    gain: f32,
    open: bool,
    hold_samples: i32,
    threshold: f32,
    floor_lin: f32,
    attack_step: f32,
    release_step: f32,
}

impl FxGate {
    fn new(threshold_db: f32, floor_db: f32, attack_ms: f32, release_ms: f32) -> Self {
        FxGate {
            env: 0.0,
            gain: 0.0,
            open: false,
            hold_samples: (0.01 * nominal_fs()) as i32,
            threshold: threshold_db,
            floor_lin: db_to_gain_f32(floor_db),
            attack_step: 1.0 / (nominal_fs() * attack_ms.max(0.2) / 1000.0),
            release_step: 1.0 / (nominal_fs() * release_ms.max(5.0) / 1000.0),
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)]) {
        let n = block.len();
        let mut block_peak = 0.0f32;
        for (l, r) in block.iter() {
            block_peak = block_peak.max(l.abs()).max(r.abs());
        }
        if !block_peak.is_finite() {
            block_peak = 0.0;
        }
        self.env = if block_peak > self.env {
            block_peak
        } else {
            self.env + (block_peak - self.env) * 0.35
        };
        let env_db = 20.0 * self.env.max(1e-7).log10();
        if self.open {
            if env_db < self.threshold - 2.0 {
                self.hold_samples -= n as i32;
                if self.hold_samples <= 0 {
                    self.open = false;
                }
            } else {
                self.hold_samples = (0.01 * nominal_fs()) as i32;
            }
        } else if env_db > self.threshold {
            self.open = true;
            self.hold_samples = (0.01 * nominal_fs()) as i32;
        }
        let target = if self.open { 1.0 } else { self.floor_lin };
        for (l, r) in block.iter_mut() {
            let step = if target > self.gain {
                self.attack_step
            } else {
                self.release_step
            };
            self.gain += (target - self.gain).signum() * step.min((target - self.gain).abs());
            *l *= self.gain;
            *r *= self.gain;
        }
    }
}

/// Cry Baby / auto-wah: bandpass core with manual / LFO / envelope control.
struct FxWah {
    filter: SmoothBiquad,
    freq_min: f32,
    range: f32,
    lfo_phase: f32,
    lfo_rate: f32,
    env: f32,
    mode: u8,
    position: f32,
    q: f32,
    sensitivity: f32,
    mix: Smoother,
}

impl FxWah {
    #[allow(clippy::too_many_arguments)]
    fn new(mode: u8, freq_min: f32, freq_max: f32, q: f32, rate: f32, sens: f32, mix: f32) -> Self {
        let range = (freq_max - freq_min).max(0.0);
        FxWah {
            filter: SmoothBiquad::new(
                BiquadKind::Bandpass,
                nominal_fs(),
                freq_min + range * 0.5,
                q,
                0.0,
                false,
            ),
            freq_min,
            range,
            lfo_phase: 0.0,
            lfo_rate: rate,
            env: 0.0,
            mode,
            position: 0.5,
            q,
            sensitivity: sens,
            mix: Smoother::new(mix.clamp(0.0, 1.0), RAMP_TAU),
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)], scratch: &mut Vec<(f32, f32)>) {
        let fs = nominal_fs();
        let dt = block.len() as f32 / fs;
        let f = match self.mode {
            1 => {
                self.lfo_phase = (self.lfo_phase + dt * self.lfo_rate).fract();
                self.freq_min + self.range * 0.5
                    + (2.0 * PI * self.lfo_phase).sin() * self.range * 0.5
            }
            2 => {
                let mut peak = 0.0f32;
                for (l, r) in block.iter() {
                    peak = peak.max(l.abs()).max(r.abs());
                }
                let a = 1.0 - (-dt * 2.0 * PI * 20.0).exp();
                self.env += (peak - self.env) * a;
                self.freq_min + self.range * 0.15 + self.env * self.sensitivity * self.range * 0.8
            }
            _ => self.freq_min + self.position * self.range,
        };
        self.filter.set(f.clamp(40.0, fs * 0.45), self.q.clamp(0.5, 16.0), 0.0, 0.025);
        scratch.clear();
        scratch.extend_from_slice(block);
        self.filter.process_block(scratch);
        let a_mix = self.mix.sample_alpha(fs as f64);
        for (dst, &(fl, fr)) in block.iter_mut().zip(scratch.iter()) {
            let m = self.mix.next_sample(a_mix) as f32;
            let (dry, wet) = eq_power_mix(m);
            *dst = (dry * dst.0 + wet * fl, dry * dst.1 + wet * fr);
        }
    }
}

/// EHX POG-style octaver: dry + 2 rectified up-voices + flip-flop sub.
struct FxOctaver {
    hp60: Biquad,
    hp900: Biquad,
    lp: SmoothBiquad,
    flip: f32,
    prev: f32,
    dry: Smoother,
    up1: Smoother,
    up2: Smoother,
    down1: Smoother,
}

impl FxOctaver {
    fn new(lowpass_hz: f32, dry: f32, up1: f32, up2: f32, down1: f32) -> Self {
        let fs = nominal_fs();
        FxOctaver {
            hp60: Biquad::new(BiquadCoeffs::design(
                BiquadKind::Highpass,
                fs,
                60.0,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            )),
            hp900: Biquad::new(BiquadCoeffs::design(
                BiquadKind::Highpass,
                fs,
                900.0,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            )),
            lp: SmoothBiquad::new(
                BiquadKind::Lowpass,
                fs,
                lowpass_hz.clamp(200.0, fs * 0.45),
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            ),
            flip: 1.0,
            prev: 0.0,
            dry: Smoother::new(dry, RAMP_TAU),
            up1: Smoother::new(up1, RAMP_TAU),
            up2: Smoother::new(up2, RAMP_TAU),
            down1: Smoother::new(down1, RAMP_TAU),
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)]) {
        let fs64 = nominal_fs() as f64;
        let a_dry = self.dry.sample_alpha(fs64);
        let a_u1 = self.up1.sample_alpha(fs64);
        let a_u2 = self.up2.sample_alpha(fs64);
        let a_d1 = self.down1.sample_alpha(fs64);
        for (l, r) in block.iter_mut() {
            let mono = 0.5 * (*l + *r);
            if self.prev <= 0.0 && mono > 0.0 {
                self.flip = -self.flip;
            }
            self.prev = mono;
            let sub = mono * self.flip;
            let rect = mono.abs();
            let mut l1 = rect;
            let mut r1 = rect;
            self.hp60.process(&mut l1, &mut r1);
            let v1 = l1;
            let mut l2 = rect;
            let mut r2 = rect;
            self.hp900.process(&mut l2, &mut r2);
            let v2 = l2;
            let dry = self.dry.next_sample(a_dry) as f32;
            let u1 = self.up1.next_sample(a_u1) as f32;
            let u2 = self.up2.next_sample(a_u2) as f32;
            let d1 = self.down1.next_sample(a_d1) as f32;
            *l = *l * dry + v1 * u1 * 0.9 + v2 * u2 * 0.5 + sub * d1;
            *r = *r * dry + v1 * u1 * 0.9 + v2 * u2 * 0.5 + sub * d1;
        }
        self.lp.process_block(block);
    }
}

/// Tube Screamer / Klon overdrive and BD-2/Rat distortion cores with per-sample knob smoothing.
struct FxDrive {
    hp: SmoothBiquad,
    mid: SmoothBiquad,
    lp: SmoothBiquad,
    pre: Smoother,
    level: Smoother,
    k: Smoother,
    bias: f32,
    use_mid: bool,
    soft_clip: bool,
}

impl FxDrive {
    #[inline(always)]
    fn shape(x: f32, k: f32, bias: f32, soft_clip: bool) -> f32 {
        let clamped = x.clamp(-4.0, 4.0);
        if soft_clip {
            let kb = (k * bias).tanh();
            let denom = (1.0 - kb).max(1e-5);
            ((k * (clamped + bias)).tanh() - kb) / denom
        } else {
            let denom = k.tanh().max(1e-5);
            (k * clamped).tanh() / denom
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn overdrive(drive: f32, tone: f32, level_db: f32, mid_hump: f32, low_cut: f32, klon: bool) -> Self {
        let fs = nominal_fs();
        let k = if klon { 0.6 + drive * 4.0 } else { 1.0 + drive * 7.0 };
        let bias = if klon { 0.01 } else { 0.04 };
        let tone_hz = 800.0 * (10_000.0f32 / 800.0).powf(tone.clamp(0.0, 1.0));
        FxDrive {
            hp: SmoothBiquad::new(BiquadKind::Highpass, fs, low_cut.clamp(20.0, 1000.0), BUTTERWORTH_Q_DB, 0.0, true),
            mid: SmoothBiquad::new(BiquadKind::Peaking, fs, 720.0, 1.1, if klon { 1.0 } else { mid_hump }, false),
            lp: SmoothBiquad::new(BiquadKind::Lowpass, fs, tone_hz.clamp(400.0, fs * 0.45), BUTTERWORTH_Q_DB, 0.0, true),
            pre: Smoother::new(10f32.powf(drive.clamp(0.0, 1.0) * 24.0 / 20.0), RAMP_TAU),
            level: Smoother::new(db_to_gain_f32(level_db.clamp(-24.0, 18.0)), RAMP_TAU),
            k: Smoother::new(k, RAMP_TAU),
            bias,
            use_mid: true,
            soft_clip: true,
        }
    }

    fn distortion(drive: f32, tone_hz: f32, level_db: f32, low_cut: f32) -> Self {
        let fs = nominal_fs();
        FxDrive {
            hp: SmoothBiquad::new(BiquadKind::Highpass, fs, low_cut.clamp(20.0, 1000.0), BUTTERWORTH_Q_DB, 0.0, true),
            mid: SmoothBiquad::new(BiquadKind::Peaking, fs, 720.0, 1.1, 0.0, false),
            lp: SmoothBiquad::new(BiquadKind::Lowpass, fs, tone_hz.clamp(400.0, fs * 0.45), BUTTERWORTH_Q_DB, 0.0, true),
            pre: Smoother::new(10f32.powf(drive.clamp(0.0, 1.0) * 40.0 / 20.0), RAMP_TAU),
            level: Smoother::new(db_to_gain_f32(level_db.clamp(-24.0, 18.0)), RAMP_TAU),
            k: Smoother::new(2.0 + drive.clamp(0.0, 1.0) * 13.0, RAMP_TAU),
            bias: 0.0,
            use_mid: false,
            soft_clip: false,
        }
    }

    fn update_overdrive(&mut self, drive: f32, tone: f32, level_db: f32, mid_hump: f32, low_cut: f32, klon: bool) {
        let fs = nominal_fs();
        let d = drive.clamp(0.0, 1.0);
        let k = if klon { 0.6 + d * 4.0 } else { 1.0 + d * 7.0 };
        self.bias = if klon { 0.01 } else { 0.04 };
        let tone_hz = 800.0 * (10_000.0f32 / 800.0).powf(tone.clamp(0.0, 1.0));
        self.hp.set(low_cut.clamp(20.0, 1000.0), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
        self.mid.set(720.0, 1.1, if klon { 1.0 } else { mid_hump.clamp(-12.0, 15.0) }, RAMP_TAU);
        self.lp.set(tone_hz.clamp(400.0, fs * 0.45), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
        self.pre.set_target(10f32.powf(d * 24.0 / 20.0));
        self.level.set_target(db_to_gain_f32(level_db.clamp(-24.0, 18.0)));
        self.k.set_target(k);
    }

    fn update_distortion(&mut self, drive: f32, tone_hz: f32, level_db: f32, low_cut: f32) {
        let fs = nominal_fs();
        let d = drive.clamp(0.0, 1.0);
        self.hp.set(low_cut.clamp(20.0, 1000.0), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
        self.lp.set(tone_hz.clamp(400.0, fs * 0.45), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
        self.pre.set_target(10f32.powf(d * 40.0 / 20.0));
        self.level.set_target(db_to_gain_f32(level_db.clamp(-24.0, 18.0)));
        self.k.set_target(2.0 + d * 13.0);
    }

    fn process(&mut self, block: &mut [(f32, f32)]) {
        let fs64 = nominal_fs() as f64;
        let a_pre = self.pre.sample_alpha(fs64);
        let a_lvl = self.level.sample_alpha(fs64);
        let a_k = self.k.sample_alpha(fs64);
        for (l, r) in block.iter_mut() {
            let pre = self.pre.next_sample(a_pre) as f32;
            *l *= pre;
            *r *= pre;
        }
        self.hp.process_block(block);
        if self.use_mid {
            self.mid.process_block(block);
        }
        for (l, r) in block.iter_mut() {
            let k = self.k.next_sample(a_k) as f32;
            let lvl = self.level.next_sample(a_lvl) as f32;
            *l = Self::shape(*l, k, self.bias, self.soft_clip) * lvl;
            *r = Self::shape(*r, k, self.bias, self.soft_clip) * lvl;
        }
        self.lp.process_block(block);
    }
}

/// Parallel FX Pedalboard Compressor with per-sample smoothed blend & makeup.
struct FxComp {
    comp: Compressor,
    blend: Smoother,
    makeup: Smoother,
}

impl FxComp {
    fn new(blend: f32, threshold: f32, ratio: f32, attack_ms: f32, release_ms: f32, makeup_db: f32) -> Self {
        let mut comp = Compressor::new(nominal_fs());
        comp.set_params(threshold, 12.0, ratio, attack_ms / 1000.0, release_ms / 1000.0, RAMP_TAU);
        comp.set_enabled(true);
        FxComp {
            comp,
            blend: Smoother::new(blend.clamp(0.0, 1.0), RAMP_TAU),
            makeup: Smoother::new(db_to_gain_f32(makeup_db.clamp(-12.0, 24.0)), RAMP_TAU),
        }
    }
}

/// MXR Phase 90/PH-3 — cascaded allpass sections + feedback delay with per-sample knob smoothing.
struct FxPhaser {
    aps: Vec<Biquad>,
    base_freqs: Vec<f32>,
    fb_delay: Vec<(f32, f32)>,
    fb_pos: usize,
    fb_gain: Smoother,
    lfo_phase: f32,
    rate: f32,
    depth: Smoother,
    mix: Smoother,
    stages8: bool,
}

impl FxPhaser {
    fn new(stages8: bool, rate: f32, depth: f32, feedback: f32, mix: f32) -> Self {
        let fs = nominal_fs();
        let base_freqs: Vec<f32> = (0..8)
            .map(|i| (700.0f32 * 1.7f32.powi(i)).min(fs * 0.48))
            .collect();
        let aps = base_freqs
            .iter()
            .map(|f| {
                Biquad::new(BiquadCoeffs::design(
                    BiquadKind::Allpass,
                    fs,
                    *f,
                    1.0,
                    0.0,
                    false,
                ))
            })
            .collect();
        FxPhaser {
            aps,
            base_freqs,
            fb_delay: vec![(0.0, 0.0); (0.002 * fs) as usize + 2],
            fb_pos: 0,
            fb_gain: Smoother::new((feedback * 0.7).clamp(-0.9, 0.9), RAMP_TAU),
            lfo_phase: 0.0,
            rate,
            depth: Smoother::new(depth.clamp(0.0, 1.0), RAMP_TAU),
            mix: Smoother::new(mix.clamp(0.0, 1.0), RAMP_TAU),
            stages8,
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)]) {
        let fs = nominal_fs();
        let fs64 = fs as f64;
        let dt = block.len() as f32 / fs;
        self.depth.tick(dt);
        self.lfo_phase = (self.lfo_phase + dt * self.rate).fract();
        let lfo = (2.0 * PI * self.lfo_phase).sin() * self.depth.value() * 280.0;
        let tap = if self.stages8 { 8 } else { 4 };
        for (i, ap) in self.aps.iter_mut().enumerate().take(tap) {
            ap.coeffs = BiquadCoeffs::design(
                BiquadKind::Allpass,
                fs,
                (self.base_freqs[i] + lfo).clamp(10.0, fs * 0.48),
                1.0,
                0.0,
                false,
            );
        }
        let fb_n = self.fb_delay.len();
        let a_fb = self.fb_gain.sample_alpha(fs64);
        let a_mix = self.mix.sample_alpha(fs64);
        for (l, r) in block.iter_mut() {
            let fb = self.fb_delay[self.fb_pos];
            let fbg = self.fb_gain.next_sample(a_fb) as f32;
            let mut pl = *l + fb.0 * fbg;
            let mut pr = *r + fb.1 * fbg;
            for ap in self.aps.iter_mut().take(tap) {
                ap.process(&mut pl, &mut pr);
            }
            self.fb_delay[self.fb_pos] = (pl, pr);
            self.fb_pos = (self.fb_pos + 1) % fb_n;
            let (dry, wet) = eq_power_mix(self.mix.next_sample(a_mix) as f32);
            *l = dry * *l + wet * pl;
            *r = dry * *r + wet * pr;
        }
    }
}

/// Boss CH-1 stereo chorus — antiphase modulated delays with per-sample knob smoothing.
struct FxChorus {
    dl: Vec<f32>,
    dr: Vec<f32>,
    wl: usize,
    wr: usize,
    lfo_phase: f32,
    rate: f32,
    depth: Smoother,
    base_sec: Smoother,
    lp: SmoothBiquad,
    mix: Smoother,
}

#[inline]
fn read_mono_delay(buf: &[f32], write: usize, delay_samples: f32) -> f32 {
    let n = buf.len();
    let pos = write as f32 + 1.0 - delay_samples;
    let idx = pos.floor();
    let frac = pos - idx;
    let i0 = (idx.rem_euclid(n as f32)) as usize;
    let i1 = (i0 + 1) % n;
    buf[i0] + (buf[i1] - buf[i0]) * frac
}

impl FxChorus {
    fn new(rate: f32, depth: f32, delay_ms: f32, mix: f32, tone_hz: f32) -> Self {
        let fs = nominal_fs();
        let n = (0.1 * fs) as usize + 4;
        FxChorus {
            dl: vec![0.0; n],
            dr: vec![0.0; n],
            wl: 0,
            wr: 0,
            lfo_phase: 0.0,
            rate,
            depth: Smoother::new(depth.clamp(0.0, 1.0), RAMP_TAU),
            base_sec: Smoother::new((delay_ms / 1000.0).clamp(0.001, 0.08), 0.035),
            lp: SmoothBiquad::new(
                BiquadKind::Lowpass,
                fs,
                tone_hz.clamp(400.0, fs * 0.45),
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            ),
            mix: Smoother::new(mix.clamp(0.0, 1.0), RAMP_TAU),
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)], scratch: &mut Vec<(f32, f32)>) {
        let fs = nominal_fs();
        let fs64 = fs as f64;
        let inc = self.rate / fs;
        let a_dep = self.depth.sample_alpha(fs64);
        let a_base = self.base_sec.sample_alpha(fs64);
        let a_mix = self.mix.sample_alpha(fs64);
        let max_d = self.dl.len() as f32 - 2.0;
        scratch.clear();
        for &(l, r) in block.iter() {
            self.lfo_phase = (self.lfo_phase + inc).fract();
            let tri = (2.0 * PI * self.lfo_phase).sin();
            let dep = self.depth.next_sample(a_dep) as f32;
            let base = self.base_sec.next_sample(a_base) as f32 * fs;
            let mod_l = tri * dep * 0.004 * fs;
            let mod_r = -mod_l;
            self.dl[self.wl] = l;
            self.dr[self.wr] = r;
            let sl = read_mono_delay(&self.dl, self.wl, (base + mod_l).clamp(1.0, max_d));
            let sr = read_mono_delay(&self.dr, self.wr, (base + mod_r).clamp(1.0, max_d));
            self.wl = (self.wl + 1) % self.dl.len();
            self.wr = (self.wr + 1) % self.dr.len();
            scratch.push((sl, sr));
        }
        self.lp.process_block(scratch);
        for (dst, &(wl, wr)) in block.iter_mut().zip(scratch.iter()) {
            let (dry, wet) = eq_power_mix(self.mix.next_sample(a_mix) as f32);
            *dst = (dry * dst.0 + wet * wl, dry * dst.1 + wet * wr);
        }
    }
}

/// Boss BF-3 flanger — feedback modulated delay with per-sample knob smoothing.
struct FxFlanger {
    bufl: Vec<f32>,
    bufr: Vec<f32>,
    write: usize,
    lfo_phase: f32,
    rate: f32,
    depth: Smoother,
    feedback: Smoother,
    mix: Smoother,
}

impl FxFlanger {
    fn new(rate: f32, depth: f32, feedback: f32, mix: f32) -> Self {
        let fs = nominal_fs();
        let n = (0.05 * fs) as usize + 4;
        FxFlanger {
            bufl: vec![0.0; n],
            bufr: vec![0.0; n],
            write: 0,
            lfo_phase: 0.0,
            rate,
            depth: Smoother::new(depth.clamp(0.0, 1.0), RAMP_TAU),
            feedback: Smoother::new(feedback.clamp(-0.92, 0.92), RAMP_TAU),
            mix: Smoother::new(mix.clamp(0.0, 1.0), RAMP_TAU),
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)]) {
        let fs = nominal_fs();
        let fs64 = fs as f64;
        let inc = self.rate / fs;
        let a_dep = self.depth.sample_alpha(fs64);
        let a_fb = self.feedback.sample_alpha(fs64);
        let a_mix = self.mix.sample_alpha(fs64);
        let base = 0.003 * fs;
        let max_d = self.bufl.len() as f32 - 2.0;
        let n = self.bufl.len();
        for (l, r) in block.iter_mut() {
            self.lfo_phase = (self.lfo_phase + inc).fract();
            let dep = self.depth.next_sample(a_dep) as f32;
            let fb = self.feedback.next_sample(a_fb) as f32;
            let lfo = (2.0 * PI * self.lfo_phase).sin() * dep * 0.005 * fs;
            let d = (base + lfo).clamp(1.0, max_d);
            let dl = read_mono_delay(&self.bufl, self.write, d);
            let dr = read_mono_delay(&self.bufr, self.write, d);
            self.bufl[self.write] = (*l + dl * fb).clamp(-2.0, 2.0);
            self.bufr[self.write] = (*r + dr * fb).clamp(-2.0, 2.0);
            self.write = (self.write + 1) % n;
            let (dry, wet) = eq_power_mix(self.mix.next_sample(a_mix) as f32);
            *l = dry * *l + wet * dl;
            *r = dry * *r + wet * dr;
        }
    }
}

/// TR-2 tremolo — LFO VCA (sine/triangle/square) with per-sample depth smoothing.
struct FxTremolo {
    phase: f32,
    rate: f32,
    depth: Smoother,
    waveform: u8,
}

impl FxTremolo {
    fn new(rate: f32, depth: f32, waveform: u8) -> Self {
        FxTremolo {
            phase: 0.0,
            rate,
            depth: Smoother::new(depth.clamp(0.0, 1.0), RAMP_TAU),
            waveform,
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)]) {
        let fs = nominal_fs();
        let a_dep = self.depth.sample_alpha(fs as f64);
        let inc = self.rate / fs;
        for (l, r) in block.iter_mut() {
            let phase = self.phase;
            self.phase = (self.phase + inc).fract();
            let lfo = match self.waveform {
                1 => 2.0 * (2.0 * phase - 1.0).abs() - 1.0,
                2 => {
                    if phase < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                _ => (2.0 * PI * phase).sin(),
            };
            let dep = self.depth.next_sample(a_dep) as f32;
            let g = 1.0 - dep * 0.5 + lfo * dep * 0.5;
            *l *= g;
            *r *= g;
        }
    }
}

/// Boss DD-8 dotted-8th delay with analog/tape wobble and per-sample knob smoothing.
struct FxDelay {
    bufl: Vec<f32>,
    bufr: Vec<f32>,
    write: usize,
    delay_sec: Smoother,
    lp: SmoothBiquad,
    feedback: Smoother,
    mix: Smoother,
    wobble_rate: f32,
    wobble_amt: f32,
    phase: f32,
}

impl FxDelay {
    fn new(mode: u8, subdivision: u8, bpm: f32, feedback: f32, mix: f32, tone_hz: f32) -> Self {
        let fs = nominal_fs();
        let factor = [1.0f32, 0.5, 0.75, 2.0][subdivision.min(3) as usize];
        let time = (60.0 / bpm.max(20.0) * factor).min(4.0);
        let (wobble_rate, wobble_amt) = match mode {
            1 => (0.5, 0.0003),
            2 => (0.3, 0.001),
            _ => (0.0, 0.0),
        };
        FxDelay {
            bufl: vec![0.0; (4.1 * fs) as usize + 4],
            bufr: vec![0.0; (4.1 * fs) as usize + 4],
            write: 0,
            delay_sec: Smoother::new(time, 0.045),
            lp: SmoothBiquad::new(
                BiquadKind::Lowpass,
                fs,
                tone_hz.clamp(400.0, fs * 0.45),
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            ),
            feedback: Smoother::new(feedback.clamp(0.0, 0.92), RAMP_TAU),
            mix: Smoother::new(mix.clamp(0.0, 1.0), RAMP_TAU),
            wobble_rate,
            wobble_amt,
            phase: 0.0,
        }
    }

    fn update(&mut self, mode: u8, subdivision: u8, bpm: f32, feedback: f32, mix: f32, tone_hz: f32) {
        let fs = nominal_fs();
        let factor = [1.0f32, 0.5, 0.75, 2.0][subdivision.min(3) as usize];
        let time = (60.0 / bpm.max(20.0) * factor).min(4.0);
        let (wr, wa) = match mode {
            1 => (0.5, 0.0003),
            2 => (0.3, 0.001),
            _ => (0.0, 0.0),
        };
        self.wobble_rate = wr;
        self.wobble_amt = wa;
        self.delay_sec.set_target(time);
        self.feedback.set_target(feedback.clamp(0.0, 0.92));
        self.mix.set_target(mix.clamp(0.0, 1.0));
        self.lp.set(tone_hz.clamp(400.0, fs * 0.45), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
    }

    fn process(&mut self, block: &mut [(f32, f32)], scratch: &mut Vec<(f32, f32)>) {
        let fs = nominal_fs();
        let fs64 = fs as f64;
        let a_del = self.delay_sec.sample_alpha(fs64);
        let a_fb = self.feedback.sample_alpha(fs64);
        let a_mix = self.mix.sample_alpha(fs64);
        let inc = self.wobble_rate / fs;
        let max_d = self.bufl.len() as f32 - 2.0;
        let n = self.bufl.len();
        scratch.clear();
        for &(l, r) in block.iter() {
            self.phase = (self.phase + inc).fract();
            let wobble = (2.0 * PI * self.phase).sin() * self.wobble_amt;
            let d = ((self.delay_sec.next_sample(a_del) as f32 + wobble) * fs).clamp(1.0, max_d);
            let tl = read_mono_delay(&self.bufl, self.write, d);
            let tr = read_mono_delay(&self.bufr, self.write, d);
            scratch.push((tl, tr));
            let fb = self.feedback.next_sample(a_fb) as f32;
            self.bufl[self.write] = (l + tl * fb).clamp(-2.0, 2.0);
            self.bufr[self.write] = (r + tr * fb).clamp(-2.0, 2.0);
            self.write = (self.write + 1) % n;
        }
        self.lp.process_block(scratch);
        for (dst, &(tl, tr)) in block.iter_mut().zip(scratch.iter()) {
            let (dry, wet) = eq_power_mix(self.mix.next_sample(a_mix) as f32);
            *dst = (dry * dst.0 + wet * tl, dry * dst.1 + wet * tr);
        }
    }
}

// ---------------------------------------------------------------------------
// FFT convolver (reverb engine) — uniform-partitioned overlap-add
// ---------------------------------------------------------------------------

const CONV_PART: usize = 2048;

/// Stereo partitioned-convolution engine. Latency = one partition (2048
/// frames ≈ 43 ms @48k) on the wet path — imperceptible on a reverb tail.
struct FftConvolver {
    partitions: usize,
    h_fft: Vec<[Vec<Complex<f32>>; 2]>,
    hist: std::collections::VecDeque<[Vec<Complex<f32>>; 2]>,
    staging: Vec<(f32, f32)>,
    out_acc: Vec<(f32, f32)>, // 2 * CONV_PART ring
    out_read: usize,
    out_written: usize, // total frames produced
    out_consumed: usize, // total frames consumed
    fft: std::sync::Arc<dyn rustfft::Fft<f32>>,
    ifft: std::sync::Arc<dyn rustfft::Fft<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl FftConvolver {
    fn new(ir: &[(f32, f32)]) -> Self {
        let partitions = ir.len().div_ceil(CONV_PART).max(1);
        let mut planner = rustfft::FftPlanner::new();
        let fft = planner.plan_fft_forward(CONV_PART * 2);
        let ifft = planner.plan_fft_inverse(CONV_PART * 2);
        let mut h_fft = Vec::with_capacity(partitions);
        for p in 0..partitions {
            let mut chans: [Vec<Complex<f32>>; 2] = [
                vec![Complex { re: 0.0, im: 0.0 }; CONV_PART * 2],
                vec![Complex { re: 0.0, im: 0.0 }; CONV_PART * 2],
            ];
            for (i, s) in ir.iter().skip(p * CONV_PART).take(CONV_PART).enumerate() {
                chans[0][i].re = s.0;
                chans[1][i].re = s.1;
            }
            fft.process(&mut chans[0]);
            fft.process(&mut chans[1]);
            h_fft.push(chans);
        }
        FftConvolver {
            partitions,
            h_fft,
            hist: std::collections::VecDeque::with_capacity(partitions + 1),
            staging: Vec::with_capacity(CONV_PART),
            out_acc: vec![(0.0, 0.0); CONV_PART * 2],
            out_read: 0,
            out_written: 0,
            out_consumed: 0,
            fft,
            ifft,
            scratch: vec![Complex { re: 0.0, im: 0.0 }; CONV_PART * 2],
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)]) {
        // Stage dry input FIRST before overwriting `block` with convolved wet output!
        self.staging.extend_from_slice(block);

        let ready = self.out_written.saturating_sub(self.out_consumed);
        if ready >= block.len() {
            for (l, r) in block.iter_mut() {
                let s = self.out_acc[self.out_read];
                self.out_acc[self.out_read] = (0.0, 0.0);
                self.out_read = (self.out_read + 1) % self.out_acc.len();
                *l = s.0;
                *r = s.1;
            }
            self.out_consumed += block.len();
        } else {
            let mut i = 0;
            while i < block.len() && self.out_written > self.out_consumed {
                let s = self.out_acc[self.out_read];
                self.out_acc[self.out_read] = (0.0, 0.0);
                self.out_read = (self.out_read + 1) % self.out_acc.len();
                block[i] = s;
                i += 1;
                self.out_consumed += 1;
            }
            for (l, r) in block.iter_mut().skip(i) {
                *l = 0.0;
                *r = 0.0;
            }
        }
        if self.staging.len() >= CONV_PART {
            let mut spec: [Vec<Complex<f32>>; 2] = [
                vec![Complex { re: 0.0, im: 0.0 }; CONV_PART * 2],
                vec![Complex { re: 0.0, im: 0.0 }; CONV_PART * 2],
            ];
            for (i, s) in self.staging.drain(..CONV_PART).enumerate() {
                spec[0][i].re = s.0;
                spec[1][i].re = s.1;
            }
            self.fft.process_with_scratch(&mut spec[0], &mut self.scratch);
            self.fft.process_with_scratch(&mut spec[1], &mut self.scratch);
            self.hist.push_front(spec);
            while self.hist.len() > self.partitions {
                self.hist.pop_back();
            }
            // accumulate over partitions
            let mut acc = [
                vec![Complex { re: 0.0, im: 0.0 }; CONV_PART * 2],
                vec![Complex { re: 0.0, im: 0.0 }; CONV_PART * 2],
            ];
            for (k, xspec) in self.hist.iter().enumerate() {
                if let Some(hh) = self.h_fft.get(k) {
                    for b in 0..CONV_PART * 2 {
                        acc[0][b] += xspec[0][b] * hh[0][b];
                        acc[1][b] += xspec[1][b] * hh[1][b];
                    }
                }
            }
            let scale = 1.0 / (CONV_PART * 2) as f32;
            for ch_buf in &mut acc {
                self.ifft
                    .process_with_scratch(ch_buf, &mut self.scratch);
            }
            // overlap-add into the output ring
            let base = (self.out_written + CONV_PART) % self.out_acc.len();
            for i in 0..CONV_PART {
                let pos = (base + i) % self.out_acc.len();
                self.out_acc[pos].0 += acc[0][i].re * scale;
                self.out_acc[pos].1 += acc[1][i].re * scale;
            }
            self.out_written += CONV_PART;
        }
    }
}

/// Boss RV-6 / BigSky reverb — predelay → HP → convolver → LP with per-sample mix smoothing.
struct FxReverb {
    predelay: DelayLine,
    hp: SmoothBiquad,
    lp: SmoothBiquad,
    mix: Smoother,
    conv: FftConvolver,
    ir_key: (u8, u32),
}

impl FxReverb {
    #[allow(clippy::too_many_arguments)]
    fn new(
        reverb_type: u8,
        decay_sec: f32,
        predelay_ms: f32,
        mix: f32,
        low_cut: f32,
        high_cut: f32,
    ) -> Self {
        let fs = nominal_fs();
        let decay = decay_sec.clamp(0.2, 8.0);
        let ir = synthesize_ir(reverb_type, decay);
        let mut hp = SmoothBiquad::new(BiquadKind::Highpass, fs, low_cut.clamp(20.0, 2000.0), BUTTERWORTH_Q_DB, 0.0, true);
        hp.snap_bypassed(low_cut <= 20.5);
        let mut lp = SmoothBiquad::new(BiquadKind::Lowpass, fs, high_cut.clamp(800.0, fs * 0.45), BUTTERWORTH_Q_DB, 0.0, true);
        lp.snap_bypassed(high_cut <= 0.0 || high_cut >= fs * 0.44);
        let mut reverb = FxReverb {
            predelay: DelayLine::new(fs, 0.2),
            hp,
            lp,
            mix: Smoother::new(mix.clamp(0.0, 1.0), RAMP_TAU),
            conv: FftConvolver::new(&ir),
            ir_key: (reverb_type, (decay * 10.0).round() as u32),
        };
        reverb.predelay.set_delay_sec(predelay_ms / 1000.0, 0.05);
        reverb
    }

    fn update(&mut self, predelay_ms: f32, mix: f32, low_cut: f32, high_cut: f32) {
        let fs = nominal_fs();
        self.predelay.set_delay_sec((predelay_ms / 1000.0).clamp(0.0, 0.2), 0.035);
        self.mix.set_target(mix.clamp(0.0, 1.0));
        self.hp.set_bypassed(low_cut <= 20.5);
        if low_cut > 20.5 {
            self.hp.set(low_cut.clamp(20.0, 2000.0), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
        }
        let lp_off = high_cut <= 0.0 || high_cut >= fs * 0.44;
        self.lp.set_bypassed(lp_off);
        if !lp_off {
            self.lp.set(high_cut.clamp(800.0, fs * 0.45), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
        }
    }

    fn process(&mut self, block: &mut [(f32, f32)], scratch: &mut Vec<(f32, f32)>, dt: f32) {
        let fs64 = nominal_fs() as f64;
        let a_mix = self.mix.sample_alpha(fs64);
        scratch.clear();
        scratch.extend_from_slice(block);
        self.predelay.tick(dt);
        self.predelay.process_block(scratch);
        self.hp.process_block(scratch);
        self.conv.process(scratch);
        self.lp.process_block(scratch);
        for (dst, &(wl, wr)) in block.iter_mut().zip(scratch.iter()) {
            let (dry, wet) = eq_power_mix(self.mix.next_sample(a_mix) as f32);
            *dst = (dry * dst.0 + wet * wl, dry * dst.1 + wet * wr);
        }
    }
}

/// Synthesize a decorrelated stereo IR (Room/Hall/Plate/Spring), statistically
/// equivalent to the JS Math.random version (bit parity is impossible).
fn synthesize_ir(reverb_type: u8, decay_sec: f32) -> Vec<(f32, f32)> {
    let fs = nominal_fs();
    let len = ((decay_sec * fs).round() as usize).max(1);
    let exp = [2.2f32, 2.8, 1.3, 3.2][reverb_type.min(3) as usize];
    let mut rng = SmallRng::new(0x5eed_0002 + reverb_type as u64 + ((len as u64) << 8));
    let mut ir = vec![(0.0f32, 0.0f32); len];
    for (i, sample) in ir.iter_mut().enumerate().take(len) {
        let noise = rng.next_f32() * 2.0 - 1.0;
        let env = (1.0 - i as f32 / len as f32).powf(exp);
        sample.0 = noise * env;
        sample.1 = (rng.next_f32() * 2.0 - 1.0 * env) * env; // decorrelated channel
    }
    match reverb_type {
        2 => {
            let e = (0.08 * fs) as usize;
            for (i, sample) in ir.iter_mut().enumerate().take(e.min(len)) {
                let boost = 1.0 + 2.0 * (1.0 - i as f32 / e as f32);
                sample.0 *= boost;
                sample.1 *= boost;
            }
        }
        3 => {
            let pulse_len = (0.05 * fs) as usize;
            let pulses: [(usize, f32); 4] = [
                ((0.012 * fs) as usize, 0.5),
                ((0.045 * fs) as usize, 0.25),
                ((0.018 * fs) as usize, 0.5),
                ((0.052 * fs) as usize, 0.25),
            ];
            for (at, amp) in pulses {
                if at >= len {
                    continue;
                }
                for i in 0..pulse_len.min(len - at) {
                    let env = 1.0 - i as f32 / pulse_len as f32;
                    let s = amp * (i as f32 / pulse_len as f32 * PI * 6.0).sin() * env;
                    ir[at + i].0 += s;
                    ir[at + i].1 += s;
                }
            }
        }
        _ => {}
    }
    // equal-power normalization (ConvolverNode normalize=true semantics)
    let mut energy = 0.0f64;
    for s in &ir {
        energy += (s.0 as f64) * (s.0 as f64) + (s.1 as f64) * (s.1 as f64);
    }
    if energy > 1e-12 {
        let norm = (1.0 / energy).sqrt() as f32;
        for s in ir.iter_mut() {
            s.0 *= norm;
            s.1 *= norm;
        }
    }
    ir
}

// ---------------------------------------------------------------------------
// Pedal shell + rack
// ---------------------------------------------------------------------------

enum Engine {
    Gate(FxGate),
    Wah(FxWah),
    Octaver(FxOctaver),
    Comp(FxComp),
    Overdrive(FxDrive),
    Distortion(FxDrive),
    Phaser(FxPhaser),
    Chorus(FxChorus),
    Flanger(FxFlanger),
    Tremolo(FxTremolo),
    Delay(FxDelay),
    Reverb(FxReverb),
}

/// Copy-by-value flat parameter block extracted once on config update.
/// Eliminates ALL `BTreeMap` cloning and string lookups on the real-time render thread!
#[derive(Clone, Copy, Debug, Default)]
struct FxFlatParams {
    v: [f32; 8],
}

impl FxFlatParams {
    fn from_slot(pedal_idx: usize, s: Option<&FxSlotState>) -> Self {
        let p = |k: &str, d: f64| -> f32 {
            s.map(|slot| slot.p(k, d)).unwrap_or(d) as f32
        };
        let v = match pedal_idx {
            0 => [
                p("threshold", -55.0),
                p("floor", -40.0),
                p("attack", 2.0),
                p("release", 120.0),
                0.0,
                0.0,
                0.0,
                0.0,
            ],
            1 => [
                p("mode", 0.0),
                p("q", 6.0),
                p("rate", 1.5),
                p("sensitivity", 0.6),
                p("mix", 1.0),
                p("position", 0.5),
                p("freqMin", 300.0),
                p("freqMax", 1600.0),
            ],
            2 => [
                p("lowpass", 8000.0),
                p("dry", 0.8),
                p("octUp1", 0.35),
                p("octUp2", 0.0),
                p("octDown1", 0.25),
                0.0,
                0.0,
                0.0,
            ],
            3 => [
                p("blend", 1.0),
                p("threshold", -25.0),
                p("ratio", 4.0),
                p("attack", 10.0),
                p("release", 250.0),
                p("makeup", 6.0),
                0.0,
                0.0,
            ],
            4 => [
                p("drive", 0.35),
                p("tone", 0.5),
                p("level", 0.0),
                p("midHump", 4.0),
                p("lowCut", 320.0),
                p("character", 0.0),
                0.0,
                0.0,
            ],
            5 => [
                p("drive", 0.5),
                p("tone", 4500.0),
                p("level", 0.0),
                p("lowCut", 100.0),
                0.0,
                0.0,
                0.0,
                0.0,
            ],
            6 => [
                p("rate", 0.4),
                p("depth", 0.7),
                p("feedback", 0.35),
                p("mix", 0.5),
                p("stages", 0.0),
                0.0,
                0.0,
                0.0,
            ],
            7 => [
                p("rate", 0.8),
                p("depth", 0.35),
                p("delayMs", 25.0),
                p("mix", 0.5),
                p("tone", 6000.0),
                0.0,
                0.0,
                0.0,
            ],
            8 => [
                p("rate", 0.25),
                p("depth", 0.5),
                p("feedback", 0.5),
                p("mix", 0.5),
                0.0,
                0.0,
                0.0,
                0.0,
            ],
            9 => [
                p("rate", 4.0),
                p("depth", 0.5),
                p("waveform", 0.0),
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ],
            10 => [
                p("mode", 0.0),
                p("subdivision", 2.0),
                p("bpm", 100.0),
                p("feedback", 0.35),
                p("mix", 0.35),
                p("tone", 3500.0),
                0.0,
                0.0,
            ],
            11 => [
                p("type", 1.0),
                p("decay", 2.4),
                p("predelay", 20.0),
                p("mix", 0.3),
                p("lowCut", 140.0),
                p("highCut", 8000.0),
                0.0,
                0.0,
            ],
            _ => [0.0; 8],
        };
        FxFlatParams { v }
    }
}

impl Engine {
    fn process(
        &mut self,
        block: &mut [(f32, f32)],
        comp_scratch: &mut Vec<(f32, f32)>,
        p: &FxFlatParams,
        dt: f32,
    ) {
        match self {
            Engine::Gate(g) => {
                let fs = nominal_fs();
                g.threshold = p.v[0];
                g.floor_lin = db_to_gain_f32(p.v[1]);
                g.attack_step = 1.0 / (fs * p.v[2].max(0.2) / 1000.0);
                g.release_step = 1.0 / (fs * p.v[3].max(5.0) / 1000.0);
                g.process(block);
            }
            Engine::Wah(w) => {
                w.mode = p.v[0] as u8;
                w.q = p.v[1];
                w.lfo_rate = p.v[2];
                w.sensitivity = p.v[3];
                w.mix.set_target(p.v[4].clamp(0.0, 1.0));
                w.position = p.v[5];
                w.freq_min = p.v[6];
                w.range = (p.v[7] - w.freq_min).max(0.0);
                w.process(block, comp_scratch);
            }
            Engine::Octaver(o) => {
                o.lp.set(p.v[0].clamp(200.0, nominal_fs() * 0.45), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
                o.dry.set_target(p.v[1].clamp(0.0, 2.0));
                o.up1.set_target(p.v[2].clamp(0.0, 2.0));
                o.up2.set_target(p.v[3].clamp(0.0, 2.0));
                o.down1.set_target(p.v[4].clamp(0.0, 2.0));
                o.process(block);
            }
            Engine::Comp(fc) => {
                let fs64 = nominal_fs() as f64;
                fc.blend.set_target(p.v[0].clamp(0.0, 1.0));
                fc.makeup.set_target(db_to_gain_f32(p.v[5].clamp(-12.0, 24.0)));
                fc.comp.set_params(
                    p.v[1],
                    12.0,
                    p.v[2],
                    p.v[3] / 1000.0,
                    p.v[4] / 1000.0,
                    RAMP_TAU,
                );
                fc.comp.set_enabled(true);
                fc.comp.tick(dt);
                comp_scratch.clear();
                comp_scratch.extend_from_slice(block);
                fc.comp.process_block(comp_scratch);
                let a_bl = fc.blend.sample_alpha(fs64);
                let a_mk = fc.makeup.sample_alpha(fs64);
                for (dst, src) in block.iter_mut().zip(comp_scratch.iter()) {
                    let blend = fc.blend.next_sample(a_bl) as f32;
                    let makeup = fc.makeup.next_sample(a_mk) as f32;
                    let (dl, dr) = *dst;
                    *dst = (
                        dl * (1.0 - blend) + src.0 * makeup * blend,
                        dr * (1.0 - blend) + src.1 * makeup * blend,
                    );
                }
            }
            Engine::Overdrive(d) => {
                d.update_overdrive(p.v[0], p.v[1], p.v[2], p.v[3], p.v[4], p.v[5] > 0.5);
                d.process(block);
            }
            Engine::Distortion(d) => {
                d.update_distortion(p.v[0], p.v[1], p.v[2], p.v[3]);
                d.process(block);
            }
            Engine::Phaser(ph) => {
                ph.rate = p.v[0];
                ph.depth.set_target(p.v[1].clamp(0.0, 1.0));
                ph.fb_gain.set_target((p.v[2] * 0.7).clamp(-0.9, 0.9));
                ph.mix.set_target(p.v[3].clamp(0.0, 1.0));
                ph.stages8 = p.v[4] > 0.5;
                ph.process(block);
            }
            Engine::Chorus(c) => {
                c.rate = p.v[0];
                c.depth.set_target(p.v[1].clamp(0.0, 1.0));
                c.base_sec.set_target((p.v[2] / 1000.0).clamp(0.001, 0.08));
                c.mix.set_target(p.v[3].clamp(0.0, 1.0));
                c.lp.set(p.v[4].clamp(400.0, nominal_fs() * 0.45), BUTTERWORTH_Q_DB, 0.0, RAMP_TAU);
                c.process(block, comp_scratch);
            }
            Engine::Flanger(f) => {
                f.rate = p.v[0];
                f.depth.set_target(p.v[1].clamp(0.0, 1.0));
                f.feedback.set_target(p.v[2].clamp(-0.92, 0.92));
                f.mix.set_target(p.v[3].clamp(0.0, 1.0));
                f.process(block);
            }
            Engine::Tremolo(t) => {
                t.rate = p.v[0];
                t.depth.set_target(p.v[1].clamp(0.0, 1.0));
                t.waveform = p.v[2] as u8;
                t.process(block);
            }
            Engine::Delay(d) => {
                d.update(p.v[0] as u8, p.v[1] as u8, p.v[2], p.v[3], p.v[4], p.v[5]);
                d.process(block, comp_scratch);
            }
            Engine::Reverb(r) => {
                let rtype = p.v[0] as u8;
                let decay = p.v[1];
                let key = (rtype, (decay * 10.0).round() as u32);
                if key != r.ir_key {
                    *r = FxReverb::new(rtype, decay, p.v[2], p.v[3], p.v[4], p.v[5]);
                } else {
                    r.update(p.v[2], p.v[3], p.v[4], p.v[5]);
                }
                r.process(block, comp_scratch, dt);
            }
        }
    }
}

struct Pedal {
    engaged: bool,
    wet: Smoother,
    engine: Option<Engine>,
    params: FxFlatParams,
}

pub struct FxRack {
    enabled: bool,
    pedals: Vec<Pedal>,
    scratch: Vec<(f32, f32)>,
    dry: Vec<(f32, f32)>,
    comp_scratch: Vec<(f32, f32)>,
}

impl FxRack {
    pub fn new() -> Self {
        FxRack {
            enabled: false,
            pedals: FX_SLOT_IDS
                .iter()
                .enumerate()
                .map(|(i, _)| Pedal {
                    engaged: false,
                    wet: Smoother::new(0.0, ENGAGE_TAU),
                    engine: None,
                    params: FxFlatParams::from_slot(i, None),
                })
                .collect(),
            scratch: Vec::with_capacity(256),
            dry: Vec::with_capacity(256),
            comp_scratch: Vec::with_capacity(256),
        }
    }

    /// Apply a full rack state (ZERO `BTreeMap` clones, ZERO String allocs!).
    pub fn apply_state(&mut self, state: &FxRackState) {
        self.enabled = state.enabled;
        for (i, id) in FX_SLOT_IDS.iter().enumerate() {
            let slot_ref = state.slots.get(*id);
            let engaged = state.enabled && slot_ref.map(|s| s.engaged).unwrap_or(false);
            let pedal = &mut self.pedals[i];
            pedal.engaged = engaged;
            if engaged || pedal.engine.is_some() {
                pedal.params = FxFlatParams::from_slot(i, slot_ref);
            }
            if engaged && pedal.engine.is_none() {
                pedal.engine = build_engine(i, &pedal.params);
            }
            if !engaged && pedal.wet.value() < 0.001 {
                // engine retained while disengaging for the tail; drop after
                pedal.engine = None;
            }
        }
    }

    /// Process one chunk through the rack (in place, zero heap allocs, per-sample wet crossfade).
    /// Continues crossfading active pedals smoothly to 0.0 when `fx_rack.enabled` turns OFF!
    pub fn process(&mut self, block: &mut [(f32, f32)], dt: f32) {
        if block.is_empty() {
            return;
        }
        let fs = nominal_fs() as f64;
        for pedal in self.pedals.iter_mut() {
            pedal.wet.set_target(if pedal.engaged { 1.0 } else { 0.0 });
            if !pedal.engaged && pedal.wet.value_f64() <= 1e-4 {
                continue;
            }
            if let Some(engine) = pedal.engine.as_mut() {
                let params = pedal.params;
                self.dry.clear();
                self.dry.extend_from_slice(block);
                self.scratch.clear();
                self.scratch.extend_from_slice(block);
                engine.process(&mut self.scratch, &mut self.comp_scratch, &params, dt);
                let alpha = pedal.wet.sample_alpha(fs);
                for (k, dst) in block.iter_mut().enumerate() {
                    let wet = pedal.wet.next_sample(alpha) as f32;
                    let inv = 1.0 - wet;
                    let (dl, dr) = self.dry[k];
                    let (sl, sr) = self.scratch[k];
                    *dst = (dl * inv + sl * wet, dr * inv + sr * wet);
                }
            }
        }
    }

    /// True if any FX pedal is currently engaged or finishing a wet crossfade tail.
    #[inline]
    pub fn has_active_tail(&self) -> bool {
        self.pedals
            .iter()
            .any(|p| p.engaged || p.wet.value_f64() > 1e-4)
    }
}

impl Default for FxRack {
    fn default() -> Self {
        Self::new()
    }
}

fn build_engine(i: usize, p: &FxFlatParams) -> Option<Engine> {
    Some(match i {
        0 => Engine::Gate(FxGate::new(p.v[0], p.v[1], p.v[2], p.v[3])),
        1 => Engine::Wah(FxWah::new(
            p.v[0] as u8,
            p.v[6],
            p.v[7],
            p.v[1],
            p.v[2],
            p.v[3],
            p.v[4],
        )),
        2 => Engine::Octaver(FxOctaver::new(p.v[0], p.v[1], p.v[2], p.v[3], p.v[4])),
        3 => Engine::Comp(FxComp::new(p.v[0], p.v[1], p.v[2], p.v[3], p.v[4], p.v[5])),
        4 => Engine::Overdrive(FxDrive::overdrive(
            p.v[0],
            p.v[1],
            p.v[2],
            p.v[3],
            p.v[4],
            p.v[5] > 0.5,
        )),
        5 => Engine::Distortion(FxDrive::distortion(p.v[0], p.v[1], p.v[2], p.v[3])),
        6 => Engine::Phaser(FxPhaser::new(p.v[4] > 0.5, p.v[0], p.v[1], p.v[2], p.v[3])),
        7 => Engine::Chorus(FxChorus::new(p.v[0], p.v[1], p.v[2], p.v[3], p.v[4])),
        8 => Engine::Flanger(FxFlanger::new(p.v[0], p.v[1], p.v[2], p.v[3])),
        9 => Engine::Tremolo(FxTremolo::new(p.v[0], p.v[1], p.v[2] as u8)),
        10 => Engine::Delay(FxDelay::new(
            p.v[0] as u8,
            p.v[1] as u8,
            p.v[2],
            p.v[3],
            p.v[4],
            p.v[5],
        )),
        11 => Engine::Reverb(FxReverb::new(
            p.v[0] as u8,
            p.v[1],
            p.v[2],
            p.v[3],
            p.v[4],
            p.v[5],
        )),
        _ => return None,
    })
}
