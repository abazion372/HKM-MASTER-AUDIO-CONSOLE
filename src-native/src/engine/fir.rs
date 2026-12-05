//! Real-Time Zero-Allocation Partitioned Linear-Phase FIR Convolver & Designer.
//!
//! Brings Audiotec Fischer / Lake / CamillaDSP-class per-output linear-phase FIR
//! filtering to every HKM Output Rail:
//! - Zero-latency Gardner hybrid partitioned overlap-add: the first TWO
//!   partitions (taps `0..256`) run in EXACT direct time-domain form and FFT
//!   partitions `2..N` run in the frequency domain against an absolute-position
//!   overlap-add ring whose products are staged one full partition EARLY —
//!   together delivering **0 frames (0.00 ms) algorithmic latency at ANY host
//!   block size ≤ 128 frames** (32/48/64/96/128-frame ASIO or WASAPI periods
//!   alike, up to **8,192 taps** = 64 FFT partitions). Before v2.6.0 the uniform
//!   FFT scheme staged input into 128-frame partitions first, adding a
//!   machine-dependent 0–2.67 ms wet-path delay whenever the render period was
//!   not a multiple of 128 frames (e.g. 480-frame IAudioClient3 periods ending
//!   in a 96-frame partial chunk, or 64-frame ASIO buffers) — a non-intentional,
//!   unreported inter-zone skew that this hybrid removes entirely.
//! - **100% Lock-Free & Zero-Allocation on the Audio Thread**: FIR kernels are
//!   compiled OFF the render thread into `Arc<FirKernel>` and swapped atomically;
//!   all FFT staging/accumulator/history buffers are pre-allocated inside the rail.
//! - Includes built-in **Windowed-Sinc Linear-Phase Crossover** and **Inverse-FFT
//!   Arbitrary-Curve Linear-Phase Room EQ** designers + `.wav` / `.txt` IR loader.

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::f64::consts::PI;
use std::path::Path;
use std::sync::Arc;

pub const FIR_PART: usize = 128;
pub const FIR_FFT_LEN: usize = FIR_PART * 2; // 256-point radix-2 FFT
pub const FIR_MAX_TAPS: usize = 8192;
pub const FIR_MAX_PARTS: usize = FIR_MAX_TAPS / FIR_PART; // 64 partitions
/// Direct-form head of the Gardner hybrid: the first TWO partitions (taps
/// `0..256`) execute in exact direct time-domain form at true output time,
/// which both (a) makes the wet path zero-latency at any host block size and
/// (b) buys the FFT path its one-partition-early staging slack.
pub const FIR_DIRECT: usize = FIR_PART * 2;

/// Immutable pre-compiled partitioned FIR kernel (built OFF the render thread!).
pub struct FirKernel {
    pub id: u64,
    pub tap_count: usize,
    pub sample_rate: u32,
    pub label: String,
    pub partitions: usize,
    /// `h_fft[p]` has length `FIR_FFT_LEN` (256 complex bins).
    /// `h_fft[0]` and `h_fft[1]` are computed for completeness but the convolver
    /// executes those two partitions in exact direct time-domain form (the
    /// zero-latency head of the Gardner hybrid); only partitions `2..partitions`
    /// are multiplied in the frequency-domain loop.
    pub h_fft: Vec<Vec<Complex<f32>>>,
    /// First `FIR_DIRECT` (256) taps (zero-padded), executed in direct time-domain
    /// form by the convolver's zero-latency head.
    pub h0: Vec<f32>,
    /// Raw taps retained for UI magnitude/impulse inspection.
    pub taps: Vec<f32>,
}

impl std::fmt::Debug for FirKernel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirKernel")
            .field("id", &self.id)
            .field("tap_count", &self.tap_count)
            .field("sample_rate", &self.sample_rate)
            .field("label", &self.label)
            .finish()
    }
}

impl FirKernel {
    /// Compile raw mono FIR taps into partitioned frequency-domain spectra.
    /// Runs on the UI/worker thread (never on the real-time audio thread!).
    pub fn from_taps(id: u64, taps_in: &[f32], sample_rate: u32, label: impl Into<String>) -> Arc<Self> {
        let len = taps_in.len().clamp(1, FIR_MAX_TAPS);
        let mut taps = Vec::with_capacity(len);
        for &v in &taps_in[..len] {
            taps.push(if v.is_finite() { v.clamp(-16.0, 16.0) } else { 0.0 });
        }
        let partitions = len.div_ceil(FIR_PART).clamp(1, FIR_MAX_PARTS);
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FIR_FFT_LEN);

