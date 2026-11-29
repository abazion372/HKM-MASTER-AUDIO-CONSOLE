//! Core DSP kernels for the HKM native engine.
//!
//! Every kernel is a faithful port of the semantics the console relied on
//! (WebAudio node behavior), upgraded where the audit found degradation:
//! - biquads: RBJ cookbook with WebAudio's dB-Q convention for low/highpass
//! - smoothing: one-pole `setTargetAtTime` equivalent, ticked per 128-frame
//!   chunk (the WebAudio render quantum) so ramp granularity is identical
//! - compressor: the W3C DynamicsCompressorNode algorithm (dB-domain soft
//!   knee, one-pole ballistics, 6 ms lookahead) — the same curve operators
//!   already hear, now with zero copy and zero IPC
//! - panner: W3C equal-power stereo matrix
//! - meters/dither/pink noise: exact constants from the web implementation

use std::f32::consts::PI;

// ---------------------------------------------------------------------------
// db helpers
// ---------------------------------------------------------------------------

#[inline]
pub fn db_to_gain_f32(db: f32) -> f32 {
    if db <= -80.0 {
        0.0
    } else {
        10f32.powf(db.clamp(-80.0, 36.0) / 20.0)
    }
}

#[inline]
pub fn gain_to_db_f32(gain: f32) -> f32 {
    if gain <= 1.585e-5 {
        -96.0
    } else {
        (20.0 * gain.log10()).clamp(-96.0, 6.0)
    }
}

/// WebAudio's lowpass/highpass Q is specified in dB; −3.0103 dB ⇒ Butterworth 0.7071.
pub const BUTTERWORTH_Q_DB: f32 = -3.010299956639812;

// ---------------------------------------------------------------------------
// One-pole parameter smoother (AudioParam.setTargetAtTime equivalent)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Smoother {
    value: f32,
    target: f32,
    tau: f32,
}

impl Smoother {
    pub fn new(value: f32, tau: f32) -> Self {
        Smoother {
            value,
            target: value,
            tau: tau.max(1e-4),
        }
    }

    #[inline]
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    #[inline]
    pub fn set_tau(&mut self, tau: f32) {
        if tau.is_finite() && tau > 0.0 {
            self.tau = tau.max(1e-4);
        }
    }

    /// Advance one smoothing chunk of `dt` seconds:
    /// `v ← target + (v − target)·e^(−dt/τ)` — exactly the WebAudio law.
    #[inline]
    pub fn tick(&mut self, dt: f32) {
        let a = (-dt / self.tau).exp();
        self.value = self.target + (self.value - self.target) * a;
        if !self.value.is_finite() {
            self.value = self.target;
        }
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.value
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }
}

// ---------------------------------------------------------------------------
// RBJ biquad (WebAudio BiquadFilterNode semantics)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiquadKind {
    Lowpass,
    Highpass,
    Bandpass,
    Notch,
    Allpass,
    Peaking,
    Lowshelf,
    Highshelf,
}

#[derive(Clone, Copy, Debug)]
pub struct BiquadCoeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

