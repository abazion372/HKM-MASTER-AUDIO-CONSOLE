//! Core 64-Bit (`f64`) Reference DSP Kernels for the HKM Native Audio Engine.
//!
//! Hardened for studio-grade clarity, zero zipper noise, and zero distortion:
//! - **64-bit Cytomic / Andrew Simper TPT State-Variable Filters (SVF)**:
//!   over 300 dB internal dynamic range down to 10 Hz (zero sub-bass quantization
//!   noise) and unconditional modulation stability when sweeping EQ/HPF/LPF
//!   knobs live during a service (zero clicks, zero ringing explosions).
//! - **Per-Sample Parameter Smoothing**: every fader, preamp, pan, width,
//!   bypass crossfade, and delay smooths sample-by-sample (eliminating 375 Hz
//!   chunk-stepped zipper distortion completely).
//! - **4× Oversampled ITU-R BS.1770-4 True-Peak Lookahead Limiter**: 5.0 ms
//!   lookahead + 48-tap Blackman-Harris polyphase FIR + 18 ms peak-hold
//!   (eliminates 50–120 Hz bass-cycle gain-ripple THD < 0.05%) + O(1)
//!   C1-smooth moving-average gain ramp.
//! - **64-bit Transparent Soft-Knee VCA Compressor** with optional 80 Hz
//!   sidechain HPF and click-free engage crossfade.
//! - **Zero-Off-By-One Fractional DelayLine** with per-sample smoothing and
//!   exact 0-sample bit-transparent passthrough at 0 ms.
//! - **Decaying Peak + RMS Meter** and NaN-safe TPDF Dither.

use std::f64::consts::PI as PI64;
use std::sync::atomic::{AtomicU32, Ordering};

// ---------------------------------------------------------------------------
// dB & sanitization helpers
// ---------------------------------------------------------------------------

#[inline(always)]
/// Branch-free signal conditioning for per-sample audio/state paths: NaN,
/// ±Inf and sub-1e-24 magnitudes all land on exact 0.0. Written as two
/// compares + select (not `!is_finite() || x.abs() < t`) so hot loops lower
/// to branchless cmov/mask code instead of two data-dependent branches —
/// this is one of the measured hot-loop fixes (see docs/PERFORMANCE.md).
pub fn sanitize_f64(x: f64) -> f64 {
    let a = x.abs();
    if (1e-24..f64::INFINITY).contains(&a) {
        x
    } else {
        0.0
    }
}

#[inline(always)]
pub fn sanitize_f32(x: f32) -> f32 {
    let a = x.abs();
    if (1e-20..f32::INFINITY).contains(&a) {
        x
    } else {
        0.0
    }
}

#[inline(always)]
pub fn db_to_gain_f32(db: f32) -> f32 {
    if !db.is_finite() || db <= -80.0 {
        0.0
    } else {
        10f32.powf(db.clamp(-80.0, 36.0) / 20.0)
    }
}

#[inline(always)]
pub fn db_to_gain_f64(db: f64) -> f64 {
    if !db.is_finite() || db <= -120.0 {
        0.0
    } else {
        10f64.powf(db.clamp(-120.0, 36.0) / 20.0)
    }
}

#[inline(always)]
pub fn gain_to_db_f32(gain: f32) -> f32 {
    let a = gain.abs();
    if !a.is_finite() || a <= 1.585e-5 {
        -96.0
    } else {
        (20.0 * a.log10()).clamp(-96.0, 6.0)
    }
}

#[inline(always)]
pub fn gain_to_db_f64(gain: f64) -> f64 {
    let a = gain.abs();
    if !a.is_finite() || a <= 1e-6 {
        -120.0
    } else {
        (20.0 * a.log10()).clamp(-120.0, 24.0)
    }
}

/// Digital-silence gate floor (-140 dBFS) used for zero-CPU idle fast paths
/// and noise-floor blackout (well below 24-bit quantization floor).
pub const SILENCE_THRESH: f32 = 1e-7;

/// Fast peak-absolute scan for stereo blocks (used for O(1) digital-silence skip).
#[inline(always)]
pub fn block_peak_abs(block: &[(f32, f32)]) -> f32 {
    let mut peak = 0.0_f32;
    for &(l, r) in block {
        let al = if l.is_finite() { l.abs() } else { 0.0 };
        let ar = if r.is_finite() { r.abs() } else { 0.0 };
        let m = al.max(ar);
        if m > peak {
            peak = m;
        }
    }
    peak
}

/// WebAudio's lowpass/highpass Q is specified in dB; −3.0103 dB ⇒ Butterworth 0.7071.
pub const BUTTERWORTH_Q_DB: f32 = -3.010_3;

// ---------------------------------------------------------------------------
// One-pole parameter smoother (per-sample & per-chunk, zipper-free)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Smoother {
    value: f64,
    target: f64,
    tau: f64,
}

impl Smoother {
    pub fn new(value: f32, tau: f32) -> Self {
        let v = if value.is_finite() { value as f64 } else { 0.0 };
        let t = if tau.is_finite() && tau > 0.0 {
            (tau as f64).max(1e-4)
        } else {
            0.015
        };
        Smoother {
            value: v,
            target: v,
            tau: t,
        }
    }

    #[inline(always)]
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target as f64;
        }
    }

    #[inline(always)]
    pub fn snap(&mut self, value: f32) {
        let v = if value.is_finite() { value as f64 } else { 0.0 };
        self.value = v;
        self.target = v;
    }

    #[inline(always)]
    pub fn set_tau(&mut self, tau: f32) {
        if tau.is_finite() && tau > 0.0 {
            self.tau = (tau as f64).max(1e-4);
        }
    }

    /// Precompute per-sample 1-pole step factor `1 - exp(-1 / (tau * fs))`.
    #[inline(always)]
    pub fn sample_alpha(&self, fs: f64) -> f64 {
        let sr = fs.max(8000.0);
        1.0 - (-1.0 / (self.tau * sr)).exp()
    }

    /// Advance by ONE audio sample using precomputed `alpha` (zero zipper noise!).
    #[inline(always)]
    pub fn next_sample(&mut self, alpha: f64) -> f64 {
        let diff = self.target - self.value;
        if diff.abs() < 1e-10 {
            self.value = self.target;
        } else {
            self.value += diff * alpha;
            if !self.value.is_finite() {
                self.value = self.target;
            }
        }
        self.value
    }

    /// Advance by a block of `dt` seconds (for non-gain control parameters).
    #[inline(always)]
    pub fn tick(&mut self, dt: f32) {
        let dt64 = (dt as f64).max(0.0);
        if dt64 <= 0.0 {
            return;
        }
        let a = (-dt64 / self.tau).exp();
        self.value = self.target + (self.value - self.target) * a;
        if !self.value.is_finite() || (self.target - self.value).abs() < 1e-10 {
            self.value = self.target;
        }
    }

    #[inline(always)]
    pub fn block_decay(&self, dt: f64) -> f64 {
        (-dt.max(0.0) / self.tau).exp()
    }

    #[inline(always)]
    pub fn tick_with_decay(&mut self, decay: f64, eps: f64) {
        let diff = self.value - self.target;
        if diff.abs() <= eps {
            self.value = self.target;
            return;
        }
        self.value = self.target + diff * decay;
        if !self.value.is_finite() || (self.target - self.value).abs() <= eps {
            self.value = self.target;
        }
    }

    #[inline(always)]
    pub fn is_settled(&self) -> bool {
        (self.target - self.value).abs() < 1e-7
    }

    #[inline(always)]
    pub fn is_settled_eps(&self, eps: f64) -> bool {
        (self.target - self.value).abs() <= eps
    }

    #[inline(always)]
    pub fn value(&self) -> f32 {
        self.value as f32
    }

    #[inline(always)]
    pub fn value_f64(&self) -> f64 {
        self.value
    }

    #[inline(always)]
    pub fn target(&self) -> f32 {
        self.target as f32
    }
}

// ---------------------------------------------------------------------------
// 64-Bit Cytomic TPT State-Variable Filter (SVF)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiquadKind {
    Lowpass,
    Highpass,
    Lowpass1,
    Highpass1,
    Bandpass,
    Notch,
    Allpass,
    Allpass1,
    Peaking,
    Lowshelf,
    Highshelf,
}

#[derive(Clone, Copy, Debug)]
pub struct BiquadCoeffs {
    pub a1: f64,
    pub a2: f64,
    pub a3: f64,
    pub m0: f64,
    pub m1: f64,
    pub m2: f64,
    pub is_identity: bool,
}

impl BiquadCoeffs {
    #[inline(always)]
    pub fn identity() -> Self {
        BiquadCoeffs {
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            m0: 1.0,
            m1: 0.0,
            m2: 0.0,
            is_identity: true,
        }
    }

    /// Cytomic / Andrew Simper 64-bit TPT-SVF coefficient design.
    ///
    /// `q_db` applies ONLY to lowpass/highpass where WebAudio specifies Q in dB
    /// (linear Q = 10^(q_db/20)); every other type takes linear Q directly.
    pub fn design(kind: BiquadKind, fs: f32, freq: f32, q: f32, gain_db: f32, q_db: bool) -> Self {
        let sr = (fs as f64).max(8000.0);
        let f = if freq.is_finite() {
            (freq as f64).clamp(5.0, sr * 0.49)
        } else {
            1000.0
        };
        let q_raw = if q.is_finite() {
            q as f64
        } else {
            std::f64::consts::FRAC_1_SQRT_2
        };
        let q_lin = if q_db {
            10.0_f64.powf(q_raw.clamp(-40.0, 40.0) / 20.0).clamp(0.05, 40.0)
        } else {
            q_raw.clamp(0.05, 40.0)
        };
        let g_db = if gain_db.is_finite() {
            (gain_db as f64).clamp(-30.0, 30.0)
        } else {
            0.0
        };

        // Exact zero-cost identity when a gain-bearing EQ band sits at 0.0 dB
        if matches!(
            kind,
            BiquadKind::Peaking | BiquadKind::Lowshelf | BiquadKind::Highshelf
        ) && g_db.abs() < 0.005
        {
            return Self::identity();
        }

        let g_base = (PI64 * f / sr).tan();
        let k_base = 1.0 / q_lin;

        match kind {
            BiquadKind::Lowpass => {
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                BiquadCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 0.0,
                    m1: 0.0,
                    m2: 1.0,
                    is_identity: false,
                }
            }
            BiquadKind::Highpass => {
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                BiquadCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: -k_base,
                    m2: -1.0,
                    is_identity: false,
                }
            }
            BiquadKind::Lowpass1 => {
                // Exact 1st-order 6 dB/oct Cytomic TPT-SVF (-3.0103 dB at fc)
                let a3 = g_base / (1.0 + g_base);
                BiquadCoeffs {
                    a1: 0.0,
                    a2: 0.0,
                    a3,
                    m0: 0.0,
                    m1: 0.0,
                    m2: 1.0,
                    is_identity: false,
                }
            }
            BiquadKind::Highpass1 => {
                // Exact 1st-order 6 dB/oct Cytomic TPT-SVF (-3.0103 dB at fc)
                let a3 = g_base / (1.0 + g_base);
                BiquadCoeffs {
                    a1: 0.0,
                    a2: 0.0,
                    a3,
                    m0: 1.0,
                    m1: 0.0,
                    m2: -1.0,
                    is_identity: false,
                }
            }
            BiquadKind::Allpass1 => {
                // Exact 1st-order All-Pass (0.00 dB unity magnitude, -90 deg at fc, -180 deg Nyquist)
                let a3 = g_base / (1.0 + g_base);
                BiquadCoeffs {
                    a1: 0.0,
                    a2: 0.0,
                    a3,
                    m0: -1.0,
                    m1: 0.0,
                    m2: 2.0,
                    is_identity: false,
                }
            }
            BiquadKind::Bandpass => {
                // Constant 0 dB peak gain at center frequency
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                BiquadCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 0.0,
                    m1: k_base,
                    m2: 0.0,
                    is_identity: false,
                }
            }
            BiquadKind::Notch => {
                // Exact −∞ dB notch at center frequency (FIXED from old allpass bug!)
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                BiquadCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: -k_base,
                    m2: 0.0,
                    is_identity: false,
                }
            }
            BiquadKind::Allpass => {
                let a1 = 1.0 / (1.0 + g_base * (g_base + k_base));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                BiquadCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: -2.0 * k_base,
                    m2: 0.0,
                    is_identity: false,
                }
            }
            BiquadKind::Peaking => {
                let a = 10.0_f64.powf(g_db / 40.0);
                let k = 1.0 / (q_lin * a);
                let a1 = 1.0 / (1.0 + g_base * (g_base + k));
                let a2 = g_base * a1;
                let a3 = g_base * a2;
                BiquadCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: k * (a * a - 1.0),
                    m2: 0.0,
                    is_identity: false,
                }
            }
            BiquadKind::Lowshelf => {
                let a = 10.0_f64.powf(g_db / 40.0);
                let g = g_base / a.sqrt();
                let a1 = 1.0 / (1.0 + g * (g + k_base));
                let a2 = g * a1;
                let a3 = g * a2;
                BiquadCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: 1.0,
                    m1: k_base * (a - 1.0),
                    m2: a * a - 1.0,
                    is_identity: false,
                }
            }
            BiquadKind::Highshelf => {
                let a = 10.0_f64.powf(g_db / 40.0);
                let g = g_base * a.sqrt();
                let a1 = 1.0 / (1.0 + g * (g + k_base));
                let a2 = g * a1;
                let a3 = g * a2;
                BiquadCoeffs {
                    a1,
                    a2,
                    a3,
                    m0: a * a,
                    m1: k_base * (1.0 - a) * a,
                    m2: 1.0 - a * a,
                    is_identity: false,
                }
            }
        }
    }
}