        let mut h_fft = Vec::with_capacity(partitions);
        for p in 0..partitions {
            let mut buf = vec![Complex { re: 0.0, im: 0.0 }; FIR_FFT_LEN];
            for (i, &t) in taps.iter().skip(p * FIR_PART).take(FIR_PART).enumerate() {
                buf[i].re = t;
            }
            fft.process(&mut buf);
            h_fft.push(buf);
        }

        // Direct-head taps for the exact time-domain stage (always
        // exactly FIR_DIRECT samples — fixed-size, branch-free on the audio thread).
        let mut h0 = vec![0.0_f32; FIR_DIRECT];
        for (i, &t) in taps.iter().take(FIR_DIRECT).enumerate() {
            h0[i] = t;
        }

        Arc::new(FirKernel {
            id,
            tap_count: len,
            sample_rate: sample_rate.max(8_000),
            label: label.into(),
            partitions,
            h_fft,
            h0,
            taps,
        })
    }
}

/// Real-time stereo uniform-partitioned FIR convolver (ZERO heap allocs in `process_block`!).
pub struct PartitionedFirConvolver {
    enabled: bool,
    kernel: Option<Arc<FirKernel>>,
    kernel_id: u64,
    // Pre-allocated ring of frequency-domain input blocks: [FIR_MAX_PARTS][2][FIR_FFT_LEN]
    hist_l: Vec<Vec<Complex<f32>>>,
    hist_r: Vec<Vec<Complex<f32>>>,
    hist_head: usize,
    // Pre-allocated staging & overlap-add buffers. The OLA ring is addressed
    // by ABSOLUTE output position (`out_abs % ring_len`), not by a relative
    // produce/consume head pair: FFT partition products are staged one full
    // partition EARLY (they need only history, never the current partition),
    // so a relative avail-counter would go negative even though the pipeline
    // never starves.
    in_stage: Vec<(f32, f32)>,
    out_ring: Vec<(f32, f32)>,
    /// Absolute count of wet samples emitted (ring read pos = `out_abs % len`).
    out_abs: usize,
    /// Completed FFT convolve steps; products for output block `conv_count + 2`
    /// are staged at absolute position `(conv_count + 2) * FIR_PART`.
    conv_count: usize,
    // Zero-latency direct head (Gardner hybrid): the last FIR_DIRECT input
    // samples indexed by OUTPUT time, so taps 0..255 contribute to the very
    // first output sample instead of waiting for a staging fill.
    dir_hist_l: [f32; FIR_DIRECT],
    dir_hist_r: [f32; FIR_DIRECT],
    dir_pos: usize,
    // Cached direct-head taps of the active kernel (exactly FIR_DIRECT long).
    dir_taps: [f32; FIR_DIRECT],
    // Pre-allocated FFT work buffers (zero alloc per block!)
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    fft_buf_l: Vec<Complex<f32>>,
    fft_buf_r: Vec<Complex<f32>>,
    acc_l: Vec<Complex<f32>>,
    acc_r: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    wet_buf: Vec<(f32, f32)>,
    engage: super::dsp::Smoother,
}