impl BiquadCoeffs {
    pub fn identity() -> Self {
        BiquadCoeffs {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    /// RBJ audio-EQ-cookbook coefficients.
    ///
    /// `q_db` applies ONLY to lowpass/highpass where WebAudio specifies Q in dB
    /// (linear Q = 10^(q_db/20)); every other type takes linear Q directly.
    pub fn design(kind: BiquadKind, fs: f32, freq: f32, q: f32, gain_db: f32, q_db: bool) -> Self {
        let freq = freq.clamp(1.0, fs * 0.499985); // fs*0.48 guard parity
        let q = q.clamp(1e-4, 1e6);
        let w0 = 2.0 * PI * freq / fs;
        let cw = w0.cos();
        let sw = w0.sin();
        let q_lin = if q_db { 10f32.powf(q / 20.0) } else { q };
        let alpha = sw / (2.0 * q_lin);

        let (b0, b1, b2, a0, a1, a2) = match kind {
            BiquadKind::Lowpass => {
                let c = (1.0 - cw) / 2.0;
                (c, 1.0 - cw, c, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
            }
            BiquadKind::Highpass => {
                let c = (1.0 + cw) / 2.0;
                (c, -(1.0 + cw), c, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
            }
            BiquadKind::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cw, 1.0 - alpha),
            BiquadKind::Notch => (
                1.0 - alpha,
                -2.0 * cw,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cw,
                1.0 - alpha,
            ),
            BiquadKind::Allpass => (
                1.0 - alpha,
                -2.0 * cw,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cw,
                1.0 - alpha,
            ),
            BiquadKind::Peaking => {
                let a = 10f32.powf(gain_db / 40.0);
                (
                    1.0 + alpha * a,
                    -2.0 * cw,
                    1.0 - alpha * a,
                    1.0 + alpha / a,
                    -2.0 * cw,
                    1.0 - alpha / a,
                )
            }
            BiquadKind::Lowshelf => {
                let a = 10f32.powf(gain_db / 40.0);
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cw + sq),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cw),
                    a * ((a + 1.0) - (a - 1.0) * cw - sq),
                    (a + 1.0) + (a - 1.0) * cw + sq,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cw),
                    (a + 1.0) + (a - 1.0) * cw - sq,
                )
            }
            BiquadKind::Highshelf => {
                let a = 10f32.powf(gain_db / 40.0);
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cw + sq),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cw),
                    a * ((a + 1.0) + (a - 1.0) * cw - sq),
                    (a + 1.0) - (a - 1.0) * cw + sq,
                    2.0 * ((a - 1.0) - (a + 1.0) * cw),
                    (a + 1.0) - (a - 1.0) * cw - sq,
                )
            }
        };
        let inv_a0 = 1.0 / a0;
        BiquadCoeffs {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
        }
    }
}

/// Direct-Form-I biquad section with stereo state.
#[derive(Clone, Debug)]
pub struct Biquad {
    pub coeffs: BiquadCoeffs,
    // L state
    x1l: f32,
    x2l: f32,
    y1l: f32,
    y2l: f32,
    // R state
    x1r: f32,
    x2r: f32,
    y1r: f32,
    y2r: f32,
}

impl Biquad {
    pub fn new(coeffs: BiquadCoeffs) -> Self {
        Biquad {
            coeffs,
            x1l: 0.0,
            x2l: 0.0,
            y1l: 0.0,
            y2l: 0.0,
            x1r: 0.0,
            x2r: 0.0,
            y1r: 0.0,
            y2r: 0.0,
        }
    }

    pub fn identity() -> Self {
        Biquad::new(BiquadCoeffs::identity())
    }

    pub fn reset(&mut self) {
        self.x1l = 0.0;
        self.x2l = 0.0;
        self.y1l = 0.0;
        self.y2l = 0.0;
        self.x1r = 0.0;
        self.x2r = 0.0;
        self.y1r = 0.0;
        self.y2r = 0.0;
    }

    #[inline]
    pub fn process(&mut self, l: &mut f32, r: &mut f32) {
        let c = &self.coeffs;
        let yl = c.b0 * *l + c.b1 * self.x1l + c.b2 * self.x2l - c.a1 * self.y1l - c.a2 * self.y2l;
        let yr = c.b0 * *r + c.b1 * self.x1r + c.b2 * self.x2r - c.a1 * self.y1r - c.a2 * self.y2r;
        self.x2l = self.x1l;
        self.x1l = *l;
        self.y2l = self.y1l;
        self.y1l = yl;
        self.x2r = self.x1r;
        self.x1r = *r;
        self.y2r = self.y1r;
        self.y1r = yr;
        *l = if yl.is_finite() { yl } else { 0.0 };
        *r = if yr.is_finite() { yr } else { 0.0 };
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        for (l, r) in block.iter_mut() {
            self.process(l, r);
        }
    }
}

/// A biquad whose (freq, Q, gain) targets are smoothed per chunk before
/// coefficient redesign — the BiquadFilterNode behavior (coefficients follow
/// the smoothed AudioParams).
pub struct SmoothBiquad {
    pub kind: BiquadKind,
    pub q_db_units: bool,
    freq: Smoother,
    q: Smoother,
    gain: Smoother,
    pub filter: Biquad,
    fs: f32,
}