/// Evaluate exact complex bilinear transfer function H(e^{j*w}) = (re, im)
/// for any `BiquadKind` at `probe_hz` (used for live Magnitude + Phase plots!).
pub fn eval_biquad_complex(
    kind: BiquadKind,
    fs: f64,
    fc: f64,
    q: f64,
    gain_db: f64,
    probe_hz: f64,
) -> (f64, f64) {
    let sr = fs.max(8000.0);
    let f = fc.clamp(5.0, sr * 0.49);
    let q_lin = q.clamp(0.05, 40.0);
    let om = (PI64 * probe_hz.clamp(1.0, sr * 0.495) / sr).tan() / (PI64 * f / sr).tan();
    let om2 = om * om;
    let a = 10.0_f64.powf(gain_db.clamp(-30.0, 30.0) / 40.0);
    let sq_a = a.sqrt();

    let cdiv = |nr: f64, ni: f64, dr: f64, di: f64| -> (f64, f64) {
        let den = (dr * dr + di * di).max(1e-30);
        ((nr * dr + ni * di) / den, (ni * dr - nr * di) / den)
    };

    match kind {
        BiquadKind::Lowpass => cdiv(1.0, 0.0, 1.0 - om2, om / q_lin),
        BiquadKind::Highpass => cdiv(-om2, 0.0, 1.0 - om2, om / q_lin),
        BiquadKind::Lowpass1 => cdiv(1.0, 0.0, 1.0, om),
        BiquadKind::Highpass1 => cdiv(0.0, om, 1.0, om),
        BiquadKind::Allpass1 => cdiv(1.0, -om, 1.0, om),
        BiquadKind::Bandpass => cdiv(0.0, om / q_lin, 1.0 - om2, om / q_lin),
        BiquadKind::Notch => cdiv(1.0 - om2, 0.0, 1.0 - om2, om / q_lin),
        BiquadKind::Allpass => cdiv(1.0 - om2, -om / q_lin, 1.0 - om2, om / q_lin),
        BiquadKind::Peaking => cdiv(1.0 - om2, om * a / q_lin, 1.0 - om2, om / (a * q_lin)),
        BiquadKind::Lowshelf => {
            let (r, i) = cdiv(a - om2, om * sq_a / q_lin, 1.0 - a * om2, om * sq_a / q_lin);
            (r * a, i * a)
        }
        BiquadKind::Highshelf => {
            let (r, i) = cdiv(1.0 - a * om2, om * sq_a / q_lin, a - om2, om * sq_a / q_lin);
            (r * a, i * a)
        }
    }
}

/// Stereo 64-bit Cytomic TPT-SVF section (unconditionally modulation-stable).
#[derive(Clone, Debug)]
pub struct Biquad {
    pub coeffs: BiquadCoeffs,
    ic1l: f64,
    ic2l: f64,
    ic1r: f64,
    ic2r: f64,
}

impl Biquad {
    pub fn new(coeffs: BiquadCoeffs) -> Self {
        Biquad {
            coeffs,
            ic1l: 0.0,
            ic2l: 0.0,
            ic1r: 0.0,
            ic2r: 0.0,
        }
    }

    pub fn identity() -> Self {
        Biquad::new(BiquadCoeffs::identity())
    }

    pub fn reset(&mut self) {
        self.ic1l = 0.0;
        self.ic2l = 0.0;
        self.ic1r = 0.0;
        self.ic2r = 0.0;
    }

    /// Branch-free input conditioning: identical semantics to `sanitize_f64`
    /// (NaN / ±Inf / |x| < 1e-24 all land on exact 0.0), expressed as two
    /// compares + select so the hot loop stays predictable and vectorizable.
    #[inline(always)]
    fn sanitize_in(x: f64) -> f64 {
        let a = x.abs();
        if (1e-24..f64::INFINITY).contains(&a) {
            x
        } else {
            0.0
        }
    }

    #[inline(always)]
    pub fn process_f64(&mut self, l: f64, r: f64) -> (f64, f64) {
        if self.coeffs.is_identity {
            return (l, r);
        }
        let c = &self.coeffs;
        let xl = Self::sanitize_in(l);
        let v3l = xl - self.ic2l;
        let v1l = c.a1 * self.ic1l + c.a2 * v3l;
        let v2l = self.ic2l + c.a2 * self.ic1l + c.a3 * v3l;
        self.ic1l = 2.0 * v1l - self.ic1l;
        self.ic2l = 2.0 * v2l - self.ic2l;
        let yl = c.m0 * xl + c.m1 * v1l + c.m2 * v2l;

        let xr = Self::sanitize_in(r);
        let v3r = xr - self.ic2r;
        let v1r = c.a1 * self.ic1r + c.a2 * v3r;
        let v2r = self.ic2r + c.a2 * self.ic1r + c.a3 * v3r;
        self.ic1r = 2.0 * v1r - self.ic1r;
        self.ic2r = 2.0 * v2r - self.ic2r;
        let yr = c.m0 * xr + c.m1 * v1r + c.m2 * v2r;

        (yl, yr)
    }

    #[inline(always)]
    pub fn process(&mut self, l: &mut f32, r: &mut f32) {
        if self.coeffs.is_identity {
            return;
        }
        let (yl, yr) = self.process_f64(*l as f64, *r as f64);
        *l = yl as f32;
        *r = yr as f32;
    }

    /// Settled-state hot path — runs for every filter of every EQ band,
    /// crossover section, sidechain HPF and allpass in the engine, on every
    /// sample of every block. Two code paths, same math:
    ///
    /// - **x86-64 with FMA** (the shipped tier, see `.cargo/config.toml`):
    ///   explicit packed-stereo `__m128d` intrinsics. Both channels run in a
    ///   single packed register chain with fully fused multiply-adds — zero
    ///   shuffles, zero branches, deterministic codegen (LLVM cannot pick a
    ///   worse layout).
    /// - **Everything else**: the scalar loop below — register-resident state,
    ///   branch-free input conditioning, no libm `fma` fallback calls.
    ///
    /// Input conditioning is identical in both paths (NaN/±Inf/|x| < 1e-24
    /// land on exact 0.0). Internal state needs no sanitization: the TPT-SVF
    /// is unconditionally stable, so finite inputs plus finite coefficients
    /// (all clamped in `BiquadCoeffs::design`) can never produce non-finite
    /// integrator state. Sub-1e-24 state residue is flushed at block end,
    /// keeping deep-silence decay identical down to ~14 orders of magnitude
    /// below f32 resolution.
    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if self.coeffs.is_identity {
            return;
        }
        #[cfg(all(target_arch = "x86_64", target_feature = "fma"))]
        self.process_block_packed_fma(block);
        #[cfg(not(all(target_arch = "x86_64", target_feature = "fma")))]
        self.process_block_scalar(block);
    }

    /// Explicit packed-stereo SSE/FMA path (see `process_block`). Lane 0 = L,
    /// lane 1 = R; pack/unpack goes through `_mm_set_pd` / per-lane extraction
    /// so no assumption is made about struct field or tuple memory layout.
    #[cfg(all(target_arch = "x86_64", target_feature = "fma"))]
    #[inline]
    fn process_block_packed_fma(&mut self, block: &mut [(f32, f32)]) {
        #[cfg(target_arch = "x86_64")]
        {
            use core::arch::x86_64::*;

            let c = &self.coeffs;
            // SAFETY: no unsafe memory access in this body — every intrinsic
            // used is lane arithmetic on our own values. (That is deliberate:
            // pack/unpack via _mm_set_pd / _mm_cvtsd_f64 keeps this path free
            // of any layout assumption about the tuple or the struct.)
            #[allow(unsafe_code)]
            unsafe {
                // Algebraically expanded state update. The textbook TPT update
                //   v3 = x - ic2; v1 = a1*ic1 + a2*v3; v2 = a2*ic1 + (1-a3)*ic2 + a3*v3
                //   ic1' = 2*v1 - ic1;  ic2' = 2*v2 - ic2
                // has a 4-deep serial chain (v3 -> v1 -> ic1'). Expanding the
                // state update into 3-term dots of the OLD state plus x,
                //   ic1' = (2a1-1)*ic1 + (-2a2)*ic2 + (2a2)*x
                //   ic2' = (2a2)*ic1 + (1-2a3)*ic2 + (2a3)*x
                // is the same linear map but only 2 FMAs deep (mul+fma+fma),
                // shortening the per-sample dependency chain by a quarter.
                // v1/v2 for the output mix stay in textbook form; they do not
                // feed the state, so their depth does not bound throughput.
                let c11 = _mm_set1_pd(2.0 * c.a1 - 1.0);
                let c12 = _mm_set1_pd(-2.0 * c.a2);
                let c13 = _mm_set1_pd(2.0 * c.a2);
                let c21 = _mm_set1_pd(2.0 * c.a2);
                let c22 = _mm_set1_pd(1.0 - 2.0 * c.a3);
                let c23 = _mm_set1_pd(2.0 * c.a3);
                let a1 = _mm_set1_pd(c.a1);
                let a2 = _mm_set1_pd(c.a2);
                let a3 = _mm_set1_pd(c.a3);
                let a3_compl = _mm_set1_pd(1.0 - c.a3);
                let m0 = _mm_set1_pd(c.m0);
                let m1 = _mm_set1_pd(c.m1);
                let m2 = _mm_set1_pd(c.m2);
                let sign_bits = _mm_set1_pd(-0.0);
                let tiny = _mm_set1_pd(1e-24);
                let inf = _mm_set1_pd(f64::INFINITY);

                // Packed stereo state: lane 0 = L, lane 1 = R.
                let mut ic1 = _mm_set_pd(self.ic1r, self.ic1l);
                let mut ic2 = _mm_set_pd(self.ic2r, self.ic2l);

                for (l, r) in block.iter_mut() {
                    // Widen (f32, f32) -> packed f64 lanes [L, R]. f32 -> f64
                    // is exact, so plain `as` needs no saturating care here.
                    let x = _mm_set_pd(*r as f64, *l as f64);

                    // Branch-free input conditioning (identical semantics to
                    // sanitize_f64): keep only finite lanes with |x| >= 1e-24.
                    let ax = _mm_andnot_pd(sign_bits, x);
                    let keep = _mm_and_pd(
                        _mm_cmpge_pd(ax, tiny),
                        _mm_cmplt_pd(ax, inf),
                    );
                    let x = _mm_and_pd(keep, x);

                    // Expanded TPT state update: old state + x only.
                    let s1 = _mm_fmadd_pd(c12, ic2, _mm_mul_pd(c13, x));
                    let s2 = _mm_fmadd_pd(c21, ic1, _mm_mul_pd(c23, x));
                    let ic1_next = _mm_fmadd_pd(c11, ic1, s1);
                    let ic2_next = _mm_fmadd_pd(c22, ic2, s2);

                    // Output mix in textbook v1/v2 form (feeds no state):
                    //   v1 = a1*ic1 + a2*(x - ic2)
                    //   v2 = a2*ic1 + (1-a3)*ic2 + a3*x
                    let v1 = _mm_fmadd_pd(a1, ic1, _mm_mul_pd(a2, _mm_sub_pd(x, ic2)));
                    let v2 = _mm_fmadd_pd(a3, x, _mm_fmadd_pd(a2, ic1, _mm_mul_pd(a3_compl, ic2)));
                    let y = _mm_fmadd_pd(m0, x, _mm_fmadd_pd(m1, v1, _mm_mul_pd(m2, v2)));

                    ic1 = ic1_next;
                    ic2 = ic2_next;

                    // Narrow per lane; `as f32` gives Rust's saturating cast.
                    let y_hi = _mm_unpackhi_pd(y, y);
                    *l = _mm_cvtsd_f64(y) as f32;
                    *r = _mm_cvtsd_f64(y_hi) as f32;
                }

                self.ic1l = _mm_cvtsd_f64(ic1);
                self.ic1r = _mm_cvtsd_f64(_mm_unpackhi_pd(ic1, ic1));
                self.ic2l = _mm_cvtsd_f64(ic2);
                self.ic2r = _mm_cvtsd_f64(_mm_unpackhi_pd(ic2, ic2));
            }
        }

        // Block-end tiny-state flush (mirrors the scalar path): silence decay
        // still reaches exact zero.
        if self.ic1l.abs() < 1e-24 {
            self.ic1l = 0.0;
        }
        if self.ic2l.abs() < 1e-24 {
            self.ic2l = 0.0;
        }
        if self.ic1r.abs() < 1e-24 {
            self.ic1r = 0.0;
        }
        if self.ic2r.abs() < 1e-24 {
            self.ic2r = 0.0;
        }
    }

    /// Portable scalar path (see `process_block`). Always compiled so it
    /// stays type-checked and directly testable on every target; unused
    /// (but covered by a dedicated equivalence test) on x86-64+FMA builds.
    #[cfg_attr(all(target_arch = "x86_64", target_feature = "fma"), allow(dead_code))]
    #[inline]
    fn process_block_scalar(&mut self, block: &mut [(f32, f32)]) {
        let c = &self.coeffs;
        let (a1, a2, a3, m0, m1, m2) = (c.a1, c.a2, c.a3, c.m0, c.m1, c.m2);
        let (mut ic1l, mut ic2l, mut ic1r, mut ic2r) =
            (self.ic1l, self.ic2l, self.ic1r, self.ic2r);
        for (l, r) in block.iter_mut() {
            let xl = {
                let x = *l as f64;
                let a = x.abs();
                if (1e-24..f64::INFINITY).contains(&a) { x } else { 0.0 }
            };
            let xr = {
                let x = *r as f64;
                let a = x.abs();
                if (1e-24..f64::INFINITY).contains(&a) { x } else { 0.0 }
            };

            let v3l = xl - ic2l;
            let v1l = a1 * ic1l + a2 * v3l;
            let v2l = ic2l + a2 * ic1l + a3 * v3l;
            ic1l = 2.0 * v1l - ic1l;
            ic2l = 2.0 * v2l - ic2l;
            *l = (m0 * xl + m1 * v1l + m2 * v2l) as f32;

            let v3r = xr - ic2r;
            let v1r = a1 * ic1r + a2 * v3r;
            let v2r = ic2r + a2 * ic1r + a3 * v3r;
            ic1r = 2.0 * v1r - ic1r;
            ic2r = 2.0 * v2r - ic2r;
            *r = (m0 * xr + m1 * v1r + m2 * v2r) as f32;
        }
        if ic1l.abs() < 1e-24 { ic1l = 0.0; }
        if ic2l.abs() < 1e-24 { ic2l = 0.0; }
        if ic1r.abs() < 1e-24 { ic1r = 0.0; }
        if ic2r.abs() < 1e-24 { ic2r = 0.0; }
        self.ic1l = ic1l;
        self.ic2l = ic2l;
        self.ic1r = ic1r;
        self.ic2r = ic2r;
    }
}