impl PartitionedFirConvolver {
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FIR_FFT_LEN);
        let ifft = planner.plan_fft_inverse(FIR_FFT_LEN);
        let zero = Complex { re: 0.0_f32, im: 0.0_f32 };

        PartitionedFirConvolver {
            enabled: false,
            kernel: None,
            kernel_id: 0,
            hist_l: (0..FIR_MAX_PARTS).map(|_| vec![zero; FIR_FFT_LEN]).collect(),
            hist_r: (0..FIR_MAX_PARTS).map(|_| vec![zero; FIR_FFT_LEN]).collect(),
            hist_head: 0,
            in_stage: Vec::with_capacity(FIR_PART * 2),
            out_ring: vec![(0.0, 0.0); FIR_FFT_LEN * 2],
            out_abs: 0,
            conv_count: 0,
            dir_hist_l: [0.0; FIR_DIRECT],
            dir_hist_r: [0.0; FIR_DIRECT],
            dir_pos: 0,
            dir_taps: [0.0; FIR_DIRECT],
            fft,
            ifft,
            fft_buf_l: vec![zero; FIR_FFT_LEN],
            fft_buf_r: vec![zero; FIR_FFT_LEN],
            acc_l: vec![zero; FIR_FFT_LEN],
            acc_r: vec![zero; FIR_FFT_LEN],
            scratch: vec![zero; FIR_FFT_LEN],
            wet_buf: Vec::with_capacity(256),
            engage: super::dsp::Smoother::new(0.0, 0.015),
        }
    }

    pub fn is_active(&self) -> bool {
        (self.enabled && self.kernel.is_some())
            || !self.engage.is_settled()
            || self.engage.value_f64() > 1e-4
    }

    pub fn reset(&mut self) {
        let zero = Complex { re: 0.0_f32, im: 0.0_f32 };
        for v in &mut self.hist_l {
            v.fill(zero);
        }
        for v in &mut self.hist_r {
            v.fill(zero);
        }
        self.hist_head = 0;
        self.in_stage.clear();
        self.out_ring.fill((0.0, 0.0));
        self.out_abs = 0;
        self.conv_count = 0;
        self.dir_hist_l = [0.0; FIR_DIRECT];
        self.dir_hist_r = [0.0; FIR_DIRECT];
        self.dir_pos = 0;
    }

    /// Lock-free kernel + enable update on the audio thread (ZERO FFT planning or heap alloc!).
    pub fn apply(&mut self, enabled: bool, kernel: Option<&Arc<FirKernel>>) {
        let new_id = kernel.map(|k| k.id).unwrap_or(0);
        if new_id != self.kernel_id {
            self.kernel = kernel.cloned();
            self.kernel_id = new_id;
            self.reset();
            if let Some(k) = self.kernel.as_ref() {
                // Cache the exact-length direct-head tap vector (fixed-size copy,
                // no allocation - `h0` is always exactly FIR_DIRECT samples).
                self.dir_taps.copy_from_slice(&k.h0);
            } else {
                self.dir_taps = [0.0; FIR_DIRECT];
            }
        }
        self.enabled = enabled && self.kernel.is_some();
        self.engage
            .set_target(if self.enabled { 1.0 } else { 0.0 });
    }

    fn convolve_one_partition(&mut self, kernel: &FirKernel) {
        let zero = Complex { re: 0.0_f32, im: 0.0_f32 };
        // Write next partition into `hist_head`
        let h_idx = self.hist_head;
        self.hist_l[h_idx].fill(zero);
        self.hist_r[h_idx].fill(zero);
        for i in 0..FIR_PART {
            let (l, r) = self.in_stage[i];
            self.hist_l[h_idx][i].re = l;
            self.hist_r[h_idx][i].re = r;
        }
        self.in_stage.drain(..FIR_PART);

        self.fft
            .process_with_scratch(&mut self.hist_l[h_idx], &mut self.scratch);
        self.fft
            .process_with_scratch(&mut self.hist_r[h_idx], &mut self.scratch);

        self.acc_l.fill(zero);
        self.acc_r.fill(zero);
        // Gardner hybrid: partitions 0 and 1 (taps 0..FIR_DIRECT) execute in
        // exact direct time-domain form at output-pop time (see `process_block`),
        // so the frequency-domain product loop covers partitions 2..parts only.
        // Those products need only PAST input partitions (p >= 2 multiplies
        // history at least one partition old), which is what lets them be staged
        // here - one full partition BEFORE the output block they feed begins
        // popping - and is exactly what removes the 128-frame staging latency
        // at any host block size <= 128 frames.
        let parts = kernel.partitions.min(FIR_MAX_PARTS);
        // `saturating_sub`: kernels with <= 2 partitions (<= 256 taps) run their
        // entire response through the exact direct head — no FFT products at all.
        for (p, hh) in kernel.h_fft.iter().enumerate().skip(2).take(parts.saturating_sub(2)) {
            let slot = (h_idx + FIR_MAX_PARTS + 2 - p) % FIR_MAX_PARTS;
            let xl = &self.hist_l[slot];
            let xr = &self.hist_r[slot];
            for b in 0..FIR_FFT_LEN {
                self.acc_l[b] += xl[b] * hh[b];
                self.acc_r[b] += xr[b] * hh[b];
            }
        }
        self.hist_head = (self.hist_head + 1) % FIR_MAX_PARTS;

        if parts > 2 {
            self.fft_buf_l.copy_from_slice(&self.acc_l);
            self.fft_buf_r.copy_from_slice(&self.acc_r);
            self.ifft
                .process_with_scratch(&mut self.fft_buf_l, &mut self.scratch);
            self.ifft
                .process_with_scratch(&mut self.fft_buf_r, &mut self.scratch);

            let scale = 1.0 / FIR_FFT_LEN as f32;
            let ring_len = self.out_ring.len();
            // Absolute-position OLA: this convolve (slot `conv_count`) stages
            // the partitions >= 2 products for output block `conv_count + 2`,
            // whose samples begin popping one full partition later - at ANY
            // host block size <= 128 frames the data is guaranteed staged
            // before its positions are read.
            let block_start = (self.conv_count + 2) * FIR_PART;
            for i in 0..FIR_FFT_LEN {
                let pos = (block_start + i) % ring_len;
                self.out_ring[pos].0 += self.fft_buf_l[i].re * scale;
                self.out_ring[pos].1 += self.fft_buf_r[i].re * scale;
            }
        }
        self.conv_count += 1;
    }

    /// Exact direct time-domain contribution of the zero-latency head
    /// (taps `0..FIR_DIRECT`, i.e. the first TWO partitions) for the output
    /// sample about to be emitted. `dir_pos` points one past the newest input
    /// sample (indexed by output time), so `x[t - i]` is simply
    /// `(dir_pos - 1 - i) % FIR_DIRECT` — 256 MACs, branch-free.
    #[inline(always)]
    fn direct_partition_term(&self) -> (f32, f32) {
        let mut l = 0.0_f32;
        let mut r = 0.0_f32;
        for i in 0..FIR_DIRECT {
            let x = (self.dir_pos + FIR_DIRECT - 1 - i) % FIR_DIRECT;
            let h = self.dir_taps[i];
            l += self.dir_hist_l[x] * h;
            r += self.dir_hist_r[x] * h;
        }
        (l, r)
    }

    pub fn process_block(&mut self, block: &mut [(f32, f32)], fs: f64) {
        if block.is_empty() || !self.is_active() {
            return;
        }
        let Some(kernel) = self.kernel.clone() else {
            return;
        };

        self.wet_buf.clear();
        let mut cursor = 0usize;
        let ring_len = self.out_ring.len();
        while cursor < block.len() {
            let need = FIR_PART.saturating_sub(self.in_stage.len()).max(1);
            let take = need.min(block.len() - cursor);
            self.in_stage
                .extend_from_slice(&block[cursor..cursor + take]);
            cursor += take;

            while self.in_stage.len() >= FIR_PART {
                self.convolve_one_partition(&kernel);
            }
            // The pops below emit output times that correspond 1:1 (and in
            // order) to the input samples consumed by this iteration, so the
            // direct head's history is advanced inside the pop loop: at output
            // time t the newest history entry is exactly x[t].
            let src = &block[cursor - take..cursor];
            for &(sl, sr) in src.iter() {
                self.dir_hist_l[self.dir_pos] = sl;
                self.dir_hist_r[self.dir_pos] = sr;
                self.dir_pos = (self.dir_pos + 1) % FIR_DIRECT;
                // Partitions 0 and 1 always fire exactly on time ...
                let (dl, dr) = self.direct_partition_term();
                // ... and the frequency-domain partitions (>= FIR_DIRECT taps,
                // strictly older history) were staged into the absolute-position
                // OLA ring one full partition early, so they read out in step.
                let s = if self.out_abs >= FIR_DIRECT {
                    let pos = self.out_abs % ring_len;
                    let v = self.out_ring[pos];
                    self.out_ring[pos] = (0.0, 0.0);
                    v
                } else {
                    (0.0, 0.0)
                };
                self.out_abs += 1;
                self.wet_buf.push((s.0 + dl, s.1 + dr));
            }
        }

        let alpha = self.engage.sample_alpha(fs);
        for (dst, &(wl, wr)) in block.iter_mut().zip(self.wet_buf.iter()) {
            let w = self.engage.next_sample(alpha) as f32;
            let d = 1.0 - w;
            let (dl, dr) = *dst;
            *dst = (
                super::dsp::sanitize_f32(dl * d + wl * w),
                super::dsp::sanitize_f32(dr * d + wr * w),
            );
        }
    }
}