impl SmoothBiquad {
    pub fn new(kind: BiquadKind, fs: f32, freq: f32, q: f32, gain_db: f32, q_db_units: bool) -> Self {
        let tau = 0.015;
        SmoothBiquad {
            kind,
            q_db_units,
            freq: Smoother::new(freq, tau),
            q: Smoother::new(q, tau),
            gain: Smoother::new(gain_db, tau),
            filter: Biquad::new(BiquadCoeffs::design(
                kind, fs, freq, q, gain_db, q_db_units,
            )),
            fs,
        }
    }

    pub fn set(&mut self, freq: f32, q: f32, gain_db: f32, tau: f32) {
        self.freq.set_tau(tau);
        self.q.set_tau(tau);
        self.gain.set_tau(tau);
        self.freq.set_target(freq);
        self.q.set_target(q);
        self.gain.set_target(gain_db);
    }

    pub fn set_gain_only(&mut self, gain_db: f32, tau: f32) {
        self.gain.set_tau(tau);
        self.gain.set_target(gain_db);
    }

    pub fn set_freq_only(&mut self, freq: f32, tau: f32) {
        self.freq.set_tau(tau);
        self.freq.set_target(freq);
    }

    pub fn tick(&mut self, dt: f32) {
        self.freq.tick(dt);
        self.q.tick(dt);
        self.gain.tick(dt);
        self.filter.coeffs = BiquadCoeffs::design(
            self.kind,
            self.fs,
            self.freq.value(),
            self.q.value(),
            self.gain.value(),
            self.q_db_units,
        );
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        self.filter.process_block(block);
    }

    pub fn reset(&mut self) {
        self.filter.reset();
    }
}

// ---------------------------------------------------------------------------
// W3C DynamicsCompressorNode (strip comps, master comp/limiter, safety)
// ---------------------------------------------------------------------------

/// Faithful implementation of the WebAudio spec compressor: dB-domain
/// soft-knee static curve, one-pole attack/release on the detector in dB
/// domain, and the spec's fixed 6 ms lookahead delay on the audio path.
pub struct Compressor {
    // params (smoothed)
    threshold: Smoother, // dB
    knee: Smoother,      // dB
    ratio: Smoother,     // :1
    attack: Smoother,    // seconds (tau)
    release: Smoother,   // seconds (tau)
    // detector state
    detector_db: f32,
    // lookahead delay (spec: 6 ms), mono (gain computed from max(|L|,|R|))
    delay: Vec<(f32, f32)>,
    delay_pos: usize,
    // readback
    last_reduction_db: f32,
    enabled: bool,
}

impl Compressor {
    pub const LOOKAHEAD_SEC: f32 = 0.006;