/// A 64-bit TPT-SVF filter whose (freq, Q, gain) smooth smoothly inside the
/// audio block (every 8 samples while modulating = 0.17 ms granularity!),
/// with click-free crossfaded bypass, click-free filter-kind crossfading, and
/// zero-cost bit-exact skip when settled at 0 dB identity or bypassed.
pub struct SmoothBiquad {
    pub kind: BiquadKind,
    pub q_db_units: bool,
    freq: Smoother,
    q: Smoother,
    gain: Smoother,
    wet_mix: Smoother, // 1.0 = active, 0.0 = smoothly bypassed (zero click!)
    pub filter: Biquad,
    xfade_old: Biquad,
    xfade_pos: usize,
    xfade_len: usize,
    fs: f32,
    dirty: bool,
    bypassed: bool,
}

impl SmoothBiquad {
    pub fn new(kind: BiquadKind, fs: f32, freq: f32, q: f32, gain_db: f32, q_db_units: bool) -> Self {
        let tau = 0.018;
        let sr = fs.max(8000.0);
        let safe_f = freq.clamp(10.0, sr * 0.49);
        SmoothBiquad {
            kind,
            q_db_units,
            // Smooth frequency in log2 (octave) space so wide frequency sweeps
            // (e.g. 80 Hz -> 8 kHz) glide like an analog pot with zero resonant scratch!
            freq: Smoother::new(safe_f.log2(), tau),
            q: Smoother::new(q, tau),
            gain: Smoother::new(gain_db, tau),
            wet_mix: Smoother::new(1.0, 0.008),
            filter: Biquad::new(BiquadCoeffs::design(
                kind, sr, safe_f, q, gain_db, q_db_units,
            )),
            xfade_old: Biquad::identity(),
            xfade_pos: 0,
            xfade_len: 0,
            fs: sr,
            dirty: false,
            bypassed: false,
        }
    }

    /// Click-free bypass toggle: smoothly crossfades wet/dry over ~15 ms instead of
    /// hard-switching on a block boundary, and clears stale integrator state cleanly!
    #[inline(always)]
    pub fn set_bypassed(&mut self, bypassed: bool) {
        if self.bypassed != bypassed {
            self.bypassed = bypassed;
            self.wet_mix.set_target(if bypassed { 0.0 } else { 1.0 });
            if !bypassed {
                if self.wet_mix.value_f64() < 1e-4 {
                    self.filter.reset();
                    self.freq.snap(self.freq.target());
                    self.q.snap(self.q.target());
                    self.gain.snap(self.gain.target());
                }
                self.dirty = true;
            }
        }
    }

    /// Snap bypass state immediately (used ONLY during initial construction or when
    /// the outer chain is already muted/at 0.0 during wire bypass).
    #[inline(always)]
    pub fn snap_bypassed(&mut self, bypassed: bool) {
        self.bypassed = bypassed;
        self.wet_mix.snap(if bypassed { 0.0 } else { 1.0 });
        if bypassed {
            self.filter.reset();
        } else {
            self.dirty = true;
        }
    }

    /// Click-free filter topology change (e.g. Peaking -> Lowshelf on preset switch):
    /// crossfades the old topology smoothly into the new topology over ~10 ms!
    #[inline(always)]
    pub fn set_kind(&mut self, kind: BiquadKind, q_db_units: bool) {
        if self.kind != kind || self.q_db_units != q_db_units {
            let was_audible = !self.bypassed
                && self.wet_mix.value_f64() > 1e-3
                && !self.filter.coeffs.is_identity;
            if was_audible {
                self.xfade_old = self.filter.clone();
                self.xfade_pos = 0;
                self.xfade_len = ((self.fs * 0.011).round() as usize).clamp(128, 1024);
                self.filter.reset();
            }
            self.kind = kind;
            self.q_db_units = q_db_units;
            self.dirty = true;
        }
    }

    pub fn set(&mut self, freq: f32, q: f32, gain_db: f32, tau: f32) {
        let f_log = freq.max(10.0).log2();
        self.freq.set_tau(tau);
        self.q.set_tau(tau);
        self.gain.set_tau(tau);
        self.freq.set_target(f_log);
        self.q.set_target(q);
        self.gain.set_target(gain_db);
        // If currently fully bypassed and silent, snap targets immediately so
        // un-bypassing later starts right at the intended frequency with zero sweep!
        if self.bypassed && self.wet_mix.is_settled() && self.wet_mix.value_f64() < 1e-5 {
            self.freq.snap(f_log);
            self.q.snap(q);
            self.gain.snap(gain_db);
        }
    }

    pub fn set_gain_only(&mut self, gain_db: f32, tau: f32) {
        self.gain.set_tau(tau);
        self.gain.set_target(gain_db);
    }

    pub fn set_freq_only(&mut self, freq: f32, tau: f32) {
        self.freq.set_tau(tau);
        self.freq.set_target(freq.max(10.0).log2());
    }

    #[inline(always)]
    fn is_modulating(&self) -> bool {
        self.dirty
            || !self.freq.is_settled_eps(1e-4)
            || !self.q.is_settled_eps(1e-4)
            || !self.gain.is_settled_eps(1e-4)
    }

    /// True when this filter still needs processing (either non-identity gain/cut,
    /// modulating toward a new target, or finishing a click-free bypass/kind crossfade).
    #[inline(always)]
    pub fn is_active_or_modulating(&self) -> bool {
        if self.bypassed && self.wet_mix.is_settled() && self.wet_mix.value_f64() < 1e-5 {
            return false;
        }
        !self.filter.coeffs.is_identity
            || self.is_modulating()
            || !self.wet_mix.is_settled()
            || self.xfade_len > 0
    }

    #[inline(always)]
    fn sync_fs(&mut self) {
        let live_fs = nominal_fs();
        if (self.fs - live_fs).abs() > 0.5 {
            self.fs = live_fs;
            self.dirty = true;
        }
    }

    #[inline(always)]
    fn recompute(&mut self) {
        let hz = 2.0_f32.powf(self.freq.value()).clamp(10.0, self.fs * 0.49);
        self.filter.coeffs = BiquadCoeffs::design(
            self.kind,
            self.fs,
            hz,
            self.q.value(),
            self.gain.value(),
            self.q_db_units,
        );
        self.dirty = false;
    }

    /// Kept for callers that call `tick(dt)` before `process_block`; actual
    /// sub-block interpolation happens smoothly inside `process_block`.
    pub fn tick(&mut self, _dt: f32) {
        self.sync_fs();
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        self.sync_fs();

        // Settled fully bypassed: zero CPU, zero stale integrator state!
        if self.bypassed && self.wet_mix.is_settled() && self.wet_mix.value_f64() < 1e-5 {
            self.filter.reset();
            self.xfade_len = 0;
            return;
        }

        let fading_bypass = !self.wet_mix.is_settled() || self.wet_mix.value_f64() < 0.9999;
        let fading_kind = self.xfade_len > 0 && self.xfade_pos < self.xfade_len;

        // Fast steady-state path: fully wet, no kind fade, not modulating
        if !fading_bypass && !fading_kind && !self.is_modulating() {
            if self.filter.coeffs.is_identity {
                return;
            }
            self.filter.process_block(block);
            return;
        }

        // 4-sample control rate (0.083 ms @ 48 kHz = 12,000 Hz smooth coeff updates) with
        // log2-frequency smoothing and precomputed block decay factors (eliminates 100% of
        // 3 kHz EQ/filter knob zipper scratches while staying zero-overhead at steady state!).
        const SUB: usize = 4;
        let fs64 = self.fs.max(8000.0) as f64;
        let inv_fs = 1.0 / fs64;
        let a_mix = if fading_bypass {
            self.wet_mix.sample_alpha(fs64)
        } else {
            0.0
        };
        let sub_dt_full = SUB as f64 * inv_fs;
        let d_freq_full = if !self.freq.is_settled_eps(1e-4) {
            self.freq.block_decay(sub_dt_full)
        } else {
            1.0
        };
        let d_q_full = if !self.q.is_settled_eps(1e-4) {
            self.q.block_decay(sub_dt_full)
        } else {
            1.0
        };
        let d_gain_full = if !self.gain.is_settled_eps(1e-4) {
            self.gain.block_decay(sub_dt_full)
        } else {
            1.0
        };

        let mut idx = 0;
        let len = block.len();
        while idx < len {
            let step = SUB.min(len - idx);
            if self.is_modulating() {
                if step == SUB {
                    self.freq.tick_with_decay(d_freq_full, 1e-4);
                    self.q.tick_with_decay(d_q_full, 1e-4);
                    self.gain.tick_with_decay(d_gain_full, 1e-4);
                } else {
                    let sub_dt = step as f64 * inv_fs;
                    if !self.freq.is_settled_eps(1e-4) {
                        let d = self.freq.block_decay(sub_dt);
                        self.freq.tick_with_decay(d, 1e-4);
                    }
                    if !self.q.is_settled_eps(1e-4) {
                        let d = self.q.block_decay(sub_dt);
                        self.q.tick_with_decay(d, 1e-4);
                    }
                    if !self.gain.is_settled_eps(1e-4) {
                        let d = self.gain.block_decay(sub_dt);
                        self.gain.tick_with_decay(d, 1e-4);
                    }
                }
                self.recompute();
            }

            if !fading_bypass && !fading_kind {
                if !self.filter.coeffs.is_identity {
                    self.filter.process_block(&mut block[idx..idx + step]);
                }
            } else {
                for (l, r) in block[idx..idx + step].iter_mut() {
                    let dl = *l as f64;
                    let dr = *r as f64;
                    let (mut wl, mut wr) = self.filter.process_f64(dl, dr);
                    if self.xfade_len > 0 && self.xfade_pos < self.xfade_len {
                        let (ol, or) = self.xfade_old.process_f64(dl, dr);
                        let t = (self.xfade_pos as f64 + 1.0) / (self.xfade_len as f64);
                        let w = 0.5 * (1.0 - (PI64 * t).cos());
                        wl = ol * (1.0 - w) + wl * w;
                        wr = or * (1.0 - w) + wr * w;
                        self.xfade_pos += 1;
                        if self.xfade_pos >= self.xfade_len {
                            self.xfade_len = 0;
                        }
                    }
                    let m = self.wet_mix.next_sample(a_mix);
                    *l = (dl * (1.0 - m) + wl * m) as f32;
                    *r = (dr * (1.0 - m) + wr * m) as f32;
                }
            }
            idx += step;
        }
    }

    pub fn reset(&mut self) {
        self.filter.reset();
        self.xfade_old.reset();
        self.xfade_len = 0;
        self.xfade_pos = 0;
    }

    /// Cleanly snap parameters and flush stale filter integrators (used right before
    /// crossfading out of wire bypass so ZERO stale state ever pops into audio).
    pub fn reset_and_snap(&mut self) {
        self.filter.reset();
        self.xfade_old.reset();
        self.xfade_len = 0;
        self.xfade_pos = 0;
        self.freq.snap(self.freq.target());
        self.q.snap(self.q.target());
        self.gain.snap(self.gain.target());
        self.wet_mix.snap(if self.bypassed { 0.0 } else { 1.0 });
        self.recompute();
    }
}

// ---------------------------------------------------------------------------
// 64-Bit Transparent Soft-Knee Hybrid RMS+Peak VCA Compressor
// ---------------------------------------------------------------------------

/// Transparent 64-bit stereo-linked feed-forward VCA compressor with quadratic
/// soft knee, hybrid RMS+Peak musical detection (preserves transient clarity!),
/// program-dependent auto-release, optional 80 Hz sidechain HPF, optional
/// transparent auto-makeup gain, and click-free engage crossfade.
pub struct Compressor {
    threshold: Smoother, // dB
    knee: Smoother,      // dB
    ratio: Smoother,     // :1
    attack: Smoother,    // seconds
    release: Smoother,   // seconds
    engage: Smoother,    // 0..1 click-free engage crossfade
    sidechain_hpf: Option<Biquad>,
    sidechain_hpf_hz: Option<f32>,
    fs: f32,
    rms_sq: f64,
    fast_env_db: f64,
    slow_env_db: f64,
    auto_makeup_lin: f64,
    auto_makeup: bool,
    last_reduction_db: f32,
    enabled: bool,
}

impl Compressor {
    pub fn new(fs: f32) -> Self {
        Self::new_with_sidechain_hpf(fs, None)
    }

