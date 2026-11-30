//! 64-Bit (`f64`) Reference Audio DSP Primitives.
//!
//! All internal summing, gain staging, EQ, crossovers, and dynamics run in
//! IEEE-754 double precision (`f64`, >300 dB internal dynamic range, zero
//! low-frequency filter coefficient quantization noise).

pub mod dynamics;
pub mod master;
pub mod strip;
pub mod svf;
pub mod zone;

/// Convert decibels to linear gain (`f64`). Values at or below -120 dB map cleanly to 0.0.
#[inline(always)]
pub fn db_to_lin(db: f64) -> f64 {
    if !db.is_finite() || db <= -120.0 {
        0.0
    } else {
        10.0_f64.powf(db * 0.05)
    }
}

/// Convert linear amplitude to decibels (`f64`), clamped to `[-120.0, 24.0]`.
#[inline(always)]
pub fn lin_to_db(lin: f64) -> f64 {
    let a = lin.abs();
    if !a.is_finite() || a <= 1e-6 {
        -120.0
    } else {
        (20.0 * a.log10()).clamp(-120.0, 24.0)
    }
}

/// Digital-silence floor (-140 dBFS) for zero-CPU idle fast paths & dither blackout.
pub const SILENCE_THRESH_F64: f64 = 1e-7;

/// Flush IEEE-754 subnormals/denormals and sanitize NaN/Infinity on the audio thread
/// so an IIR state variable can NEVER poison a live bus or cause CPU spikes.
#[inline(always)]
pub fn sanitize(x: f64) -> f64 {
    if !x.is_finite() || x.abs() < 1e-24 {
        0.0
    } else {
        x
    }
}

/// Exponential parameter smoother (1-pole lowpass) to eliminate zipper noise / clicks
/// whenever an operator moves a fader, pan, or trim knob live during a service.
#[derive(Clone, Debug)]
pub struct SmoothParam {
    current: f64,
    target: f64,
    coeff: f64,
}

impl SmoothParam {
    pub fn new(initial: f64, tau_sec: f64, sample_rate: f64) -> Self {
        let mut s = Self {
            current: initial,
            target: initial,
            coeff: 1.0,
        };
        s.set_time_constant(tau_sec, sample_rate);
        s
    }

    pub fn set_time_constant(&mut self, tau_sec: f64, sample_rate: f64) {
        let sr = sample_rate.max(8000.0);
        let tau = tau_sec.max(0.0002);
        self.coeff = 1.0 - (-1.0 / (tau * sr)).exp();
    }

    #[inline(always)]
    pub fn set_target(&mut self, target: f64) {
        self.target = if target.is_finite() { target } else { 0.0 };
    }

    #[inline(always)]
    pub fn snap(&mut self, value: f64) {
        let v = if value.is_finite() { value } else { 0.0 };
        self.current = v;
        self.target = v;
    }

    #[inline(always)]
    pub fn target(&self) -> f64 {
        self.target
    }

    #[inline(always)]
    pub fn is_settled(&self) -> bool {
        (self.target - self.current).abs() < 1e-9
    }

    #[inline(always)]
    pub fn next(&mut self) -> f64 {
        let diff = self.target - self.current;
        if diff.abs() < 1e-12 {
            self.current = self.target;
        } else {
            self.current += diff * self.coeff;
        }
        self.current
    }
}

/// Fast, allocation-free Triangular Probability Density Function (TPDF) dither
/// generator for bit-accurate 16-bit and 24-bit integer DAC quantization.
/// Automatically blacks out to exact digital `0` during sustained digital silence
/// (>= 64 samples below -140 dBFS) so high-gain PA amps emit ZERO idle hiss!
#[derive(Clone, Debug)]
pub struct TpdfDither {
    state: u64,
    silent_streak: u32,
}

