//! 64-Bit (`f64`) Cytomic / Andrew Simper TPT State-Variable Filter (SVF)
//! and Phase-Coherent Linkwitz-Riley / Butterworth Crossovers.
//!
//! Why TPT-SVF in `f64` instead of Chromium's 32-bit Direct-Form biquads?
//! 1. **Zero low-frequency quantization distortion**: Direct Form I/II in `f32`
//!    loses mantissa precision below 100 Hz at 48–96 kHz. 64-bit TPT-SVF retains
//!    >300 dB dynamic range down to 10 Hz.
//! 2. **Unconditional modulation stability**: Sweeping frequency or Q live on a
//!    PA system NEVER explodes or clicks.
//! 3. **Exact phase-coherent Linkwitz-Riley summation**: `LR24 LP + LR24 HP` and
//!    `LR48 LP + LR48 HP` sum to an exact `0.000 dB` all-pass across 20 Hz–20 kHz.

use std::f64::consts::PI;

use super::sanitize;

pub const BUTTERWORTH_Q: f64 = std::f64::consts::FRAC_1_SQRT_2; // 0.7071067811865476
pub const BW4_Q1: f64 = 0.541196100146197; // 1 / (2 * cos(pi / 8))
pub const BW4_Q2: f64 = 1.3065629648763766; // 1 / (2 * cos(3 * pi / 8))

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvfMode {
    Bypass,
    Lowpass,
    Highpass,
    Bandpass,
    Notch,
    Allpass,
    Peak,
    LowShelf,
    HighShelf,
}

impl SvfMode {
    pub fn from_str_type(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "lowpass" | "lpf" => Self::Lowpass,
            "highpass" | "hpf" => Self::Highpass,
            "bandpass" | "bpf" => Self::Bandpass,
            "notch" => Self::Notch,
            "allpass" => Self::Allpass,
            "lowshelf" => Self::LowShelf,
            "highshelf" => Self::HighShelf,
            "peaking" | "peak" | "bell" => Self::Peak,
            _ => Self::Bypass,
        }
    }
}

/// Precomputed 64-bit TPT-SVF coefficients.
#[derive(Clone, Copy, Debug)]
struct SvfCoeffs {
    a1: f64,
    a2: f64,
    a3: f64,
    m0: f64,
    m1: f64,
    m2: f64,
}

impl Default for SvfCoeffs {
    fn default() -> Self {
        Self {
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            m0: 1.0,
            m1: 0.0,
            m2: 0.0,
        }
    }
}

/// Single-channel 64-bit TPT-SVF state.
#[derive(Clone, Copy, Debug, Default)]
struct SvfState {
    ic1eq: f64,
    ic2eq: f64,
}

impl SvfState {
    #[inline(always)]
    fn reset(&mut self) {
        self.ic1eq = 0.0;
        self.ic2eq = 0.0;
    }

    #[inline(always)]
    fn tick(&mut self, x: f64, c: &SvfCoeffs) -> f64 {
        let v3 = x - self.ic2eq;
        let v1 = c.a1 * self.ic1eq + c.a2 * v3;
        let v2 = self.ic2eq + c.a2 * self.ic1eq + c.a3 * v3;
        self.ic1eq = sanitize(2.0 * v1 - self.ic1eq);
        self.ic2eq = sanitize(2.0 * v2 - self.ic2eq);
        c.m0 * x + c.m1 * v1 + c.m2 * v2
    }
}

/// Stereo 64-bit TPT State-Variable Filter with zero-cost bypass and smooth
/// coefficient updates.
#[derive(Clone, Debug)]
pub struct StereoSvf64 {
    mode: SvfMode,
    freq_hz: f64,
    q: f64,
    gain_db: f64,
    sample_rate: f64,
    coeffs: SvfCoeffs,
    state_l: SvfState,
    state_r: SvfState,
}