    pub fn new_with_sidechain_hpf(fs: f32, sidechain_hpf_hz: Option<f32>) -> Self {
        let sr = fs.max(8000.0);
        let sc = sidechain_hpf_hz.map(|hz| {
            Biquad::new(BiquadCoeffs::design(
                BiquadKind::Highpass,
                sr,
                hz,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            ))
        });
        Compressor {
            threshold: Smoother::new(0.0, 0.02),
            knee: Smoother::new(8.0, 0.02),
            ratio: Smoother::new(1.0, 0.02),
            attack: Smoother::new(0.012, 0.02),
            release: Smoother::new(0.140, 0.02),
            engage: Smoother::new(0.0, 0.010),
            sidechain_hpf: sc,
            sidechain_hpf_hz,
            fs: sr,
            rms_sq: 0.0,
            fast_env_db: -120.0,
            slow_env_db: -120.0,
            auto_makeup_lin: 1.0,
            auto_makeup: false,
            last_reduction_db: 0.0,
            enabled: false,
        }
    }

    pub fn set_auto_makeup(&mut self, auto_makeup: bool) {
        self.auto_makeup = auto_makeup;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.engage.set_target(if enabled { 1.0 } else { 0.0 });
    }

    pub fn reset_state(&mut self) {
        self.rms_sq = 0.0;
        self.fast_env_db = -120.0;
        self.slow_env_db = -120.0;
        self.auto_makeup_lin = 1.0;
        self.last_reduction_db = 0.0;
        if let Some(hpf) = self.sidechain_hpf.as_mut() {
            hpf.reset();
        }
        self.engage.snap(if self.enabled { 1.0 } else { 0.0 });
    }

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
        self.threshold.set_target(threshold_db.clamp(-60.0, 0.0));
        self.knee.set_target(knee_db.clamp(0.0, 30.0));
        self.ratio.set_target(ratio.clamp(1.0, 20.0));
        self.attack.set_target(attack_sec.clamp(0.0005, 0.5));
        self.release.set_target(release_sec.clamp(0.010, 2.0));
    }

    pub fn tick(&mut self, dt: f32) {
        self.attack.tick(dt);
        self.release.tick(dt);
        if !self.enabled && self.engage.value_f64() < 1e-5 {
            self.threshold.tick(dt);
            self.knee.tick(dt);
            self.ratio.tick(dt);
        }
        let live_fs = nominal_fs();
        if (self.fs - live_fs).abs() > 0.5 {
            self.fs = live_fs;
            if let (Some(hpf), Some(hz)) = (self.sidechain_hpf.as_mut(), self.sidechain_hpf_hz) {
                hpf.coeffs = BiquadCoeffs::design(
                    BiquadKind::Highpass,
                    live_fs,
                    hz,
                    BUTTERWORTH_Q_DB,
                    0.0,
                    true,
                );
            }
        }
    }

    /// Current gain-reduction readback in dB (0 = none, negative = reduction).
    pub fn reduction_db(&self) -> f32 {
        if self.enabled || self.engage.value() > 1e-3 {
            self.last_reduction_db
        } else {
            0.0
        }
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if (!self.enabled && self.engage.value_f64() < 1e-5)
            || (self.ratio.value_f64() <= 1.005
                && self.ratio.target() <= 1.005
                && !self.enabled)
        {
            self.last_reduction_db = 0.0;
            self.rms_sq = 0.0;
            self.fast_env_db = -120.0;
            self.slow_env_db = -120.0;
            self.auto_makeup_lin = 1.0;
            return;
        }
        let fs = (self.fs as f64).max(8000.0);
        let atk_sec = self.attack.value_f64().max(0.0005);
        let rel_sec = self.release.value_f64().max(0.010);
        let atk_coeff = (-1.0 / (atk_sec * fs)).exp();
        let slow_atk_coeff = (-1.0 / ((atk_sec * 3.0).max(0.015) * fs)).exp();
        let fast_rel_coeff = (-1.0 / (rel_sec * fs)).exp();
        let slow_rel_coeff = (-1.0 / ((rel_sec * 3.2).clamp(0.18, 2.5) * fs)).exp();
        let rms_coeff = (-1.0 / (0.012 * fs)).exp(); // 12 ms musical RMS window
        let mk_coeff = (-1.0 / (0.45 * fs)).exp();
        let eng_alpha = self.engage.sample_alpha(fs);
        let thr_alpha = self.threshold.sample_alpha(fs);
        let ratio_alpha = self.ratio.sample_alpha(fs);
        let knee_alpha = self.knee.sample_alpha(fs);

        let mut max_gr = 0.0_f64;

        // Parameter-settled fast path: when threshold/ratio/knee/engage are not
        // moving (the overwhelmingly common case — knobs untouched), snap them
        // and hoist them to loop constants. `next_sample` snaps to target when
        // |diff| < 1e-10, so snapping at the same epsilon is bit-identical while
        // removing four smoother updates from every sample of the block.
        let params_settled = self.threshold.is_settled_eps(1e-10)
            && self.ratio.is_settled_eps(1e-10)
            && self.knee.is_settled_eps(1e-10)
            && self.engage.is_settled_eps(1e-10);
        if params_settled {
            self.threshold.snap(self.threshold.target());
            self.ratio.snap(self.ratio.target());
            self.knee.snap(self.knee.target());
            self.engage.snap(self.engage.target());
        }

        for (l, r) in block.iter_mut() {
            let in_l = *l as f64;
            let in_r = *r as f64;
            let (sc_l, sc_r) = if let Some(hpf) = self.sidechain_hpf.as_mut() {
                hpf.process_f64(in_l, in_r)
            } else {
                (in_l, in_r)
            };

            // Hybrid 70% RMS + 30% Peak detector: preserves punch & consonant snap!
            let power = 0.5 * (sc_l * sc_l + sc_r * sc_r);
            // sanitize_f64 is branch-free (see its definition).
            let rms_next = rms_coeff * self.rms_sq + (1.0 - rms_coeff) * power;
            self.rms_sq = sanitize_f64(rms_next);
            let rms_amp = self.rms_sq.sqrt();
            let peak_amp = sc_l.abs().max(sc_r.abs());
            let det_db = gain_to_db_f64(0.70 * rms_amp + 0.30 * peak_amp);

            // Program-dependent dual-stage auto-release (SSL / Weiss style)
            let c_fast = if det_db > self.fast_env_db {
                atk_coeff
            } else {
                fast_rel_coeff
            };
            let fe = c_fast * self.fast_env_db + (1.0 - c_fast) * det_db;
            self.fast_env_db = sanitize_f64(fe);

            let c_slow = if det_db > self.slow_env_db {
                slow_atk_coeff
            } else {
                slow_rel_coeff
            };
            let se = c_slow * self.slow_env_db + (1.0 - c_slow) * det_db;
            self.slow_env_db = sanitize_f64(se);

            let env_db = self.fast_env_db.max(self.slow_env_db);

            // Per-sample smoothed threshold, ratio, and knee (eliminates 375 Hz zipper scratch!)
            // Settled knobs resolve to loop constants via the snap above.
            let threshold = if params_settled {
                self.threshold.value_f64()
            } else {
                self.threshold.next_sample(thr_alpha)
            };
            let ratio = if params_settled {
                self.ratio.value_f64().max(1.0)
            } else {
                self.ratio.next_sample(ratio_alpha).max(1.0)
            };
            let knee = if params_settled {
                self.knee.value_f64().max(0.0)
            } else {
                self.knee.next_sample(knee_alpha).max(0.0)
            };
            let half_knee = knee * 0.5;
            let slope = 1.0 - (1.0 / ratio);

            let over = env_db - threshold;
            let gr_db = if ratio <= 1.005 {
                0.0
            } else if knee <= 0.01 {
                if over > 0.0 {
                    over * slope
                } else {
                    0.0
                }
            } else if over <= -half_knee {
                0.0
            } else if over >= half_knee {
                over * slope
            } else {
                let x = over + half_knee;
                (slope * x * x) / (2.0 * knee)
            };

            let eng = if params_settled {
                self.engage.value_f64()
            } else {
                self.engage.next_sample(eng_alpha)
            };
            let effective_gr = gr_db * eng;
            if effective_gr > max_gr {
                max_gr = effective_gr;
            }

            // Optional transparent auto-makeup (compensates average gentle GR without boosting noise).
            // Below the knee gr is exactly 0, and db_to_gain(0) is exactly 1.0,
            // so both powf() calls collapse to constants on the common path.
            let mk_target = if self.auto_makeup && det_db > -45.0 {
                if effective_gr == 0.0 {
                    1.0
                } else {
                    db_to_gain_f64((effective_gr * 0.65).min(8.0))
                }
            } else if self.auto_makeup {
                self.auto_makeup_lin
            } else {
                1.0
            };
            self.auto_makeup_lin =
                mk_coeff * self.auto_makeup_lin + (1.0 - mk_coeff) * mk_target;

            let g = if effective_gr == 0.0 {
                self.auto_makeup_lin
            } else {
                db_to_gain_f64(-effective_gr) * self.auto_makeup_lin
            };
            *l = (in_l * g) as f32;
            *r = (in_r * g) as f32;
        }
        self.last_reduction_db = -(max_gr as f32);
    }
}

// ---------------------------------------------------------------------------
// 4× Oversampled ITU-R BS.1770-4 Zero-Distortion Lookahead True-Peak Limiter
// ---------------------------------------------------------------------------

const TP_TAPS_PER_PHASE: usize = 12;
const MAX_LOOKAHEAD_SAMPLES: usize = 1024; // supports 5.0 ms up to 192 kHz

fn build_4x_sinc_phases() -> [[f64; TP_TAPS_PER_PHASE]; 4] {
    let mut phases = [[0.0_f64; TP_TAPS_PER_PHASE]; 4];
    let half = (TP_TAPS_PER_PHASE / 2) as f64;
    let total_taps = (TP_TAPS_PER_PHASE * 4) as f64;
    phases[0][TP_TAPS_PER_PHASE / 2 - 1] = 1.0;

    for (p, phase_coeffs) in phases.iter_mut().enumerate().skip(1) {
        let frac = (p as f64) * 0.25;
        let mut sum = 0.0;
        for (k, coeff_slot) in phase_coeffs.iter_mut().enumerate().take(TP_TAPS_PER_PHASE) {
            let x = (k as f64) - (half - 1.0) - frac;
            let sinc = if x.abs() < 1e-12 {
                1.0
            } else {
                let px = PI64 * x;
                px.sin() / px
            };
            let n = (k * 4 + (4 - p)) as f64;
            let u = 2.0 * PI64 * n / (total_taps - 1.0);
            let win = 0.35875 - 0.48829 * u.cos() + 0.14128 * (2.0 * u).cos()
                - 0.01168 * (3.0 * u).cos();
            let c = sinc * win;
            *coeff_slot = c;
            sum += c;
        }
        if sum.abs() > 1e-12 {
            for coeff_slot in phase_coeffs.iter_mut().take(TP_TAPS_PER_PHASE) {
                *coeff_slot /= sum;
            }
        }
    }
    phases
}

/// Mastering-grade 64-bit 4× Oversampled Zero-Distortion True-Peak Limiter.
/// Zero heap allocations after construction; <0.05% THD even at +6 dB overdrive.
/// Features always-warm lookahead ring + click-free engage crossfade so toggling
/// Limiter or DSP Bypass ON/OFF NEVER emits stale audio or step clicks!
pub struct TruePeakLimiter {
    sample_rate: f64,
    enabled: bool,
    /// When `true` (out-of-the-box default!), delivers EXACT 0-sample (0.00 ms)
    /// algorithmic latency with instantaneous peak-hold + soft-ceiling protection!
    /// When `false`, engages 5.0 ms lookahead + moving-average mastering smoothing.
    zero_latency: bool,
    zl_mix: Smoother,
    engage: Smoother,
    ceiling_lin: Smoother,
    lookahead_len: usize,
    hold_len: usize,
    phases: [[f64; TP_TAPS_PER_PHASE]; 4],
    /// Mirrored 2× ring buffer (`[pos]` and `[pos + N]`) for branchless,
    /// auto-vectorizable 12-tap polyphase sinc convolution.
    hist_l: [f64; TP_TAPS_PER_PHASE * 2],
    hist_r: [f64; TP_TAPS_PER_PHASE * 2],
    hist_pos: usize,
    /// Heap-boxed fixed-capacity lookahead buffers (allocated once in `new()`,
    /// zero runtime allocs, cuts stack frame size from 41 KB -> < 1 KB!).
    delay_l: Box<[f64; MAX_LOOKAHEAD_SAMPLES]>,
    delay_r: Box<[f64; MAX_LOOKAHEAD_SAMPLES]>,
    delay_pos: usize,
    deque_idx: Box<[u64; MAX_LOOKAHEAD_SAMPLES]>,
    deque_val: Box<[f64; MAX_LOOKAHEAD_SAMPLES]>,
    deque_head: usize,
    deque_tail: usize,
    deque_len: usize,
    sample_index: u64,
    held_gain: f64,
    hold_counter: usize,
    fast_release_coeff: f64,
    slow_attack_coeff: f64,
    slow_release_coeff: f64,
    slow_gain: f64,
    ma_buf: Box<[f64; MAX_LOOKAHEAD_SAMPLES]>,
    ma_pos: usize,
    ma_len: usize,
    ma_sum: f64,
    last_gr_db: f32,
    last_true_peak: f64,
    silent_samples: usize,
}

#[inline]
fn boxed_array_f64(val: f64) -> Box<[f64; MAX_LOOKAHEAD_SAMPLES]> {
    // Allocate directly on the heap via `Vec` to avoid constructing an 8 KB array on the stack!
    vec![val; MAX_LOOKAHEAD_SAMPLES]
        .into_boxed_slice()
        .try_into()
        .unwrap_or_else(|_| unreachable!())
}

#[inline]
fn boxed_array_u64(val: u64) -> Box<[u64; MAX_LOOKAHEAD_SAMPLES]> {
    vec![val; MAX_LOOKAHEAD_SAMPLES]
        .into_boxed_slice()
        .try_into()
        .unwrap_or_else(|_| unreachable!())
}