impl TpdfDither {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
            silent_streak: 0,
        }
    }

    #[inline(always)]
    fn is_blackout_silence(&mut self, sample: f64) -> bool {
        if !sample.is_finite() || sample.abs() < SILENCE_THRESH_F64 {
            self.silent_streak = self.silent_streak.saturating_add(1);
            self.silent_streak >= 64
        } else {
            self.silent_streak = 0;
            false
        }
    }

    /// SplitMix64 uniform in `[-0.5, +0.5]`.
    #[inline(always)]
    fn next_uniform(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        // Convert top 53 bits to [-0.5, 0.5)
        ((z >> 11) as f64) * (1.0 / ((1u64 << 53) as f64)) - 0.5
    }

    /// Quantize `f64` in `[-1.0, 1.0]` to signed 16-bit PCM with 1 LSB TPDF dither.
    #[inline(always)]
    pub fn quantize_i16(&mut self, sample: f64) -> i16 {
        if self.is_blackout_silence(sample) {
            return 0;
        }
        let tpdf = self.next_uniform() + self.next_uniform(); // [-1.0, 1.0] triangular
        let scaled = (sample.clamp(-1.0, 1.0) * 32767.0 + tpdf).round();
        scaled.clamp(-32768.0, 32767.0) as i16
    }

    /// Quantize `f64` in `[-1.0, 1.0]` to 24-bit signed integer stored left-aligned
    /// in an `i32` container (standard WASAPI 24-in-32 / ASIO Int32LSB) with 1 LSB TPDF dither.
    #[inline(always)]
    pub fn quantize_i24_in_i32(&mut self, sample: f64) -> i32 {
        if self.is_blackout_silence(sample) {
            return 0;
        }
        let tpdf = self.next_uniform() + self.next_uniform();
        let scaled = (sample.clamp(-1.0, 1.0) * 8_388_607.0 + tpdf).round();
        let i24 = scaled.clamp(-8_388_608.0, 8_388_607.0) as i32;
        i24 << 8
    }

    /// Quantize `f64` in `[-1.0, 1.0]` to packed 3-byte signed 24-bit little-endian PCM.
    #[inline(always)]
    pub fn quantize_i24_le(&mut self, sample: f64) -> [u8; 3] {
        if self.is_blackout_silence(sample) {
            return [0, 0, 0];
        }
        let tpdf = self.next_uniform() + self.next_uniform();
        let scaled = (sample.clamp(-1.0, 1.0) * 8_388_607.0 + tpdf).round();
        let i24 = scaled.clamp(-8_388_608.0, 8_388_607.0) as i32;
        let bytes = i24.to_le_bytes();
        [bytes[0], bytes[1], bytes[2]]
    }
}

/// Calibrated `-20 dBFS` stereo pink noise generator (Paul Kellet's accurate 7-pole
/// -3 dB/octave filter in 64-bit `f64`) for speaker alignment & calibration tests.
#[derive(Clone, Debug)]
pub struct PinkNoiseGen64 {
    rng_l: u64,
    rng_r: u64,
    b_l: [f64; 7],
    b_r: [f64; 7],
}

impl PinkNoiseGen64 {
    pub fn new() -> Self {
        Self {
            rng_l: 0x1234_5678_9ABC_DEF0,
            rng_r: 0xFEDC_BA98_7654_3210,
            b_l: [0.0; 7],
            b_r: [0.0; 7],
        }
    }

    #[inline(always)]
    fn white(state: &mut u64) -> f64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        ((z >> 11) as f64) * (2.0 / ((1u64 << 53) as f64)) - 1.0
    }

    #[inline(always)]
    fn step_channel(state: &mut u64, b: &mut [f64; 7]) -> f64 {
        let w = Self::white(state);
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.1538520;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let pink = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115926;
        // Scale so RMS sits cleanly near -20 dBFS (~0.10 RMS)
        pink * 0.029
    }

    #[inline(always)]
    pub fn next_stereo(&mut self) -> (f64, f64) {
        (
            Self::step_channel(&mut self.rng_l, &mut self.b_l),
            Self::step_channel(&mut self.rng_r, &mut self.b_r),
        )
    }
}