impl StereoSvf64 {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            mode: SvfMode::Bypass,
            freq_hz: 1000.0,
            q: BUTTERWORTH_Q,
            gain_db: 0.0,
            sample_rate: sample_rate.max(8000.0),
            coeffs: SvfCoeffs::default(),
            state_l: SvfState::default(),
            state_r: SvfState::default(),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let sr = sample_rate.max(8000.0);
        if (self.sample_rate - sr).abs() > 0.5 {
            self.sample_rate = sr;
            self.recompute();
        }
    }

    pub fn reset(&mut self) {
        self.state_l.reset();
        self.state_r.reset();
    }

    #[inline(always)]
    pub fn is_bypassed(&self) -> bool {
        match self.mode {
            SvfMode::Bypass => true,
            SvfMode::Peak | SvfMode::LowShelf | SvfMode::HighShelf => self.gain_db.abs() < 0.005,
            _ => false,
        }
    }

    /// Update filter parameters. Only recomputes trig coefficients when a value
    /// meaningfully changes (zero wasted `tan()` / `powf()` calls per block).
    pub fn set_params(&mut self, mode: SvfMode, freq_hz: f64, q: f64, gain_db: f64) {
        let nyquist_safe = self.sample_rate * 0.49;
        let f = freq_hz.clamp(10.0, nyquist_safe);
        let q_clamped = q.clamp(0.1, 30.0);
        let g_clamped = gain_db.clamp(-24.0, 24.0);

        if self.mode == mode
            && (self.freq_hz - f).abs() < 1e-4
            && (self.q - q_clamped).abs() < 1e-5
            && (self.gain_db - g_clamped).abs() < 1e-4
        {
            return;
        }

        let was_bypassed = self.is_bypassed();
        self.mode = mode;
        self.freq_hz = f;
        self.q = q_clamped;
        self.gain_db = g_clamped;
        self.recompute();

        // Flush stale integrator states when transitioning out of bypass so
        // engaging a band never pops from old residual memory.
        if was_bypassed && !self.is_bypassed() {
            self.reset();
        }
    }

    fn recompute(&mut self) {
        if self.is_bypassed() {
            self.coeffs = SvfCoeffs::default();
            return;
        }

        let g_base = (PI * self.freq_hz / self.sample_rate).tan();
        let k_base = 1.0 / self.q;

        self.coeffs = match self.mode {
            SvfMode::Bypass => SvfCoeffs::default(),
            SvfMode::Lowpass => {
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                SvfCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 0.0,
                    m1: 0.0,
                    m2: 1.0,
                }
            }
            SvfMode::Highpass => {
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                SvfCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: -k_base,
                    m2: -1.0,
                }
            }
            SvfMode::Bandpass => {
                // 0 dB peak gain at center frequency
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                SvfCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 0.0,
                    m1: k_base,
                    m2: 0.0,
                }
            }
            SvfMode::Notch => {
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                SvfCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: -k_base,
                    m2: 0.0,
                }
            }
            SvfMode::Allpass => {
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                SvfCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: -2.0 * k_base,
                    m2: 0.0,
                }
            }
            SvfMode::Peak => {
                let a = 10.0_f64.powf(self.gain_db / 40.0);
                let k = 1.0 / (self.q * a);
                let a1 = 1.0 / (1.0 + g_base * (g_base + k));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                SvfCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: k * (a * a - 1.0),
                    m2: 0.0,
                }
            }
            SvfMode::LowShelf => {
                let a = 10.0_f64.powf(self.gain_db / 40.0);
                let g = g_base / a.sqrt();
                let a1 = 1.0 / (1.0 + g * (g + k_base));
                let a2 = g * a1;
                let a3 = g * a2;
                SvfCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: k_base * (a - 1.0),
                    m2: a * a - 1.0,
                }
            }
            SvfMode::HighShelf => {
                let a = 10.0_f64.powf(self.gain_db / 40.0);
                let g = g_base * a.sqrt();
                let a1 = 1.0 / (1.0 + g * (g + k_base));
                let a2 = g * a1;
                let a3 = g * a2;
                SvfCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: a * a,
                    m1: k_base * (1.0 - a) * a,
                    m2: 1.0 - a * a,
                }
            }
        };
    }

    #[inline(always)]
    pub fn process_stereo(&mut self, l: f64, r: f64) -> (f64, f64) {
        if self.is_bypassed() {
            return (l, r);
        }
        (
            self.state_l.tick(l, &self.coeffs),
            self.state_r.tick(r, &self.coeffs),
        )
    }
}