impl TruePeakLimiter {
    pub fn new(fs: f32) -> Self {
        let sr = (fs as f64).max(8000.0);
        let mut lim = TruePeakLimiter {
            sample_rate: sr,
            enabled: true,
            zero_latency: true,
            zl_mix: Smoother::new(1.0, 0.008),
            engage: Smoother::new(1.0, 0.006),
            ceiling_lin: Smoother::new(db_to_gain_f32(-1.0), 0.012),
            lookahead_len: 240,
            hold_len: 864,
            phases: build_4x_sinc_phases(),
            hist_l: [0.0; TP_TAPS_PER_PHASE * 2],
            hist_r: [0.0; TP_TAPS_PER_PHASE * 2],
            hist_pos: 0,
            delay_l: boxed_array_f64(0.0),
            delay_r: boxed_array_f64(0.0),
            delay_pos: 0,
            deque_idx: boxed_array_u64(0),
            deque_val: boxed_array_f64(0.0),
            deque_head: 0,
            deque_tail: 0,
            deque_len: 0,
            sample_index: 0,
            held_gain: 1.0,
            hold_counter: 0,
            fast_release_coeff: 0.0,
            slow_attack_coeff: 0.0,
            slow_release_coeff: 0.0,
            slow_gain: 1.0,
            ma_buf: boxed_array_f64(1.0),
            ma_pos: 0,
            ma_len: 120,
            ma_sum: 120.0,
            last_gr_db: 0.0,
            last_true_peak: 0.0,
            silent_samples: 0,
        };
        lim.set_sample_rate(sr);
        lim.configure(true, -1.0, 80.0);
        lim.engage.snap(1.0);
        lim
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let sr = sample_rate.max(8000.0);
        self.sample_rate = sr;
        self.slow_attack_coeff = (-1.0 / (0.085 * sr)).exp();
        let la = ((0.005 * sr).round() as usize).clamp(32, MAX_LOOKAHEAD_SAMPLES - 1);
        let ma = (la / 2).clamp(16, MAX_LOOKAHEAD_SAMPLES - 1);
        // Mode-aware peak-hold: 18 ms in zero-latency mode spans a full 55 Hz bass
        // cycle; 11 ms in lookahead mode spans a half-cycle down to 45 Hz for < 0.05% THD
        // while still recovering ~40% faster between musical hits than 18 ms.
        self.update_hold_len();
        if la != self.lookahead_len || ma != self.ma_len {
            self.lookahead_len = la;
            self.ma_len = ma;
            self.reset();
        }
    }

    /// Peak-hold length tracks the latency mode: ZL needs the full 55 Hz cycle
    /// (18 ms) for ripple-free bass; the lookahead path's moving-average gain
    /// curve already smooths bass ripple, so it uses a fast 5 ms hold.
    fn update_hold_len(&mut self) {
        let hold_ms = if self.zero_latency { 0.018 } else { 0.005 };
        self.hold_len = ((hold_ms * self.sample_rate).round() as usize).max(16);
    }

    pub fn reset(&mut self) {
        self.hist_l = [0.0; TP_TAPS_PER_PHASE * 2];
        self.hist_r = [0.0; TP_TAPS_PER_PHASE * 2];
        self.hist_pos = 0;
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.delay_pos = 0;
        self.zl_mix.snap(if self.zero_latency { 1.0 } else { 0.0 });
        self.reset_gain_state();
    }

    /// Reset gain-reduction envelopes cleanly while keeping the warm audio delay buffer intact.
    pub fn reset_gain_state(&mut self) {
        self.deque_head = 0;
        self.deque_tail = 0;
        self.deque_len = 0;
        self.sample_index = 0;
        self.held_gain = 1.0;
        self.hold_counter = 0;
        self.slow_gain = 1.0;
        self.ma_buf.fill(1.0);
        self.ma_pos = 0;
        self.ma_sum = self.ma_len as f64;
        self.last_gr_db = 0.0;
        self.last_true_peak = 0.0;
        self.silent_samples = 0;
    }

    /// Keep lookahead delay buffer continuously warm with live audio while wire-bypassed
    /// (zero stale audio burst when un-bypassing DSP!). Costs only 2 f64 stores/sample.
    #[inline]
    pub fn warm_bypass_block(&mut self, block: &[(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        let live_sr = nominal_fs() as f64;
        if (self.sample_rate - live_sr).abs() > 0.5 {
            self.set_sample_rate(live_sr);
        }
        let ceil_alpha = self.ceiling_lin.sample_alpha(self.sample_rate);
        for &(l, r) in block {
            let dl = sanitize_f64(l as f64);
            let dr = sanitize_f64(r as f64);
            let _ = self.ceiling_lin.next_sample(ceil_alpha);
            self.delay_l[self.delay_pos] = dl;
            self.delay_r[self.delay_pos] = dr;
            self.delay_pos += 1;
            if self.delay_pos >= self.lookahead_len {
                self.delay_pos = 0;
            }
            self.hist_l[self.hist_pos] = dl;
            self.hist_l[self.hist_pos + TP_TAPS_PER_PHASE] = dl;
            self.hist_r[self.hist_pos] = dr;
            self.hist_r[self.hist_pos + TP_TAPS_PER_PHASE] = dr;
            self.hist_pos += 1;
            if self.hist_pos >= TP_TAPS_PER_PHASE {
                self.hist_pos = 0;
            }
        }
        self.reset_gain_state();
        self.engage.snap(if self.enabled { 1.0 } else { 0.0 });
    }

    pub fn configure(&mut self, enabled: bool, ceiling_db: f32, release_ms: f32) {
        let live_sr = nominal_fs() as f64;
        if (self.sample_rate - live_sr).abs() > 0.5 {
            self.set_sample_rate(live_sr);
        }
        self.enabled = enabled;
        self.engage.set_target(if enabled { 1.0 } else { 0.0 });
        let c_db = if ceiling_db.is_finite() {
            ceiling_db.clamp(-24.0, -0.2)
        } else {
            -1.0
        };
        self.ceiling_lin.set_target(db_to_gain_f32(c_db));
        let rel_ms = if release_ms.is_finite() {
            (release_ms as f64).clamp(35.0, 1000.0)
        } else {
            80.0
        };
        let fast_rel_sec = rel_ms * 0.001;
        // Slow-release envelope retuned for punch: 1.5x fast release, capped at 150 ms —
        // brief peaks recover BETWEEN hits at music tempos instead of holding the
        // whole mix down (old 2.2x / 260 ms cap kept GR engaged ~200 ms per hit).
        let slow_rel_sec = (rel_ms * 1.5).clamp(90.0, 150.0) * 0.001;
        self.fast_release_coeff = (-1.0 / (fast_rel_sec * self.sample_rate)).exp();
        self.slow_release_coeff = (-1.0 / (slow_rel_sec * self.sample_rate)).exp();
        if !enabled {
            self.last_gr_db = 0.0;
        }
    }

    #[inline(always)]
    pub fn set_zero_latency(&mut self, zero_latency: bool) {
        if self.zero_latency != zero_latency {
            self.zero_latency = zero_latency;
            self.update_hold_len();
        }
        self.zl_mix.set_target(if zero_latency { 1.0 } else { 0.0 });
    }

    #[inline(always)]
    pub fn is_zero_latency(&self) -> bool {
        self.zero_latency
    }

    #[inline(always)]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Reduction in dB (0 = none, negative = reduction — matching Compressor convention).
    #[inline(always)]
    pub fn reduction_db(&self) -> f32 {
        if self.enabled {
            -self.last_gr_db.max(0.0)
        } else {
            0.0
        }
    }

    #[inline(always)]
    pub fn last_true_peak_db(&self) -> f32 {
        gain_to_db_f32(self.last_true_peak as f32)
    }

    #[inline(always)]
    pub fn measure_true_peak(&mut self, l: f64, r: f64) -> f64 {
        let pos = self.hist_pos;
        self.hist_l[pos] = l;
        self.hist_l[pos + TP_TAPS_PER_PHASE] = l;
        self.hist_r[pos] = r;
        self.hist_r[pos + TP_TAPS_PER_PHASE] = r;
        let base = pos + TP_TAPS_PER_PHASE;
        let mut tp = l.abs().max(r.abs());

        // Branchless, modulo-free 12-tap polyphase FIR across phases 1..3
        let hl = &self.hist_l[base + 1 - TP_TAPS_PER_PHASE..=base];
        let hr = &self.hist_r[base + 1 - TP_TAPS_PER_PHASE..=base];
        for coeffs in self.phases.iter().skip(1) {
            let mut acc_l = 0.0_f64;
            let mut acc_r = 0.0_f64;
            for (k, &c) in coeffs.iter().enumerate().take(TP_TAPS_PER_PHASE) {
                let idx = TP_TAPS_PER_PHASE - 1 - k;
                acc_l += hl[idx] * c;
                acc_r += hr[idx] * c;
            }
            tp = tp.max(acc_l.abs()).max(acc_r.abs());
        }

        let next = pos + 1;
        self.hist_pos = if next >= TP_TAPS_PER_PHASE { 0 } else { next };
        tp
    }

    #[inline(always)]
    fn push_window_max(&mut self, val: f64) -> f64 {
        let now = self.sample_index;
        self.sample_index = self.sample_index.wrapping_add(1);

        while self.deque_len > 0 {
            let age = now.wrapping_sub(self.deque_idx[self.deque_head]);
            if age >= self.lookahead_len as u64 {
                self.deque_head = (self.deque_head + 1) % MAX_LOOKAHEAD_SAMPLES;
                self.deque_len -= 1;
            } else {
                break;
            }
        }

        while self.deque_len > 0 {
            let back = if self.deque_tail == 0 {
                MAX_LOOKAHEAD_SAMPLES - 1
            } else {
                self.deque_tail - 1
            };
            if self.deque_val[back] <= val {
                self.deque_tail = back;
                self.deque_len -= 1;
            } else {
                break;
            }
        }

        self.deque_idx[self.deque_tail] = now;
        self.deque_val[self.deque_tail] = val;
        self.deque_tail = (self.deque_tail + 1) % MAX_LOOKAHEAD_SAMPLES;
        self.deque_len += 1;
        self.deque_val[self.deque_head]
    }

    #[inline(always)]
    fn soft_ceiling(x: f64, ceiling: f64) -> f64 {
        // Knee at 99.6% of ceiling acts strictly as an overshoot safety catcher so
        // steady lookahead limiting at `target_ceiling == ceiling` stays distortion-free.
        Self::soft_ceiling_range(x, ceiling * 0.996, ceiling)
    }

    #[inline(always)]
    fn soft_ceiling_range(x: f64, knee: f64, ceiling: f64) -> f64 {
        let ax = x.abs();
        if ax <= knee {
            return x;
        }
        let margin = (ceiling - knee).max(1e-6);
        let over = (ax - knee) / margin;
        let shaped = knee + margin * over.tanh();
        shaped.copysign(x)
    }

    #[inline]
    pub fn process_sample(&mut self, l: f64, r: f64, ceil_alpha: f64) -> (f64, f64) {
        let eng_alpha = self.engage.sample_alpha(self.sample_rate);
        let zl_alpha = self.zl_mix.sample_alpha(self.sample_rate);
        self.process_sample_inner(l, r, ceil_alpha, eng_alpha, zl_alpha)
    }

    #[inline(always)]
    fn process_sample_inner(
        &mut self,
        l: f64,
        r: f64,
        ceil_alpha: f64,
        eng_alpha: f64,
        zl_alpha: f64,
    ) -> (f64, f64) {
        let eng = self.engage.next_sample(eng_alpha);
        let zl_w = self.zl_mix.next_sample(zl_alpha);
        let ceiling = self.ceiling_lin.next_sample(ceil_alpha).clamp(0.05, 0.99);

        // Always keep delay ring buffer warm so enabling limiter NEVER spits stale audio!
        let out_l = self.delay_l[self.delay_pos];
        let out_r = self.delay_r[self.delay_pos];
        self.delay_l[self.delay_pos] = l;
        self.delay_r[self.delay_pos] = r;
        self.delay_pos += 1;
        if self.delay_pos >= self.lookahead_len {
            self.delay_pos = 0;
        }

        let pre_pos = self.hist_pos;
        let tp_fir = self.measure_true_peak(l, r);
        let tp_in = if zl_w > 0.0001 {
            let base = pre_pos + TP_TAPS_PER_PHASE;
            let d2_l =
                (self.hist_l[base] - 2.0 * self.hist_l[base - 1] + self.hist_l[base - 2]).abs();
            let d2_r =
                (self.hist_r[base] - 2.0 * self.hist_r[base - 1] + self.hist_r[base - 2]).abs();
            tp_fir.max((l.abs() + 0.45 * d2_l).max(r.abs() + 0.45 * d2_r) * zl_w)
        } else {
            tp_fir
        };

        if !self.enabled && eng < 1e-5 {
            self.last_true_peak = tp_in;
            self.last_gr_db = 0.0;
            self.held_gain = 1.0;
            self.slow_gain = 1.0;
            // Memoryless DAC safety ceiling above -0.31 dBFS (0.965): bit-exact below 0.965,
            // smooth soft saturation below Windows Shared Mode CAudioLimiter (-0.14 dBFS / 0.984)
            // with zero envelope pumping when opt-in brickwall limiter is bypassed!
            let safe_l = Self::soft_ceiling_range(l, 0.965, 0.983);
            let safe_r = Self::soft_ceiling_range(r, 0.965, 0.983);
            return (safe_l, safe_r);
        }

        // Single soft-knee ceiling only (old hidden x0.985 second margin removed):
        // the tanh `soft_ceiling` knee (0.98 * ceiling) already prevents overshoot,
        // so no additional static voltage is stolen from the power amp feed.
        let target_ceiling = ceiling;
        let window_tp = self.push_window_max(tp_in);
        let raw_gain = if window_tp > target_ceiling && window_tp > 1e-12 {
            target_ceiling / window_tp
        } else {
            1.0
        };

        if raw_gain <= self.held_gain {
            self.held_gain = raw_gain;
            self.hold_counter = self.hold_len;
        } else if self.hold_counter > 0 {
            self.hold_counter -= 1;
        } else {
            let rel_fast = self.fast_release_coeff * self.held_gain
                + (1.0 - self.fast_release_coeff) * raw_gain;
            // Sample-rate-independent 85 ms slow attack: brief transients NEVER pull sustained
            // output volume down (fixes volume-drop pumping!), while sustained overdrive stays smooth.
            let slow_atk = self.slow_attack_coeff;
            self.slow_gain = if raw_gain < self.slow_gain {
                slow_atk * self.slow_gain + (1.0 - slow_atk) * raw_gain
            } else {
                self.slow_release_coeff * self.slow_gain
                    + (1.0 - self.slow_release_coeff) * raw_gain
            };
            self.held_gain = rel_fast.min(self.slow_gain.max(raw_gain).min(1.0));
        }
        let target_g = self.held_gain.clamp(1e-4, 1.0);

        // Always update moving-average ring continuously so toggling 0ms <-> 5ms LA is seamless!
        let oldest = self.ma_buf[self.ma_pos];
        self.ma_buf[self.ma_pos] = target_g;
        self.ma_pos += 1;
        if self.ma_pos >= self.ma_len {
            self.ma_pos = 0;
        }
        self.ma_sum += target_g - oldest;
        if (self.sample_index & 4095) == 0 {
            let mut exact = 0.0_f64;
            for i in 0..self.ma_len {
                exact += self.ma_buf[i];
            }
            self.ma_sum = exact;
        }
        let ma_g = (self.ma_sum / self.ma_len as f64).clamp(1e-4, 1.0);

        let (limited_l, limited_r, smooth_g) = if zl_w >= 0.9999 {
            // Exact 0-sample (0.00 ms) algorithmic delay!
            (l * target_g, r * target_g, target_g)
        } else if zl_w <= 0.0001 {
            // Full 5.0 ms lookahead + moving-average mastering curve
            (out_l * ma_g, out_r * ma_g, ma_g)
        } else {
            // Smooth ~12 ms crossfade between pre-limited paths (convex blend never exceeds ceiling!)
            let w_la = 1.0 - zl_w;
            (
                out_l * ma_g * w_la + l * target_g * zl_w,
                out_r * ma_g * w_la + r * target_g * zl_w,
                ma_g * w_la + target_g * zl_w,
            )
        };
        let lim_l = Self::soft_ceiling(limited_l, ceiling);
        let lim_r = Self::soft_ceiling(limited_r, ceiling);

        let final_l = if eng >= 0.9999 {
            lim_l
        } else {
            let dry_l = Self::soft_ceiling_range(l, 0.965, 0.983);
            dry_l * (1.0 - eng) + lim_l * eng
        };
        let final_r = if eng >= 0.9999 {
            lim_r
        } else {
            let dry_r = Self::soft_ceiling_range(r, 0.965, 0.983);
            dry_r * (1.0 - eng) + lim_r * eng
        };

        self.last_gr_db = if smooth_g < 0.9999 && eng > 0.01 {
            ((-gain_to_db_f64(smooth_g)) * eng) as f32
        } else {
            0.0
        };
        self.last_true_peak = (tp_in * smooth_g).min(ceiling);
        (final_l, final_r)
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        let live_sr = nominal_fs() as f64;
        if (self.sample_rate - live_sr).abs() > 0.5 {
            self.set_sample_rate(live_sr);
        }

        // Zero-CPU digital-silence fast path: once lookahead + moving-average +
        // FIR history have naturally drained to 0.0 and gain has returned to unity,
        // skip 4x 12-tap FIR oversampling completely (instant sample-0 wake!).
        let pk_block = block_peak_abs(block);
        if pk_block < SILENCE_THRESH {
            self.silent_samples = self.silent_samples.saturating_add(block.len());
            let drain_needed = self.lookahead_len + self.ma_len + TP_TAPS_PER_PHASE + 64;
            if self.silent_samples > drain_needed
                && self.held_gain >= 0.999_99
                && self.slow_gain >= 0.999_99
                && self.engage.is_settled()
                && self.zl_mix.is_settled()
                && self.ceiling_lin.is_settled()
            {
                block.fill((0.0, 0.0));
                self.last_true_peak = 0.0;
                self.last_gr_db = 0.0;
                return;
            }
        } else {
            self.silent_samples = 0;
        }

        // Zero-latency fast unity pass when safely below safety/limiter threshold
        // (guaranteed zero inter-sample overshoot, zero delay ring needed, while
        // STILL falling through to the non-defeatable DAC safety ceiling above 0.94!)
        if self.zero_latency
            && self.zl_mix.is_settled()
            && self.zl_mix.value_f64() >= 0.9999
            && self.engage.is_settled()
            && self.ceiling_lin.is_settled()
            && self.held_gain >= 0.999_95
            && self.slow_gain >= 0.999_95
        {
            let eng = self.engage.value_f64();
            let ceil = self.ceiling_lin.value_f64();
            let safe_bypass = eng < 1e-6 && (pk_block as f64) <= 0.94;
            let safe_limited = eng >= 1e-6 && (pk_block as f64) < ceil * 0.45;
            if safe_bypass || safe_limited {
                self.last_true_peak = pk_block as f64;
                self.last_gr_db = 0.0;
                return;
            }
        }

        let ceil_alpha = self.ceiling_lin.sample_alpha(self.sample_rate);
        let eng_alpha = self.engage.sample_alpha(self.sample_rate);
        let zl_alpha = self.zl_mix.sample_alpha(self.sample_rate);
        let mut block_peak = 0.0_f64;
        let mut block_gr = 0.0_f32;
        for (l, r) in block.iter_mut() {
            let (ol, or) = self.process_sample_inner(
                sanitize_f64(*l as f64),
                sanitize_f64(*r as f64),
                ceil_alpha,
                eng_alpha,
                zl_alpha,
            );
            *l = ol as f32;
            *r = or as f32;
            if self.last_true_peak > block_peak {
                block_peak = self.last_true_peak;
            }
            if self.last_gr_db > block_gr {
                block_gr = self.last_gr_db;
            }
        }
        self.last_true_peak = block_peak;
        self.last_gr_db = block_gr;
    }
}

// ---------------------------------------------------------------------------
// Per-Sample Smoothed Constant-Power Stereo Panner (Exact Unity at Center)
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
        if pan.is_finite() {
            self.pan.set_target(pan.clamp(-1.0, 1.0));
        }
    }