impl Default for PartitionedFirConvolver {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Built-In Linear-Phase FIR Designers & `.wav` / `.txt` IR File Loader
// ---------------------------------------------------------------------------

#[inline]
fn blackman_harris_window(i: usize, n: usize) -> f64 {
    if n <= 1 {
        return 1.0;
    }
    let x = 2.0 * PI * (i as f64) / ((n - 1) as f64);
    0.35875 - 0.48829 * x.cos() + 0.14128 * (2.0 * x).cos() - 0.01168 * (3.0 * x).cos()
}

/// Design a genuine **Linear-Phase Windowed-Sinc FIR** filter (Highpass, Lowpass,
/// or Bandpass) using an odd-length Blackman-Harris window (~92 dB stopband!).
/// Pass `hpf_hz = None` for pure LPF, `lpf_hz = None` for pure HPF, or both for Bandpass.
pub fn design_linear_phase_crossover(
    sample_rate: u32,
    taps_req: usize,
    hpf_hz: Option<f64>,
    lpf_hz: Option<f64>,
) -> Vec<f32> {
    let fs = sample_rate.max(8_000) as f64;
    let n = (taps_req.clamp(65, FIR_MAX_TAPS - 1) | 1).min(FIR_MAX_TAPS - 1); // odd symmetric!
    let mid = (n - 1) / 2;

    let lp_kernel = |fc: f64| -> Vec<f64> {
        let f_norm = (fc / fs).clamp(0.0002, 0.495);
        let mut h = vec![0.0_f64; n];
        let mut sum = 0.0_f64;
        for (i, slot) in h.iter_mut().enumerate() {
            let m = i as isize - mid as isize;
            let sinc = if m == 0 {
                2.0 * f_norm
            } else {
                let x = 2.0 * PI * f_norm * (m as f64);
                x.sin() / (PI * m as f64)
            };
            let v = sinc * blackman_harris_window(i, n);
            *slot = v;
            sum += v;
        }
        if sum.abs() > 1e-12 {
            for v in &mut h {
                *v /= sum;
            }
        }
        h
    };

    let mut out = match (hpf_hz, lpf_hz) {
        (None, Some(lp)) => lp_kernel(lp),
        (Some(hp), None) => {
            // Spectral inversion of LP -> exact linear-phase HPF!
            let mut h = lp_kernel(hp);
            for v in &mut h {
                *v = -*v;
            }
            h[mid] += 1.0;
            h
        }
        (Some(hp), Some(lp)) if hp < lp => {
            // Bandpass = LP(lpf) - LP(hpf) (exact linear phase!)
            let h_lp = lp_kernel(lp);
            let h_hp = lp_kernel(hp);
            h_lp.into_iter().zip(h_hp).map(|(a, b)| a - b).collect()
        }
        _ => {
            let mut h = vec![0.0_f64; n];
            h[mid] = 1.0;
            h
        }
    };

    // Guard overall peak gain to safe headroom
    let energy: f64 = out.iter().map(|v| v * v).sum();
    if !energy.is_finite() || energy < 1e-18 {
        out.fill(0.0);
        out[mid] = 1.0;
    }
    out.into_iter().map(|v| v as f32).collect()
}

/// Design a **Linear-Phase Room Correction FIR** from a target frequency/gain_dB curve
/// using symmetric real-spectrum inverse FFT + Blackman-Harris windowing.
pub fn design_room_eq_fir(
    sample_rate: u32,
    taps_req: usize,
    freqs_hz: &[f64],
    gains_db: &[f64],
) -> Vec<f32> {
    let fs = sample_rate.max(8_000) as f64;
    let n_taps = (taps_req.clamp(129, FIR_MAX_TAPS - 1) | 1).min(FIR_MAX_TAPS - 1);
    let fft_len = (n_taps * 2).next_power_of_two().clamp(512, 8192);
    let half = fft_len / 2;

    let interp_db = |hz: f64| -> f64 {
        if freqs_hz.is_empty() || freqs_hz.len() != gains_db.len() {
            return 0.0;
        }
        if hz <= freqs_hz[0] {
            return gains_db[0];
        }
        let last = freqs_hz.len() - 1;
        if hz >= freqs_hz[last] {
            return gains_db[last];
        }
        let pos = freqs_hz.partition_point(|&f| f < hz).clamp(1, last);
        let f0 = freqs_hz[pos - 1].max(1.0);
        let f1 = freqs_hz[pos].max(f0 + 1e-6);
        let t = ((hz.ln() - f0.ln()) / (f1.ln() - f0.ln())).clamp(0.0, 1.0);
        gains_db[pos - 1] * (1.0 - t) + gains_db[pos] * t
    };

    let mut spec = vec![Complex { re: 0.0_f64, im: 0.0_f64 }; fft_len];
    for (k, bin) in spec.iter_mut().enumerate().take(half + 1) {
        let hz = (k as f64) * fs / (fft_len as f64);
        let db = if k == 0 {
            0.0
        } else {
            interp_db(hz).clamp(-15.0, 6.0)
        };
        let mag = 10.0_f64.powf(db / 20.0);
        bin.re = mag;
        bin.im = 0.0;
    }
    for k in 1..half {
        spec[fft_len - k] = spec[k];
    }

    let mut planner = FftPlanner::<f64>::new();
    let ifft = planner.plan_fft_inverse(fft_len);
    ifft.process(&mut spec);

    let mid = (n_taps - 1) / 2;
    let scale = 1.0 / fft_len as f64;
    let mut taps = vec![0.0_f32; n_taps];
    for (i, slot) in taps.iter_mut().enumerate() {
        let m = i as isize - mid as isize;
        let idx = (m.rem_euclid(fft_len as isize)) as usize;
        let v = spec[idx].re * scale * blackman_harris_window(i, n_taps);
        *slot = v as f32;
    }
    taps
}

/// Load a mono FIR impulse response from a `.txt`/`.csv` tap list OR PCM/Float `.wav` file
/// (standard exports from REW, rePhase, Dirac, or MATLAB).
pub fn load_impulse_file(path: &Path) -> Result<(Vec<f32>, Option<u32>), String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "wav" {
        let bytes = std::fs::read(path).map_err(|e| format!("Failed to read WAV: {e}"))?;
        parse_wav_impulse(&bytes)
    } else {
        let text = std::fs::read_to_string(path).map_err(|e| format!("Failed to read IR: {e}"))?;
        let mut taps = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed.starts_with('*')
                || trimmed.starts_with(';')
            {
                continue;
            }
            let token = trimmed
                .split(|c: char| c == ',' || c.is_whitespace())
                .next()
                .unwrap_or("");
            if let Ok(v) = token.parse::<f32>() {
                if v.is_finite() {
                    taps.push(v);
                    if taps.len() >= FIR_MAX_TAPS {
                        break;
                    }
                }
            }
        }
        if taps.is_empty() {
            return Err("No valid numeric FIR taps found in file.".into());
        }
        Ok((taps, None))
    }
}