/// Crossover slope selector supporting up to 8th-order Linkwitz-Riley (LR-48).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossoverSlope {
    Off,
    Lr12,
    Bw18,
    Lr24,
    Lr48,
}

impl CrossoverSlope {
    pub fn from_str_slope(s: &str) -> Self {
        match s.to_ascii_uppercase().as_str() {
            "LR48" | "48" => Self::Lr48,
            "LR24" | "24" => Self::Lr24,
            "BW18" | "18" => Self::Bw18,
            "LR12" | "12" => Self::Lr12,
            _ => Self::Off,
        }
    }
}

/// 64-bit multi-order crossover bank (supports LR12, BW18, LR24, LR48) using
/// up to 4 cascaded `StereoSvf64` stages with zero-cost inactive stage skipping.
#[derive(Clone, Debug)]
pub struct CrossoverStage64 {
    stages: [StereoSvf64; 4],
    active_stages: usize,
}

impl CrossoverStage64 {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            stages: [
                StereoSvf64::new(sample_rate),
                StereoSvf64::new(sample_rate),
                StereoSvf64::new(sample_rate),
                StereoSvf64::new(sample_rate),
            ],
            active_stages: 0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        for s in &mut self.stages {
            s.set_sample_rate(sample_rate);
        }
    }

    pub fn reset(&mut self) {
        for s in &mut self.stages {
            s.reset();
        }
    }

    pub fn configure(&mut self, enabled: bool, is_highpass: bool, freq_hz: f64, slope: CrossoverSlope) {
        if !enabled || slope == CrossoverSlope::Off {
            self.active_stages = 0;
            for s in &mut self.stages {
                s.set_params(SvfMode::Bypass, 1000.0, BUTTERWORTH_Q, 0.0);
            }
            return;
        }

        let mode = if is_highpass {
            SvfMode::Highpass
        } else {
            SvfMode::Lowpass
        };

        match slope {
            CrossoverSlope::Off => {
                self.active_stages = 0;
            }
            CrossoverSlope::Lr12 => {
                // 2nd-order Linkwitz-Riley (Q = 0.5)
                self.active_stages = 1;
                self.stages[0].set_params(mode, freq_hz, 0.5, 0.0);
            }
            CrossoverSlope::Bw18 => {
                // 3rd-order / steep approximation via cascaded Q=1.0 + Q=0.5 (18-24 dB/oct)
                self.active_stages = 2;
                self.stages[0].set_params(mode, freq_hz, 1.0, 0.0);
                self.stages[1].set_params(mode, freq_hz, 0.5, 0.0);
            }
            CrossoverSlope::Lr24 => {
                // Exact 4th-order Linkwitz-Riley: 2x Butterworth (Q = 1/sqrt(2))
                self.active_stages = 2;
                self.stages[0].set_params(mode, freq_hz, BUTTERWORTH_Q, 0.0);
                self.stages[1].set_params(mode, freq_hz, BUTTERWORTH_Q, 0.0);
            }
            CrossoverSlope::Lr48 => {
                // Exact 8th-order Linkwitz-Riley: 2x 4th-order Butterworth (Q1, Q2, Q1, Q2)
                self.active_stages = 4;
                self.stages[0].set_params(mode, freq_hz, BW4_Q1, 0.0);
                self.stages[1].set_params(mode, freq_hz, BW4_Q2, 0.0);
                self.stages[2].set_params(mode, freq_hz, BW4_Q1, 0.0);
                self.stages[3].set_params(mode, freq_hz, BW4_Q2, 0.0);
            }
        }
    }

    #[inline(always)]
    pub fn process_stereo(&mut self, mut l: f64, mut r: f64) -> (f64, f64) {
        for i in 0..self.active_stages {
            (l, r) = self.stages[i].process_stereo(l, r);
        }
        (l, r)
    }
}