    pub fn new(fs: f32) -> Self {
        let n = (Self::LOOKAHEAD_SEC * fs).ceil() as usize + 2;
        Compressor {
            threshold: Smoother::new(0.0, 0.02),
            knee: Smoother::new(30.0, 0.02),
            ratio: Smoother::new(1.0, 0.02),
            attack: Smoother::new(0.003, 0.02),
            release: Smoother::new(0.25, 0.02),
            detector_db: 0.0,
            delay: vec![(0.0, 0.0); n],
            delay_pos: 0,
            last_reduction_db: 0.0,
            enabled: true,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Configure with the τ constants used by the ported graphs
    /// (0.02 for comps, 0.01 for limiters).
    pub fn set_params(
        &mut self,
        threshold_db: f32,
        knee_db: f32,
        ratio: f32,
        attack_sec: f32,
        release_sec: f32,
        tau: f32,
    ) {
        self.threshold.set_tau(tau);
        self.knee.set_tau(tau);
        self.ratio.set_tau(tau);
        self.attack.set_tau(tau);
        self.release.set_tau(tau);
        self.threshold.set_target(threshold_db);
        self.knee.set_target(knee_db);
        self.ratio.set_target(ratio.clamp(1.0, 20.0));
        self.attack.set_target(attack_sec.clamp(1e-5, 0.5));
        self.release.set_target(release_sec.clamp(1e-4, 1.0));
    }

    pub fn tick(&mut self, dt: f32) {
        self.threshold.tick(dt);
        self.knee.tick(dt);
        self.ratio.tick(dt);
        self.attack.tick(dt);
        self.release.tick(dt);
    }

    /// Current gain-reduction readback in dB (0 = none, negative = reduction).
    pub fn reduction_db(&self) -> f32 {
        if self.enabled {
            self.last_reduction_db
        } else {
            0.0
        }
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if !self.enabled {
            return;
        }
        let fs = crate::engine::dsp::nominal_fs();
        let sample_dt = 1.0 / fs;
        let atk_tau = self.attack.value().max(1e-5);
        let rel_tau = self.release.value().max(1e-4);
        // WebAudio uses setTargetAtTime with attack/release as time constants:
        let atk_coef = -sample_dt / atk_tau;
        let rel_coef = -sample_dt / rel_tau;
        let threshold = self.threshold.value();
        let knee = self.knee.value().max(0.0);
        let ratio = self.ratio.value().max(1.0);
        let n = self.delay.len();
        let mut pos = self.delay_pos;

        for (l, r) in block.iter_mut() {
            // detector input: max magnitude of the (dry, un-delayed) signal
            let x = l.abs().max(r.abs());
            let x_db = 20.0 * (x + 1e-9).log10();
            // static curve (soft knee, spec)
            let y_db = if x_db <= threshold - knee / 2.0 {
                x_db
            } else if x_db >= threshold + knee / 2.0 {
                threshold + (x_db - threshold) / ratio
            } else {
                x_db
                    + (1.0 / ratio - 1.0)
                        * (x_db - threshold + knee / 2.0)
                        * (x_db - threshold + knee / 2.0)
                        / (2.0 * knee)
            };
            let gain_db = y_db - x_db;
            // one-pole ballistics in dB domain
            let coef = if gain_db < self.detector_db {
                atk_coef
            } else {
                rel_coef
            };
            self.detector_db += (gain_db - self.detector_db) * coef.coef_exp();
            self.last_reduction_db = self.detector_db;
            // lookahead: write now, read 6 ms later, apply gain to delayed audio
            let out = self.delay[pos];
            self.delay[pos] = (*l, *r);
            pos = (pos + 1) % n;
            let g = db_to_gain_f32(self.detector_db);
            *l = out.0 * g;
            *r = out.1 * g;
        }
        self.delay_pos = pos;
    }
}

trait CoefExp {
    fn coef_exp(&self) -> f32;
}
impl CoefExp for f32 {
    #[inline]
    fn coef_exp(&self) -> f32 {
        1.0 - self.exp()
    }
}

// ---------------------------------------------------------------------------
// W3C StereoPannerNode (equal-power, stereo input branch)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct StereoPanner {
    pan: Smoother, // −1..+1
}

impl StereoPanner {
    pub fn new() -> Self {
        StereoPanner {
            pan: Smoother::new(0.0, 0.015),
        }
    }

    pub fn set_pan(&mut self, pan: f32) {
        self.pan.set_target(pan.clamp(-1.0, 1.0));
    }

    pub fn tick(&mut self, dt: f32) {
        self.pan.tick(dt);
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        let p = self.pan.value();
        if p.abs() < 1e-4 {
            return;
        }
        let x = (p + 1.0) * 0.5;
        // W3C stereo-input equal-power matrix
        let (gl_l, gl_r, gr_l, gr_r) = if x <= 0.5 {
            let cosx = (x * PI / 2.0).cos();
            let sinx = (x * PI / 2.0).sin();
            (cosx, sinx, 1.0, 0.0)
        } else {
            let cosx = ((1.0 - x) * PI / 2.0).cos();
            let sinx = ((1.0 - x) * PI / 2.0).sin();
            (1.0, 0.0, sinx, cosx)
        };
        for (l, r) in block.iter_mut() {
            let li = *l;
            let ri = *r;
            *l = gl_l * li + gr_l * ri;
            *r = gl_r * li + gr_r * ri;
        }
    }
}

// ---------------------------------------------------------------------------
// Stereo width matrix
// ---------------------------------------------------------------------------

pub struct WidthMatrix {
    same: Smoother,
    cross: Smoother,
}

impl WidthMatrix {
    pub fn new() -> Self {
        WidthMatrix {
            same: Smoother::new(1.0, 0.015),
            cross: Smoother::new(0.0, 0.015),
        }
    }