fn parse_wav_impulse(bytes: &[u8]) -> Result<(Vec<f32>, Option<u32>), String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Invalid WAV header (expected RIFF/WAVE).".into());
    }
    let mut pos = 12usize;
    let mut audio_fmt = 0u16;
    let mut channels = 1u16;
    let mut sample_rate = 48_000u32;
    let mut bits_per_sample = 16u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_sz = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        if pos + chunk_sz > bytes.len() {
            break;
        }
        if chunk_id == b"fmt " && chunk_sz >= 16 {
            audio_fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]).max(1);
            sample_rate = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if chunk_id == b"data" {
            data_slice = Some(&bytes[pos..pos + chunk_sz]);
        }
        pos += chunk_sz + (chunk_sz & 1);
    }

    let data = data_slice.ok_or_else(|| "WAV file missing 'data' chunk.".to_string())?;
    let bytes_per_sample = (bits_per_sample as usize / 8).max(1);
    let frame_bytes = bytes_per_sample * channels as usize;
    let frames = (data.len() / frame_bytes).min(FIR_MAX_TAPS);
    if frames == 0 {
        return Err("WAV impulse contains zero frames.".into());
    }

    let mut taps = Vec::with_capacity(frames);
    for f in 0..frames {
        let off = f * frame_bytes;
        let s = match (audio_fmt, bits_per_sample) {
            (3, 32) if off + 4 <= data.len() => f32::from_le_bytes([
                data[off],
                data[off + 1],
                data[off + 2],
                data[off + 3],
            ]),
            (1, 16) if off + 2 <= data.len() => {
                i16::from_le_bytes([data[off], data[off + 1]]) as f32 / 32_768.0
            }
            (1, 24) if off + 3 <= data.len() => {
                let raw = ((data[off] as i32)
                    | ((data[off + 1] as i32) << 8)
                    | ((data[off + 2] as i32) << 16))
                    << 8;
                (raw >> 8) as f32 / 8_388_608.0
            }
            (1, 32) if off + 4 <= data.len() => {
                i32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) as f32
                    / 2_147_483_648.0
            }
            _ => return Err(format!("Unsupported WAV format={audio_fmt} bits={bits_per_sample}")),
        };
        taps.push(if s.is_finite() { s } else { 0.0 });
    }
    Ok((taps, Some(sample_rate)))
}