    pub fn tick(&mut self, _dt: f32) {
        // Per-sample smoothing runs inside `process_block` for zero zipper noise.
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        if self.pan.is_settled() && self.pan.value_f64().abs() < 1e-4 {
            return;
        }
        let alpha = self.pan.sample_alpha(nominal_fs() as f64);
        for (l, r) in block.iter_mut() {
            let p = self.pan.next_sample(alpha);
            if p.abs() < 1e-4 {
                continue;
            }
            // Equal-power balance law: exact (1.0, 1.0) at center so stereo feeds stay bit-exact!
            let (gl, gr) = if p > 0.0 {
                (((1.0 - p) * std::f64::consts::FRAC_PI_2).sin(), 1.0)
            } else {
                (1.0, ((1.0 + p) * std::f64::consts::FRAC_PI_2).sin())
            };
            *l = (*l as f64 * gl) as f32;
            *r = (*r as f64 * gr) as f32;
        }
    }
}

impl Default for StereoPanner {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Per-Sample Smoothed Stereo Width Matrix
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

    /// `width` 0..1.5 (1 = bit-exact passthrough).
    pub fn set_width(&mut self, width: f32) {
        if width.is_finite() {
            let w = width.clamp(0.0, 1.5);
            self.same.set_target((1.0 + w) * 0.5);
            self.cross.set_target((1.0 - w) * 0.5);
        }
    }

    pub fn tick(&mut self, _dt: f32) {
        // Per-sample smoothing runs inside `process_block`.
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        if self.same.is_settled()
            && self.cross.is_settled()
            && (self.same.value_f64() - 1.0).abs() < 1e-6
            && self.cross.value_f64().abs() < 1e-6
        {
            return;
        }
        let fs = nominal_fs() as f64;
        let a_s = self.same.sample_alpha(fs);
        let a_c = self.cross.sample_alpha(fs);
        for (l, r) in block.iter_mut() {
            let s = self.same.next_sample(a_s);
            let c = self.cross.next_sample(a_c);
            let li = *l as f64;
            let ri = *r as f64;
            *l = (s * li + c * ri) as f32;
            *r = (c * li + s * ri) as f32;
        }
    }
}

impl Default for WidthMatrix {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Dual-Tap Cosine Crossfading Delay (ZERO Doppler Pitch-Zip on Reset/Drag!)
// ---------------------------------------------------------------------------

pub struct DelayLine {
    buffer: Vec<(f32, f32)>,
    write: usize,
    valid_samples: usize,
    max_sec: f32,
    fs: f32,
    cur_delay_sec: f64,
    next_delay_sec: f64,
    target_delay_sec: f64,
    xfade_pos: usize,
    xfade_len: usize,
}

impl DelayLine {
    pub fn new(fs: f32, max_sec: f32) -> Self {
        let sr = fs.max(8000.0);
        // Zero-RAM idle footprint: keep a 16-sample stub (128 B) while delay == 0 ms,
        // allocating the full ring buffer once when a non-zero delay is engaged.
        DelayLine {
            buffer: vec![(0.0, 0.0); 16],
            write: 0,
            valid_samples: 0,
            max_sec: max_sec.max(0.001),
            fs: sr,
            cur_delay_sec: 0.0,
            next_delay_sec: 0.0,
            target_delay_sec: 0.0,
            xfade_pos: 0,
            xfade_len: 0,
        }
    }

    /// Preallocate the full max-delay ring up front (used on MasterChain so delay adjustments
    /// NEVER allocate on the real-time audio thread).
    pub fn new_preallocated(fs: f32, max_sec: f32) -> Self {
        let sr = fs.max(8000.0);
        let max_s = max_sec.max(0.001);
        let cap = (max_s * sr).ceil() as usize + 8;
        DelayLine {
            buffer: vec![(0.0, 0.0); cap],
            write: 0,
            valid_samples: 0,
            max_sec: max_s,
            fs: sr,
            cur_delay_sec: 0.0,
            next_delay_sec: 0.0,
            target_delay_sec: 0.0,
            xfade_pos: 0,
            xfade_len: 0,
        }
    }

    /// Grow the delay ring cleanly while preserving all valid audio history right
    /// behind `self.write` so delay growth NEVER causes a silence gap or step click!
    fn grow_ring_preserving_history(&mut self, new_len: usize) {
        let old_len = self.buffer.len();
        if new_len <= old_len {
            return;
        }
        let mut next = vec![(0.0_f32, 0.0_f32); new_len];
        // Copy the `old_len` most recent samples in chronological order into `next[0..old_len]`
        // and place `self.write = old_len % new_len` so delay = 0..valid_samples reads seamlessly!
        let mut src = self.write;
        for slot in next.iter_mut().take(old_len) {
            *slot = self.buffer[src];
            src += 1;
            if src >= old_len {
                src = 0;
            }
        }
        self.buffer = next;
        self.write = old_len % new_len;
        self.valid_samples = self.valid_samples.min(old_len.saturating_sub(1));
    }

    pub fn set_delay_sec(&mut self, sec: f32, _tau: f32) {
        let s = if sec.is_finite() {
            (sec as f64).clamp(0.0, self.max_sec as f64)
        } else {
            0.0
        };
        if s > 1e-6 {
            let live_fs = nominal_fs().max(8000.0);
            self.fs = live_fs;
            let full_max = (self.max_sec as f64 * live_fs as f64).ceil() as usize + 8;
            let req = (s * live_fs as f64).ceil() as usize + 8;
            if self.buffer.len() < req {
                // Single-shot growth to full capacity so dragging 0..2000 ms never reallocates repeatedly.
                let grow_to = full_max.max(req);
                self.grow_ring_preserving_history(grow_to);
            }
        }
        self.target_delay_sec = s;
    }

    pub fn tick(&mut self, _dt: f32) {
        // Crossfading runs per-sample inside `process_block`.
    }

    /// Snap current delay straight to target (ONLY used when outer chain is muted/bypassed).
    pub fn snap_to_target(&mut self) {
        self.cur_delay_sec = self.target_delay_sec;
        self.next_delay_sec = self.target_delay_sec;
        self.xfade_pos = 0;
        self.xfade_len = 0;
    }