    /// `width` 0..1.5 (1 = passthrough).
    pub fn set_width(&mut self, width: f32) {
        let w = width.clamp(0.0, 1.5);
        self.same.set_target((1.0 + w) / 2.0);
        self.cross.set_target((1.0 - w) / 2.0);
    }

    pub fn tick(&mut self, dt: f32) {
        self.same.tick(dt);
        self.cross.tick(dt);
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        let s = self.same.value();
        let c = self.cross.value();
        if (s - 1.0).abs() < 1e-6 && c.abs() < 1e-6 {
            return;
        }
        for (l, r) in block.iter_mut() {
            let li = *l;
            let ri = *r;
            *l = s * li + c * ri;
            *r = c * li + s * ri;
        }
    }
}

// ---------------------------------------------------------------------------
// Fractional delay (linear interpolation — DelayNode semantics)
// ---------------------------------------------------------------------------

pub struct DelayLine {
    buffer: Vec<(f32, f32)>,
    write: usize,
    max_sec: f32,
    fs: f32,
    delay: Smoother, // seconds
}

impl DelayLine {
    pub fn new(fs: f32, max_sec: f32) -> Self {
        let n = (max_sec * fs).ceil() as usize + 3;
        DelayLine {
            buffer: vec![(0.0, 0.0); n],
            write: 0,
            max_sec,
            fs,
            delay: Smoother::new(0.0, 0.015),
        }
    }

    pub fn set_delay_sec(&mut self, sec: f32, tau: f32) {
        self.delay.set_tau(tau);
        self.delay.set_target(sec.clamp(0.0, self.max_sec));
    }

    pub fn tick(&mut self, dt: f32) {
        self.delay.tick(dt);
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        let n = self.buffer.len();
        let d_samples = self.delay.value() * self.fs;
        for (l, r) in block.iter_mut() {
            self.buffer[self.write] = (*l, *r);
            // read position: write + 1 − delay (delay=0 ⇒ read next sample)
            let read_pos = self.write as f32 + 1.0 - d_samples;
            let idx = read_pos.floor();
            let frac = read_pos - idx;
            let i0 = (idx.rem_euclid(n as f32)) as usize;
            let i1 = (i0 + 1) % n;
            let s0 = self.buffer[i0];
            let s1 = self.buffer[i1];
            *l = s0.0 + (s1.0 - s0.0) * frac;
            *r = s0.1 + (s1.1 - s0.1) * frac;
            self.write = (self.write + 1) % n;
        }
    }

    pub fn reset(&mut self) {
        self.buffer.fill((0.0, 0.0));
    }
}

// ---------------------------------------------------------------------------
// RMS / peak meter (analyser semantics, mono downmix)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct Meter {
    pub sum_sq: f64,
    pub count: u64,
    pub peak: f32,
    window: usize,
}

impl Meter {
    pub fn new() -> Self {
        Meter {
            sum_sq: 0.0,
            count: 0,
            peak: 0.0,
            window: 1024,
        }
    }

    pub fn with_window(window: usize) -> Self {
        Meter {
            sum_sq: 0.0,
            count: 0,
            peak: 0.0,
            window: window.max(64),
        }
    }

    /// Feed one analysis window worth of samples; call `read` afterwards.
    #[inline]
    pub fn feed(&mut self, block: &[(f32, f32)]) {
        for (l, r) in block {
            self.push_stereo(*l, *r);
        }
    }

    /// Feed a stereo pair as a mono downmix (AnalyserNode semantics).
    #[inline]
    pub fn push_stereo(&mut self, l: f32, r: f32) {
        let m = 0.5 * (l + r);
        self.push_sample(m);
    }

    /// Feed a single-channel sample (per-L / per-R analyser taps).
    #[inline]
    pub fn push_sample(&mut self, m: f32) {
        if m.is_finite() {
            self.sum_sq += (m as f64) * (m as f64);
            let a = m.abs();
            if a > self.peak {
                self.peak = a;
            }
        }
        self.count += 1;
        // keep the window bounded (rolling approximation)
        if self.count > self.window as u64 * 4 {
            self.count = self.window as u64;
            self.sum_sq *= 0.25;
        }
    }

    pub fn read_rms_db(&self) -> f32 {
        if self.count == 0 {
            return -96.0;
        }
        let rms = (self.sum_sq / self.count as f64).sqrt();
        gain_to_db_f32(rms as f32)
    }

    pub fn read_peak_db(&self) -> f32 {
        gain_to_db_f32(self.peak)
    }

    pub fn reset(&mut self) {
        self.sum_sq = 0.0;
        self.count = 0;
        self.peak = 0.0;
    }
}

// ---------------------------------------------------------------------------
// Pink noise generator (Paul Kellet filter, −20 dBFS calibrated)
// ---------------------------------------------------------------------------

pub struct PinkNoise {
    b: [f32; 7],
    cal_gain: f32,
    rng: SmallRng,
}

impl PinkNoise {
    pub fn new() -> Self {
        PinkNoise {
            b: [0.0; 7],
            cal_gain: 0.85, // matches the web calibration constant
            rng: SmallRng::new(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(7),
            ),
        }
    }

    #[inline]
    pub fn next_sample(&mut self) -> f32 {
        let white = (self.rng.next_f32() * 2.0 - 1.0) * 0.03536;
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + white * 0.0555179;
        b[1] = 0.99332 * b[1] + white * 0.0750759;
        b[2] = 0.96900 * b[2] + white * 0.1538520;
        b[3] = 0.86650 * b[3] + white * 0.3104856;
        b[4] = 0.55000 * b[4] + white * 0.5329522;
        b[5] = -0.7616 * b[5] - white * 0.0168980;
        let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + white * 0.5362;
        b[6] = white * 0.115926;
        (out * self.cal_gain).clamp(-0.95, 0.95)
    }
}

/// xorshift32 PRNG — deterministic seed from the clock, no external crates.
pub struct SmallRng {
    state: u32,
}

impl SmallRng {
    pub fn new(seed: u64) -> Self {
        SmallRng {
            state: (seed as u32) | 1,
        }
    }

    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }

    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        self.next_u32() as f32 / u32::MAX as f32
    }
}

// ---------------------------------------------------------------------------
// TPDF dither for integer output conversion
// ---------------------------------------------------------------------------

pub struct TpdfDither {
    rng: SmallRng,
    enabled: bool,
}

impl TpdfDither {
    pub fn new(enabled: bool) -> Self {
        TpdfDither {
            rng: SmallRng::new(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(42),
            ),
            enabled,
        }
    }

    /// Quantize a float sample to `bits`-bit integer range with TPDF dither.
    #[inline]
    pub fn quantize(&mut self, x: f32, bits: u32) -> f32 {
        if !self.enabled || bits >= 32 {
            return x.clamp(-1.0, 1.0);
        }
        let levels = (1u64 << (bits - 1)) as f32;
        let r = self.rng.next_f32() - self.rng.next_f32(); // TPDF in [−1, 1]
        (x * levels + r * 0.5).round() / levels
    }
}

// ---------------------------------------------------------------------------
// Nominal sample rate (set once by the engine at stream open; the kernels
// only need it for coefficient design and it is refreshed on rebuild)
// ---------------------------------------------------------------------------

use std::sync::atomic::{AtomicU32, Ordering};
static NOMINAL_FS: AtomicU32 = AtomicU32::new(48_000);

pub fn set_nominal_fs(fs: f32) {
    NOMINAL_FS.store(fs.max(1000.0) as u32, Ordering::Relaxed);
}

pub fn nominal_fs() -> f32 {
    NOMINAL_FS.load(Ordering::Relaxed) as f32
}