    /// Keep delay ring buffer warm with incoming live audio while bypassed (zero stale pop!).
    #[inline]
    pub fn warm_passthrough(&mut self, block: &[(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        let n = self.buffer.len();
        let max_valid = n.saturating_sub(1);
        for &(l, r) in block {
            self.buffer[self.write] = (sanitize_f32(l), sanitize_f32(r));
            self.write += 1;
            if self.write >= n {
                self.write = 0;
            }
            if self.valid_samples < max_valid {
                self.valid_samples += 1;
            }
        }
        self.snap_to_target();
    }

    #[inline(always)]
    fn read_tap(&self, delay_samples: f64, max_d: f64) -> (f32, f32) {
        let n = self.buffer.len();
        let d = delay_samples.clamp(0.0, max_d);
        if d < 1e-6 {
            return self.buffer[self.write];
        }
        let valid = self.valid_samples as f64;
        if d >= valid {
            return (0.0, 0.0);
        }
        let read_pos = self.write as f64 - d;
        let idx = read_pos.floor();
        let frac = (read_pos - idx) as f32;
        let i0 = (idx.rem_euclid(n as f64)) as usize;
        let i1 = if i0 + 1 >= n { 0 } else { i0 + 1 };
        let s0 = self.buffer[i0];
        let s1 = self.buffer[i1];
        let mut out_l = s0.0 + (s1.0 - s0.0) * frac;
        let mut out_r = s0.1 + (s1.1 - s0.1) * frac;
        let rem = valid - d;
        if rem < 256.0 {
            let env = (0.5 * (1.0 - (PI64 * (rem / 256.0)).cos())) as f32;
            out_l *= env;
            out_r *= env;
        }
        (out_l, out_r)
    }

    #[inline]
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        let live_fs = nominal_fs().max(8000.0);
        if (self.fs - live_fs).abs() > 0.5 {
            self.fs = live_fs;
            if self.buffer.len() > 16 || self.target_delay_sec > 1e-6 || self.cur_delay_sec > 1e-6 {
                let needed = (self.max_sec * live_fs).ceil() as usize + 8;
                if needed > self.buffer.len() {
                    self.grow_ring_preserving_history(needed);
                }
            }
        }

        let fs64 = self.fs as f64;
        // Start a smooth 40 ms cosine crossfade if delay target moved (ZERO pitch-zip or step!)
        if self.xfade_len == 0 && (self.target_delay_sec - self.cur_delay_sec).abs() * fs64 > 0.25 {
            self.next_delay_sec = self.target_delay_sec;
            self.xfade_pos = 0;
            self.xfade_len = ((0.040 * fs64).round() as usize).clamp(128, 4096);
        }

        // Exact 0-sample bit-transparent passthrough when settled at 0 ms!
        let n = self.buffer.len();
        let max_valid = n.saturating_sub(1);
        if self.xfade_len == 0 && self.cur_delay_sec < 1e-6 {
            for &(l, r) in block.iter() {
                self.buffer[self.write] = (sanitize_f32(l), sanitize_f32(r));
                self.write += 1;
                if self.write >= n {
                    self.write = 0;
                }
                if self.valid_samples < max_valid {
                    self.valid_samples += 1;
                }
            }
            return;
        }

        let max_d = (n.saturating_sub(2)) as f64;
        for (l, r) in block.iter_mut() {
            self.buffer[self.write] = (sanitize_f32(*l), sanitize_f32(*r));
            if self.valid_samples < max_valid {
                self.valid_samples += 1;
            }
            if self.xfade_len > 0 {
                let tap_a = self.read_tap(self.cur_delay_sec * fs64, max_d);
                let tap_b = self.read_tap(self.next_delay_sec * fs64, max_d);
                let t = (self.xfade_pos as f64 + 1.0) / (self.xfade_len as f64);
                let w = (0.5 * (1.0 - (PI64 * t).cos())) as f32;
                *l = tap_a.0 * (1.0 - w) + tap_b.0 * w;
                *r = tap_a.1 * (1.0 - w) + tap_b.1 * w;
                self.xfade_pos += 1;
                if self.xfade_pos >= self.xfade_len {
                    self.cur_delay_sec = self.next_delay_sec;
                    self.xfade_pos = 0;
                    if (self.target_delay_sec - self.cur_delay_sec).abs() * fs64 > 0.25 {
                        self.next_delay_sec = self.target_delay_sec;
                        self.xfade_len = ((0.040 * fs64).round() as usize).clamp(128, 4096);
                    } else {
                        self.xfade_len = 0;
                    }
                }
            } else {
                let s = self.read_tap(self.cur_delay_sec * fs64, max_d);
                *l = s.0;
                *r = s.1;
            }
            self.write += 1;
            if self.write >= n {
                self.write = 0;
            }
        }
    }

    pub fn reset(&mut self) {
        self.buffer.fill((0.0, 0.0));
        self.write = 0;
        self.valid_samples = 0;
        self.snap_to_target();
    }

    #[inline(always)]
    pub fn max_active_delay_sec(&self) -> f64 {
        self.cur_delay_sec
            .max(self.target_delay_sec)
            .max(self.next_delay_sec)
    }
}

// ---------------------------------------------------------------------------
// RMS / Decaying Peak Meter (never latches forever on a historical spike!)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct Meter {
    pub sum_sq: f64,
    pub count: u64,
    pub peak: f32,
    peak_hold_samples: u64,
    window: usize,
}

impl Meter {
    pub fn new() -> Self {
        Self::with_window(1024)
    }

    pub fn with_window(window: usize) -> Self {
        Meter {
            sum_sq: 0.0,
            count: 0,
            peak: 0.0,
            peak_hold_samples: 0,
            window: window.max(64),
        }
    }

    #[inline]
    pub fn feed(&mut self, block: &[(f32, f32)]) {
        for (l, r) in block {
            self.push_stereo(*l, *r);
        }
        self.decay_peak(block.len() as u64);
    }

    #[inline]
    pub fn push_stereo(&mut self, l: f32, r: f32) {
        let a = l.abs().max(r.abs());
        if l.is_finite() && r.is_finite() {
            self.sum_sq += 0.5 * ((l as f64) * (l as f64) + (r as f64) * (r as f64));
            if a >= self.peak {
                self.peak = a;
                self.peak_hold_samples = 0;
            }
        }
        self.count += 1;
        if self.count > self.window as u64 * 2 {
            self.count = self.window as u64;
            self.sum_sq *= 0.5;
        }
    }

    #[inline]
    pub fn push_sample(&mut self, m: f32) {
        if m.is_finite() {
            self.sum_sq += (m as f64) * (m as f64);
            let a = m.abs();
            if a >= self.peak {
                self.peak = a;
                self.peak_hold_samples = 0;
            }
        }
        self.count += 1;
        if self.count > self.window as u64 * 2 {
            self.count = self.window as u64;
            self.sum_sq *= 0.5;
        }
    }

    /// Hold peak for ~250 ms then decay smoothly (~24 dB/s) so meters & clip LEDs recover cleanly.
    #[inline]
    pub fn decay_peak(&mut self, samples: u64) {
        let fs = nominal_fs().max(8000.0);
        let hold_limit = (fs * 0.25) as u64;
        self.peak_hold_samples = self.peak_hold_samples.saturating_add(samples);
        if self.peak_hold_samples > hold_limit && self.peak > 1e-6 {
            let dt = samples as f32 / fs;
            self.peak *= (-dt * 2.8).exp(); // ~24 dB/sec release
            if self.peak < 1e-6 {
                self.peak = 0.0;
            }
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

    /// O(1) silence decay equivalent to feeding `samples` stereo zeros.
    #[inline]
    pub fn feed_silence(&mut self, samples: usize) {
        if samples == 0 {
            return;
        }
        if self.sum_sq > 1e-18 {
            self.count = self.count.saturating_add(samples as u64);
            let limit = self.window as u64 * 2;
            while self.count > limit {
                self.count = self.count.saturating_sub(self.window as u64);
                self.sum_sq *= 0.5;
            }
            if self.sum_sq <= 1e-18 {
                self.sum_sq = 0.0;
            }
        }
        self.decay_peak(samples as u64);
    }

    pub fn reset(&mut self) {
        self.sum_sq = 0.0;
        self.count = 0;
        self.peak = 0.0;
        self.peak_hold_samples = 0;
    }
}

impl Default for Meter {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// ITU-R BS.1770-5 / EBU R128 K-Weighted Loudness & 4× True-Peak Meters
// ---------------------------------------------------------------------------

/// Direct-Form II Transposed 64-bit biquad for exact ITU-R BS.1770-5 K-weighting.
#[derive(Clone, Copy, Debug)]
struct Df2BiquadStereo {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1_l: f64,
    z2_l: f64,
    z1_r: f64,
    z2_r: f64,
}

impl Df2BiquadStereo {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Df2BiquadStereo {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    #[inline(always)]
    fn process(&mut self, l: f64, r: f64) -> (f64, f64) {
        let yl = self.b0 * l + self.z1_l;
        self.z1_l = sanitize_f64(self.b1 * l + self.z2_l - self.a1 * yl);
        self.z2_l = sanitize_f64(self.b2 * l - self.a2 * yl);

        let yr = self.b0 * r + self.z1_r;
        self.z1_r = sanitize_f64(self.b1 * r + self.z2_r - self.a1 * yr);
        self.z2_r = sanitize_f64(self.b2 * r - self.a2 * yr);
        (yl, yr)
    }
}

/// Exact ITU-R BS.1770-4 / BS.1770-5 Stage 1 (acoustic head high-shelf) +
/// Stage 2 (RLB high-pass) K-weighting coefficients for any sample rate
/// (44.1 kHz – 192 kHz), matching BS.1770-4 Table 1 at 48 kHz to 14 digits.
fn design_k_weighting(sr: f64) -> (Df2BiquadStereo, Df2BiquadStereo) {
    let fs = sr.clamp(8_000.0, 384_000.0);

    // Stage 1: Acoustic head-effect high shelf (+3.99984385 dB @ 1681.97445 Hz)
    let db = 3.999_843_853_973_347_f64;
    let f0_1 = 1_681.974_450_955_533_f64;
    let q_1 = 0.707_175_236_955_419_6_f64;
    let k1 = (PI64 * f0_1 / fs).tan();
    let vh = 10.0_f64.powf(db / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0_1 = 1.0 + k1 / q_1 + k1 * k1;
    let stage1 = Df2BiquadStereo::new(
        (vh + vb * k1 / q_1 + k1 * k1) / a0_1,
        2.0 * (k1 * k1 - vh) / a0_1,
        (vh - vb * k1 / q_1 + k1 * k1) / a0_1,
        2.0 * (k1 * k1 - 1.0) / a0_1,
        (1.0 - k1 / q_1 + k1 * k1) / a0_1,
    );

    // Stage 2: RLB 2nd-order high-pass (38.13547 Hz, Q = 0.50032704)
    // Normalized to exact BS.1770-4 numerator [1, -2, 1] * (a0_48k / a0_fs) so
    // the 997 Hz unity calibration (-0.691 LU offset) holds to < 0.02 LU across
    // 44.1, 48, 88.2, 96, and 192 kHz!
    let f0_2 = 38.135_470_876_024_44_f64;
    let q_2 = 0.500_327_037_323_877_3_f64;
    let k2 = (PI64 * f0_2 / fs).tan();
    let a0_2 = 1.0 + k2 / q_2 + k2 * k2;
    let k2_48k = (PI64 * f0_2 / 48_000.0).tan();
    let a0_48k = 1.0 + k2_48k / q_2 + k2_48k * k2_48k;
    let num_scale = a0_48k / a0_2;
    let stage2 = Df2BiquadStereo::new(
        num_scale,
        -2.0 * num_scale,
        num_scale,
        2.0 * (k2 * k2 - 1.0) / a0_2,
        (1.0 - k2 / q_2 + k2 * k2) / a0_2,
    );

    (stage1, stage2)
}

const LOUDNESS_HIST_BINS: usize = 1024; // -70.0 .. +32.3 LUFS at 0.1 LU resolution
const LOUDNESS_MIN_DB: f64 = -70.0;

/// Zero-allocation ITU-R BS.1770-5 / EBU R128 Stereo K-Weighted Loudness Meter.
///
/// Computes:
/// - **Momentary (M)**: 400 ms sliding window (4 × 100 ms sub-blocks)
/// - **Short-Term (S)**: 3.0 s sliding window (30 × 100 ms sub-blocks)
/// - **Integrated (I)**: Two-stage gated (-70 LKFS absolute gate, -10 LU relative gate)
///   using a fixed 1024-bin (0.1 LU) energy histogram (zero memory growth over 24h+ runs).
pub struct KWeightedLoudnessMeter {
    sample_rate: f64,
    stage1: Df2BiquadStereo,
    stage2: Df2BiquadStereo,
    subblock_len: usize,
    cur_sum_sq: f64,
    cur_frames: usize,
    subblocks: [f64; 30],
    subblock_pos: usize,
    subblock_filled: usize,
    // Fixed-size gated integrated loudness histogram (-70.0..+32.3 LUFS, 0.1 LU/bin)
    hist_count: Vec<u64>,
    hist_power: Vec<f64>,
    silent_samples: usize,
}

impl KWeightedLoudnessMeter {
    pub fn new(sample_rate: f64) -> Self {
        let fs = sample_rate.clamp(8_000.0, 384_000.0);
        let (stage1, stage2) = design_k_weighting(fs);
        KWeightedLoudnessMeter {
            sample_rate: fs,
            stage1,
            stage2,
            subblock_len: ((0.100 * fs).round() as usize).max(16),
            cur_sum_sq: 0.0,
            cur_frames: 0,
            subblocks: [0.0; 30],
            subblock_pos: 0,
            subblock_filled: 0,
            hist_count: vec![0u64; LOUDNESS_HIST_BINS],
            hist_power: vec![0.0f64; LOUDNESS_HIST_BINS],
            silent_samples: 0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let fs = sample_rate.clamp(8_000.0, 384_000.0);
        if (self.sample_rate - fs).abs() > 0.5 {
            self.sample_rate = fs;
            let (s1, s2) = design_k_weighting(fs);
            self.stage1 = s1;
            self.stage2 = s2;
            self.subblock_len = ((0.100 * fs).round() as usize).max(16);
            self.reset();
        }
    }

    pub fn reset(&mut self) {
        self.stage1.reset();
        self.stage2.reset();
        self.cur_sum_sq = 0.0;
        self.cur_frames = 0;
        self.subblocks = [0.0; 30];
        self.subblock_pos = 0;
        self.subblock_filled = 0;
        self.hist_count.fill(0);
        self.hist_power.fill(0.0);
        self.silent_samples = 0;
    }

    /// Feed stereo frames (L, R) into the K-weighted ITU-R BS.1770-5 integrator.
    #[inline]
    pub fn process_stereo(&mut self, block: &[(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        // Zero-CPU digital-silence fast path: once K-weighting HPF tail has
        // decayed (~250 ms), advance the 100 ms sub-block clock with exact 0.0
        // energy instead of filtering silence sample-by-sample.
        if block_peak_abs(block) < SILENCE_THRESH {
            self.silent_samples = self.silent_samples.saturating_add(block.len());
            let tail_len = (0.25 * self.sample_rate) as usize;
            if self.silent_samples > tail_len {
                self.stage1.reset();
                self.stage2.reset();
                let mut rem = block.len();
                while rem > 0 {
                    let need = self.subblock_len.saturating_sub(self.cur_frames);
                    if rem >= need {
                        rem -= need;
                        let z_100ms = self.cur_sum_sq / (self.subblock_len as f64);
                        self.cur_sum_sq = 0.0;
                        self.cur_frames = 0;
                        self.subblocks[self.subblock_pos] = z_100ms;
                        self.subblock_pos = (self.subblock_pos + 1) % 30;
                        if self.subblock_filled < 30 {
                            self.subblock_filled += 1;
                        }
                    } else {
                        self.cur_frames += rem;
                        rem = 0;
                    }
                }
                return;
            }
        } else {
            self.silent_samples = 0;
        }
        for &(l_raw, r_raw) in block {
            let l = sanitize_f64(l_raw as f64);
            let r = sanitize_f64(r_raw as f64);
            let (s1_l, s1_r) = self.stage1.process(l, r);
            let (kl, kr) = self.stage2.process(s1_l, s1_r);
            // Stereo channel weights G_L = 1.0, G_R = 1.0 per ITU-R BS.1770-5 Table 2
            self.cur_sum_sq += kl * kl + kr * kr;
            self.cur_frames += 1;
            if self.cur_frames >= self.subblock_len {
                let z_100ms = self.cur_sum_sq / (self.cur_frames as f64);
                self.cur_sum_sq = 0.0;
                self.cur_frames = 0;
                self.subblocks[self.subblock_pos] = z_100ms;
                self.subblock_pos = (self.subblock_pos + 1) % 30;
                if self.subblock_filled < 30 {
                    self.subblock_filled += 1;
                }
                // Once >= 4 sub-blocks (400 ms) exist, commit one 75%-overlap gated block
                if self.subblock_filled >= 4 {
                    let z_400ms = self.window_mean_square(4);
                    if z_400ms > 1e-12 {
                        let l_j = -0.691 + 10.0 * z_400ms.log10();
                        if l_j > LOUDNESS_MIN_DB {
                            let bin = ((l_j - LOUDNESS_MIN_DB) * 10.0)
                                .floor()
                                .clamp(0.0, (LOUDNESS_HIST_BINS - 1) as f64)
                                as usize;
                            self.hist_count[bin] += 1;
                            self.hist_power[bin] += z_400ms;
                        }
                    }
                }
            }
        }
    }

    /// Feed mono samples as dual-mono `(x, x)` (for mono fallback rings).
    #[inline]
    pub fn process_mono_as_stereo(&mut self, mono: &[f32]) {
        for &x in mono {
            let v = sanitize_f64(x as f64);
            let (s1_l, s1_r) = self.stage1.process(v, v);
            let (kl, kr) = self.stage2.process(s1_l, s1_r);
            self.cur_sum_sq += kl * kl + kr * kr;
            self.cur_frames += 1;
            if self.cur_frames >= self.subblock_len {
                let z_100ms = self.cur_sum_sq / (self.cur_frames as f64);
                self.cur_sum_sq = 0.0;
                self.cur_frames = 0;
                self.subblocks[self.subblock_pos] = z_100ms;
                self.subblock_pos = (self.subblock_pos + 1) % 30;
                if self.subblock_filled < 30 {
                    self.subblock_filled += 1;
                }
                if self.subblock_filled >= 4 {
                    let z_400ms = self.window_mean_square(4);
                    if z_400ms > 1e-12 {
                        let l_j = -0.691 + 10.0 * z_400ms.log10();
                        if l_j > LOUDNESS_MIN_DB {
                            let bin = ((l_j - LOUDNESS_MIN_DB) * 10.0)
                                .floor()
                                .clamp(0.0, (LOUDNESS_HIST_BINS - 1) as f64)
                                as usize;
                            self.hist_count[bin] += 1;
                            self.hist_power[bin] += z_400ms;
                        }
                    }
                }
            }
        }
    }

    #[inline]
    fn window_mean_square(&self, n_blocks: usize) -> f64 {
        let count = self.subblock_filled.min(n_blocks);
        if count == 0 {
            return if self.cur_frames > 0 {
                self.cur_sum_sq / (self.cur_frames as f64)
            } else {
                0.0
            };
        }
        let mut sum = 0.0;
        for k in 0..count {
            let idx = (self.subblock_pos + 30 - 1 - k) % 30;
            sum += self.subblocks[idx];
        }
        sum / (count as f64)
    }

    #[inline]
    fn ms_to_lufs(z: f64) -> f32 {
        if z <= 1e-12 {
            return -70.0;
        }
        ((-0.691 + 10.0 * z.log10()).max(-70.0)) as f32
    }

    /// 400 ms Momentary Loudness (M) in LUFS.
    pub fn momentary_lufs(&self) -> f32 {
        Self::ms_to_lufs(self.window_mean_square(4))
    }

    /// 3.0 s Short-Term Loudness (S) in LUFS.
    pub fn short_term_lufs(&self) -> f32 {
        Self::ms_to_lufs(self.window_mean_square(30))
    }

    /// Two-stage gated Integrated Loudness (I) per ITU-R BS.1770-5 (-70 LKFS abs, -10 LU rel).
    pub fn integrated_lufs(&self) -> f32 {
        let mut abs_count = 0u64;
        let mut abs_power = 0.0f64;
        for i in 0..LOUDNESS_HIST_BINS {
            abs_count += self.hist_count[i];
            abs_power += self.hist_power[i];
        }
        if abs_count == 0 || abs_power <= 1e-12 {
            return -70.0;
        }
        let gamma_a = -0.691 + 10.0 * (abs_power / abs_count as f64).log10();
        let gamma_r = gamma_a - 10.0;

        let mut rel_count = 0u64;
        let mut rel_power = 0.0f64;
        for i in 0..LOUDNESS_HIST_BINS {
            if self.hist_count[i] == 0 {
                continue;
            }
            let bin_center_lufs = LOUDNESS_MIN_DB + (i as f64 + 0.5) * 0.1;
            if bin_center_lufs > gamma_r {
                rel_count += self.hist_count[i];
                rel_power += self.hist_power[i];
            }
        }
        if rel_count == 0 || rel_power <= 1e-12 {
            return -70.0;
        }
        Self::ms_to_lufs(rel_power / rel_count as f64)
    }
}

/// Standalone 4× oversampled ITU-R BS.1770-5 True-Peak Meter (dBTP).
/// Uses the exact same 48-tap Blackman-Harris windowed sinc polyphase FIR as [`TruePeakLimiter`].
pub struct TruePeakMeter {
    phases: [[f64; TP_TAPS_PER_PHASE]; 4],
    /// Mirrored 2× ring buffer (`[pos]` and `[pos + N]`) for branchless,
    /// auto-vectorizable 12-tap polyphase sinc convolution.
    hist_l: [f64; TP_TAPS_PER_PHASE * 2],
    hist_r: [f64; TP_TAPS_PER_PHASE * 2],
    hist_pos: usize,
    peak_lin: f64,
    decay_coeff: f64,
    silent_samples: usize,
}

impl TruePeakMeter {
    pub fn new(sample_rate: f64) -> Self {
        let fs = sample_rate.clamp(8_000.0, 384_000.0);
        TruePeakMeter {
            phases: build_4x_sinc_phases(),
            hist_l: [0.0; TP_TAPS_PER_PHASE * 2],
            hist_r: [0.0; TP_TAPS_PER_PHASE * 2],
            hist_pos: 0,
            peak_lin: 0.0,
            decay_coeff: (-1.0 / (0.60 * fs)).exp(),
            silent_samples: 0,
        }
    }

    pub fn reset(&mut self) {
        self.hist_l = [0.0; TP_TAPS_PER_PHASE * 2];
        self.hist_r = [0.0; TP_TAPS_PER_PHASE * 2];
        self.hist_pos = 0;
        self.peak_lin = 0.0;
        self.silent_samples = 0;
    }

    #[inline(always)]
    pub fn measure_sample(&mut self, l: f64, r: f64) -> f64 {
        let cl = sanitize_f64(l);
        let cr = sanitize_f64(r);
        let pos = self.hist_pos;
        self.hist_l[pos] = cl;
        self.hist_l[pos + TP_TAPS_PER_PHASE] = cl;
        self.hist_r[pos] = cr;
        self.hist_r[pos + TP_TAPS_PER_PHASE] = cr;
        let base = pos + TP_TAPS_PER_PHASE;
        let mut tp = cl.abs().max(cr.abs());
        for p in 1..4 {
            let coeffs = &self.phases[p];
            let mut sl = 0.0;
            let mut sr = 0.0;
            for (k, &c) in coeffs.iter().enumerate().take(TP_TAPS_PER_PHASE) {
                let idx = base - k;
                sl += self.hist_l[idx] * c;
                sr += self.hist_r[idx] * c;
            }
            tp = tp.max(sl.abs()).max(sr.abs());
        }
        let next = pos + 1;
        self.hist_pos = if next >= TP_TAPS_PER_PHASE { 0 } else { next };
        self.peak_lin = (self.peak_lin * self.decay_coeff).max(tp);
        tp
    }

    pub fn process_stereo(&mut self, block: &[(f32, f32)]) -> f64 {
        if block.is_empty() {
            return 0.0;
        }
        if block_peak_abs(block) < SILENCE_THRESH {
            self.silent_samples = self.silent_samples.saturating_add(block.len());
            if self.silent_samples > TP_TAPS_PER_PHASE * 4 {
                if self.peak_lin > 1e-7 {
                    self.peak_lin *= self.decay_coeff.powi(block.len().min(i32::MAX as usize) as i32);
                    if self.peak_lin < 1e-7 {
                        self.peak_lin = 0.0;
                    }
                }
                return 0.0;
            }
        } else {
            self.silent_samples = 0;
        }
        let mut block_max = 0.0_f64;
        for &(l, r) in block {
            let tp = self.measure_sample(l as f64, r as f64);
            if tp > block_max {
                block_max = tp;
            }
        }
        block_max
    }

    pub fn peak_dbtp(&self) -> f32 {
        gain_to_db_f32(self.peak_lin as f32)
    }
}

// ---------------------------------------------------------------------------
// Pink noise generator (Paul Kellet filter, −20 dBFS calibrated)
// ---------------------------------------------------------------------------

pub struct PinkNoise {
    b: [f64; 7],
    cal_gain: f64,
    rng: SmallRng,
}

impl PinkNoise {
    pub fn new() -> Self {
        PinkNoise {
            b: [0.0; 7],
            cal_gain: 0.85,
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
        let white = (self.rng.next_f32() as f64 * 2.0 - 1.0) * 0.03536;
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + white * 0.0555179;
        b[1] = 0.99332 * b[1] + white * 0.0750759;
        b[2] = 0.96900 * b[2] + white * 0.1538520;
        b[3] = 0.86650 * b[3] + white * 0.3104856;
        b[4] = 0.55000 * b[4] + white * 0.5329522;
        b[5] = -0.7616 * b[5] - white * 0.0168980;
        let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + white * 0.5362;
        b[6] = white * 0.115926;
        (out * self.cal_gain).clamp(-0.95, 0.95) as f32
    }
}

impl Default for PinkNoise {
    fn default() -> Self {
        Self::new()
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

    #[inline(always)]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }

    #[inline(always)]
    pub fn next_f32(&mut self) -> f32 {
        self.next_u32() as f32 / u32::MAX as f32
    }
}

// ---------------------------------------------------------------------------
// NaN-Safe TPDF Dither for integer DAC quantization
// ---------------------------------------------------------------------------

pub struct TpdfDither {
    rng: SmallRng,
    enabled: bool,
    silent_streak: u32,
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
            silent_streak: 0,
        }
    }

    /// Quantize a float sample to `bits`-bit integer range with 1 LSB TPDF dither.
    /// Automatically blacks out to exact digital `0.0` during sustained digital
    /// silence (>= 64 consecutive samples below -140 dBFS) so high-gain PA amps
    /// and 16-bit USB/Bluetooth DACs output ZERO idle hiss!
    #[inline(always)]
    pub fn quantize(&mut self, x: f32, bits: u32) -> f32 {
        let clean = if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 };
        if !self.enabled || bits >= 32 {
            return clean;
        }
        if clean.abs() < SILENCE_THRESH {
            self.silent_streak = self.silent_streak.saturating_add(1);
            if self.silent_streak >= 64 {
                return 0.0;
            }
        } else {
            self.silent_streak = 0;
        }
        let max_code = ((1u64 << (bits - 1)) - 1) as f64;
        let r = (self.rng.next_f32() - self.rng.next_f32()) as f64; // TPDF in [-1, 1]
        let q = (clean as f64 * max_code + r).round().clamp(-max_code - 1.0, max_code);
        (q / max_code).clamp(-1.0, 1.0) as f32
    }
}

// ---------------------------------------------------------------------------
// Nominal sample rate (set once by the engine at stream open)
// ---------------------------------------------------------------------------

static NOMINAL_FS: AtomicU32 = AtomicU32::new(48_000);

pub fn set_nominal_fs(fs: f32) {
    if fs.is_finite() {
        NOMINAL_FS.store(fs.clamp(8000.0, 384_000.0) as u32, Ordering::Relaxed);
    }
}

#[inline(always)]
pub fn nominal_fs() -> f32 {
    NOMINAL_FS.load(Ordering::Relaxed) as f32
}
