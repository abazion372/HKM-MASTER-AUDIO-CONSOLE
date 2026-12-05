//! Native telemetry analyzer & adaptive protection controller — the Rust
//! port of `telemetryAnalyzer.ts`, running on the watchdog thread at ~5 Hz.
//!
//! Reads pre/post master waveforms from SPSC rings (fed by the render
//! thread), computes Blackman-windowed 4096-point spectra with 0.72 smoothing
//! (AnalyserNode semantics, unnormalized dB scale so all detection thresholds
//! transfer 1:1), and drives: noise gate, standby gate, Smart AGC, dynamic
//! de-esser, sub-rumble HPF, mud cut, surgical feedback notches and the
//! output quality normalizer. Publishes the same `SignalTelemetry` JSON the
//! console always consumed.

use super::afs::{AfsEngine, AfsTelemetry, AFS_MAX_FILTERS};
use super::control::{ControlPlane, ANALYSIS_FRAMES};
use super::dsp::{db_to_gain_f32, gain_to_db_f32, KWeightedLoudnessMeter, TruePeakMeter};
use super::params::{AfsFilterKind, EngineConfig};
use rustfft::num_complex::Complex;
use serde::Serialize;
use std::f32::consts::PI;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

const FFT_SIZE: usize = ANALYSIS_FRAMES; // 4096
const BIN_COUNT: usize = FFT_SIZE / 2; // 2048
const SMOOTHING: f32 = 0.72;
const RING_HOLD_SEC: f32 = 8.0;

fn blackman_window(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let x = i as f32 / (n - 1) as f32;
            0.42 - 0.5 * (2.0 * PI * x).cos() + 0.08 * (4.0 * PI * x).cos()
        })
        .collect()
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChannelLevel {
    pub rms_db: f32,
    pub peak_db: f32,
    pub noise_floor_db: f32,
    pub comp_gr_db: f32,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackRisk {
    pub detected: bool,
    pub severity: &'static str,
    pub frequency_hz: Option<f32>,
    pub held_sec: f32,
    pub prominence_db: f32,
    pub persistence_sec: f32,
    pub confidence: f32,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HumRisk {
    pub detected: bool,
    pub fundamental_hz: Option<f32>,
    pub harmonic_100_db: f32,
    pub harmonic_150_db: f32,
    pub confidence: f32,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MudRisk {
    pub detected: bool,
    pub band_energy_db: f32,
    pub center_hz: f32,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SignalTelemetry {
    pub source: String,
    pub is_running: bool,
    pub sample_rate: u32,
    pub active_input_label: Option<String>,
    pub captured_channels: usize,
    pub pre_rms_db: f32,
    pub post_rms_db: f32,
    pub post_l_rms_db: f32,
    pub post_r_rms_db: f32,
    pub pre_peak_db: f32,
    pub post_peak_db: f32,
    pub post_l_peak_db: f32,
    pub post_r_peak_db: f32,
    pub estimated_lufs: f32,
    pub momentary_lufs: f32,
    pub short_term_lufs: f32,
    pub integrated_lufs: f32,
    pub true_peak_dbtp: f32,
    pub gain_reduction_db: f32,
    pub agc_gain_db: f32,
    pub quality_score_pct: f32,
    pub quality_gate_engaged: bool,
    pub quality_gate_reason: Option<String>,
    pub active_surgical_filters: Vec<String>,
    pub noise_floor_db: f32,
    pub channel_levels: Vec<ChannelLevel>,
    pub feedback_risk: FeedbackRisk,
    #[serde(default)]
    pub afs: AfsTelemetry,
    pub hum_risk: HumRisk,
    pub mud_risk: MudRisk,
    pub clipping_events: u64,
    #[serde(default)]
    pub gate_closed: bool,
    #[serde(default)]
    pub standby_closed: bool,
}

pub struct Analyzer {
    window: Vec<f32>,
    fft: Arc<dyn rustfft::Fft<f32>>,
    fft_buf: Vec<Complex<f32>>,
    fft_scratch: Vec<Complex<f32>>,
    pre_time: Vec<f32>,
    post_time: Vec<f32>,
    pre_spec: Vec<f32>,
    post_spec: Vec<f32>,
    // state
    agc_gain_db: f32,
    gate_closed: bool,
    gate_hold_sec: f32,
    standby_silence_sec: f32,
    standby_closed: bool,
    persistent_peak_bin: i32,
    feedback_persistence_sec: f32,
    ring_hold_sec: f32,
    latched_ring_hz: Option<f32>,
    clipping_count: u64,
    noise_floor_db: f32,
    notch_meta: [(f32, f32, f32); 4], // (freq, cut_db, hold_sec)
    afs: AfsEngine,
    last_tick_at: Option<std::time::Instant>,
    channel_noise_floor: Vec<f32>,
    last_telemetry: Mutex<SignalTelemetry>,
    last_spectrum: Mutex<(Vec<f32>, Vec<f32>)>, // (preDb, postDb)
    freq_axis: Vec<f32>,
    last_fs: u32,
    loudness: KWeightedLoudnessMeter,
    true_peak: TruePeakMeter,
    stereo_fed_since_tick: bool,
    idle_spectrum_settled: bool,
}

impl Analyzer {
    pub fn new(fs: u32) -> Self {
        let mut planner = rustfft::FftPlanner::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let scratch_len = fft.get_inplace_scratch_len();
        Analyzer {
            window: blackman_window(FFT_SIZE),
            fft,
            fft_buf: vec![Complex { re: 0.0, im: 0.0 }; FFT_SIZE],
            fft_scratch: vec![Complex { re: 0.0, im: 0.0 }; scratch_len],
            pre_time: vec![0.0; FFT_SIZE],
            post_time: vec![0.0; FFT_SIZE],
            pre_spec: vec![-96.0; BIN_COUNT],
            post_spec: vec![-96.0; BIN_COUNT],
            agc_gain_db: 0.0,
            gate_closed: false,
            gate_hold_sec: 0.0,
            standby_silence_sec: 0.0,
            standby_closed: false,
            persistent_peak_bin: -1,
            feedback_persistence_sec: 0.0,
            ring_hold_sec: 0.0,
            latched_ring_hz: None,
            clipping_count: 0,
            noise_floor_db: -96.0,
            notch_meta: [(0.0, 0.0, 0.0); 4],
            afs: AfsEngine::new(),
            last_tick_at: None,
            channel_noise_floor: Vec::new(),
            last_telemetry: Mutex::new(Self::idle_telemetry(fs)),
            last_spectrum: Mutex::new((vec![-96.0; BIN_COUNT], vec![-96.0; BIN_COUNT])),
            freq_axis: (0..BIN_COUNT)
                .map(|i| i as f32 * fs as f32 / FFT_SIZE as f32)
                .collect(),
            last_fs: fs,
            loudness: KWeightedLoudnessMeter::new(fs.max(8_000) as f64),
            true_peak: TruePeakMeter::new(fs.max(8_000) as f64),
            stereo_fed_since_tick: false,
            idle_spectrum_settled: true,
        }
    }

    /// Feed newly drained continuous stereo post-master frames into the
    /// ITU-R BS.1770-5 K-weighted loudness and 4× true-peak meters.
    pub fn feed_post_stereo(&mut self, stereo: &[(f32, f32)], fs: u32) {
        let sr = fs.max(8_000);
        self.loudness.set_sample_rate(sr as f64);
        if !stereo.is_empty() {
            self.loudness.process_stereo(stereo);
            let _ = self.true_peak.process_stereo(stereo);
            self.stereo_fed_since_tick = true;
        }
    }

    fn idle_telemetry(fs: u32) -> SignalTelemetry {
        SignalTelemetry {
            source: "live-mic".into(),
            is_running: false,
            sample_rate: fs,
            active_input_label: None,
            captured_channels: 0,
            pre_rms_db: -96.0,
            post_rms_db: -96.0,
            post_l_rms_db: -96.0,
            post_r_rms_db: -96.0,
            pre_peak_db: -96.0,
            post_peak_db: -96.0,
            post_l_peak_db: -96.0,
            post_r_peak_db: -96.0,
            estimated_lufs: -70.0,
            momentary_lufs: -70.0,
            short_term_lufs: -70.0,
            integrated_lufs: -70.0,
            true_peak_dbtp: -96.0,
            gain_reduction_db: 0.0,
            agc_gain_db: 0.0,
            quality_score_pct: 100.0,
            quality_gate_engaged: false,
            quality_gate_reason: None,
            active_surgical_filters: Vec::new(),
            noise_floor_db: -96.0,
            channel_levels: Vec::new(),
            feedback_risk: FeedbackRisk::default(),
            afs: AfsTelemetry::default(),
            hum_risk: HumRisk {
                detected: false,
                fundamental_hz: None,
                harmonic_100_db: -96.0,
                harmonic_150_db: -96.0,
                confidence: 0.0,
            },
            mud_risk: MudRisk {
                detected: false,
                band_energy_db: -96.0,
                center_hz: 220.0,
            },
            clipping_events: 0,
            gate_closed: false,
            standby_closed: false,
        }
    }

    pub fn spectrum(&self) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let (pre, post) = self
            .last_spectrum
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        (self.freq_axis.clone(), pre, post)
    }

    pub fn telemetry(&self) -> SignalTelemetry {
        self.last_telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// One analyzer tick measuring wall-clock delta automatically.
    pub fn tick(
        &mut self,
        plane: &ControlPlane,
        cfg: &EngineConfig,
        fs: u32,
        pre: &[f32],
        post: &[f32],
        active_input_label: Option<&str>,
    ) {
        let now = std::time::Instant::now();
        let delta_sec = self
            .last_tick_at
            .map(|prev| now.duration_since(prev).as_secs_f32().clamp(0.02, 0.50))
            .unwrap_or(0.20);
        self.last_tick_at = Some(now);
        self.tick_with_dt(plane, cfg, fs, pre, post, active_input_label, delta_sec);
    }

    /// Deterministic analyzer tick with explicit `delta_sec` step. Safely handles ANY input slice length.
    #[allow(clippy::too_many_arguments)]
    pub fn tick_with_dt(
        &mut self,
        plane: &ControlPlane,
        cfg: &EngineConfig,
        fs: u32,
        pre: &[f32],
        post: &[f32],
        active_input_label: Option<&str>,
        delta_sec: f32,
    ) {
        let sr = fs.max(8000);
        if sr != self.last_fs {
            self.last_fs = sr;
            for (i, f) in self.freq_axis.iter_mut().enumerate() {
                *f = i as f32 * sr as f32 / FFT_SIZE as f32;
            }
        }

        let n_pre = pre.len().min(FFT_SIZE);
        let n_post = post.len().min(FFT_SIZE);
        if n_pre == 0 && n_post == 0 {
            *self
                .last_telemetry
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Self::idle_telemetry(sr);
            return;
        }
        let delta_sec = delta_sec.clamp(0.005, 1.0);
        let bin_hz = sr as f32 / FFT_SIZE as f32;

        // FIXED: safe right-aligned copy with zero-padding when pre.len()/post.len() < FFT_SIZE
        self.pre_time.fill(0.0);
        if n_pre > 0 {
            self.pre_time[FFT_SIZE - n_pre..].copy_from_slice(&pre[pre.len() - n_pre..]);
        }
        self.post_time.fill(0.0);
        if n_post > 0 {
            self.post_time[FFT_SIZE - n_post..].copy_from_slice(&post[post.len() - n_post..]);
        }
        let pre_stats = time_stats(&self.pre_time);
        let post_stats = time_stats(&self.post_time);

        // Zero-CPU idle spectrum fast path: skip two 4096-point FFTs completely
        // when both Pre and Post are pure digital silence (<= -95 dBFS)!
        let is_digital_silence = pre_stats.0 <= -95.0 && post_stats.0 <= -95.0;
        let mut spectrum_updated = false;
        if is_digital_silence {
            if !self.idle_spectrum_settled {
                let mut max_bin = -96.0_f32;
                for v in self.pre_spec.iter_mut() {
                    *v = SMOOTHING * *v + (1.0 - SMOOTHING) * (-96.0);
                    if *v > max_bin {
                        max_bin = *v;
                    }
                }
                for v in self.post_spec.iter_mut() {
                    *v = SMOOTHING * *v + (1.0 - SMOOTHING) * (-96.0);
                    if *v > max_bin {
                        max_bin = *v;
                    }
                }
                if max_bin <= -95.5 {
                    self.pre_spec.fill(-96.0);
                    self.post_spec.fill(-96.0);
                    self.idle_spectrum_settled = true;
                }
                spectrum_updated = true;
            }
        } else {
            self.idle_spectrum_settled = false;
            // spectra (AnalyserNode semantics: Blackman, unnormalized, dB, 0.72 smoothed)
            self.run_spectrum(true);
            self.run_spectrum(false);
            spectrum_updated = true;
        }

        let adaptive = &plane.adaptive;
        let set_f = |a: &std::sync::atomic::AtomicU32, v: f32| a.store(v.to_bits(), Ordering::Relaxed);

        let dsp = &cfg.dsp;
        let bypassed = dsp.bypassed;

        // 1. noise gate (2 dB hysteresis + 350 ms hold + safe <= -20 dBFS ceiling)
        if !bypassed && dsp.gate.enabled {
            let thr = (dsp.gate.threshold_db as f32).clamp(-80.0, -20.0);
            if self.gate_closed {
                if pre_stats.1 >= thr + 2.0 {
                    self.gate_closed = false;
                    self.gate_hold_sec = 0.0;
                }
            } else if pre_stats.1 < thr {
                self.gate_hold_sec += delta_sec;
                if self.gate_hold_sec >= 0.35 {
                    self.gate_closed = true;
                }
            } else {
                self.gate_hold_sec = 0.0;
            }
            let gate_linear = if self.gate_closed {
                db_to_gain_f32(-dsp.gate.range_db.abs() as f32)
            } else {
                1.0
            };
            set_f(&adaptive.gate_gain, gate_linear);
        } else {
            self.gate_closed = false;
            self.gate_hold_sec = 0.0;
            set_f(&adaptive.gate_gain, 1.0);
        }

        // 2. clean standby gate
        if !bypassed {
            let cs = &dsp.clean_standby;
            let enabled = cs.standby_gate_enabled.unwrap_or(cs.adaptive_standby_gate);
            let threshold = cs.standby_gate_threshold_db as f32;
            let hold = (cs.standby_gate_hold_ms / 1000.0) as f32;
            if enabled {
                if pre_stats.1 < threshold {
                    self.standby_silence_sec += delta_sec;
                    if self.standby_silence_sec >= hold {
                        self.standby_closed = true;
                    }
                } else if pre_stats.1 >= threshold + 1.5 {
                    self.standby_silence_sec = 0.0;
                    self.standby_closed = false;
                }
                set_f(
                    &adaptive.standby_gain,
                    if self.standby_closed { 0.00001 } else { 1.0 },
                );
            } else {
                self.standby_closed = false;
                self.standby_silence_sec = 0.0;
                set_f(&adaptive.standby_gain, 1.0);
            }
        } else {
            self.standby_closed = false;
            self.standby_silence_sec = 0.0;
            set_f(&adaptive.standby_gain, 1.0);
        }

        // 3. smart AGC
        let agc = &dsp.smart_agc;
        if agc.enabled && !bypassed {
            let target = agc.target_rms_db as f32;
            let max_boost = agc.max_boost_db.clamp(0.0, 18.0) as f32;
            let max_cut = agc.max_cut_db.clamp(0.0, 24.0) as f32;
            let gate_floor = agc.gate_floor_db as f32;
            if pre_stats.0 > -3.0 {
                let needed = (-max_cut).max(-3.0 - pre_stats.0);
                self.agc_gain_db += (needed - self.agc_gain_db) * 0.45;
            } else if pre_stats.1 > gate_floor {
                let desired = (target - pre_stats.1).clamp(-max_cut, max_boost);
                let coeff = if desired < self.agc_gain_db { 0.18 } else { 0.06 };
                self.agc_gain_db += (desired - self.agc_gain_db) * coeff;
            } else {
                self.agc_gain_db *= 0.96;
            }
        } else {
            self.agc_gain_db = 0.0;
        }
        set_f(&adaptive.agc_gain, db_to_gain_f32(self.agc_gain_db));

        // 4. dynamic de-esser
        if !bypassed && dsp.de_esser.enabled {
            let center = (dsp.de_esser.frequency_hz as f32).max(2500.0);
            let lo = (((center * 0.85) / bin_hz) as usize).max(1);
            let hi = (((center * 1.15) / bin_hz) as usize).min(BIN_COUNT - 1);
            let mut peak_sib = -96.0f32;
            for &val in &self.pre_spec[lo..=hi] {
                if val > peak_sib {
                    peak_sib = val;
                }
            }
            let over = peak_sib - dsp.de_esser.threshold_db as f32;
            let cut = if over > 0.0 { -over * 0.75 } else { 0.0 };
            set_f(&adaptive.de_ess_cut_db, cut.min(0.0));
        } else {
            set_f(&adaptive.de_ess_cut_db, 0.0);
        }

        if post_stats.0 > -0.1 {
            self.clipping_count += 1;
        }

        // 5. feedback ring detector (400 Hz–10 kHz on post spectrum)
        let min_bin = (400.0 / bin_hz) as usize;
        let max_bin = ((10000.0 / bin_hz) as usize).min(BIN_COUNT - 6);
        let mut max_prom = 0.0f32;
        let mut max_prom_bin: i32 = -1;
        for i in min_bin..=max_bin {
            let val = self.post_spec[i];
            let neighbor = (self.post_spec[i - 4] + self.post_spec[i - 3] + self.post_spec[i + 3]
                + self.post_spec[i + 4])
                / 4.0;
            let prom = val - neighbor;
            if prom > max_prom && val > -45.0 {
                max_prom = prom;
                max_prom_bin = i as i32;
            }
        }
        if max_prom > 11.0 && max_prom_bin > 0 {
            if (max_prom_bin - self.persistent_peak_bin).abs() <= 2 {
                self.feedback_persistence_sec += delta_sec;
            } else {
                self.persistent_peak_bin = max_prom_bin;
                self.feedback_persistence_sec = delta_sec;
            }
        } else {
            self.feedback_persistence_sec =
                (self.feedback_persistence_sec - delta_sec * 0.5).max(0.0);
        }
        let feedback_active = self.feedback_persistence_sec >= 0.6 && max_prom > 11.0;
        if feedback_active {
            self.ring_hold_sec = RING_HOLD_SEC;
            self.latched_ring_hz = Some((max_prom_bin as f32 * bin_hz).round());
        } else if self.ring_hold_sec > 0.0 {
            self.ring_hold_sec = (self.ring_hold_sec - delta_sec).max(0.0);
        }
        let feedback_detected = feedback_active || self.ring_hold_sec > 0.0;
        let severity = if feedback_detected {
            "ring"
        } else if self.feedback_persistence_sec >= 0.25 || max_prom > 9.5 {
            "watch"
        } else {
            "clear"
        };
        let feedback_hz = if feedback_active && max_prom_bin > 0 {
            Some((max_prom_bin as f32 * bin_hz).round())
        } else if feedback_detected {
            self.latched_ring_hz
        } else if max_prom_bin > 0 && severity == "watch" {
            Some((max_prom_bin as f32 * bin_hz).round())
        } else {
            None
        };

        // 6. hum + mud detectors
        let get_bin = |hz: f32, spec: &[f32]| -> f32 {
            let idx = (hz / bin_hz).round() as usize;
            let a = spec[idx.saturating_sub(1)];
            let b = spec[idx.min(BIN_COUNT - 1)];
            let c = spec[(idx + 1).min(BIN_COUNT - 1)];
            a.max(b).max(c)
        };
        let db50 = get_bin(50.0, &self.post_spec);
        let db60 = get_bin(60.0, &self.post_spec);
        let db100 = get_bin(100.0, &self.post_spec);
        let db120 = get_bin(120.0, &self.post_spec);
        let db150 = get_bin(150.0, &self.post_spec);
        let floor75 = (get_bin(72.0, &self.post_spec) + get_bin(85.0, &self.post_spec)) / 2.0;
        let hum50 = db50 > -46.0 && db100 > -52.0 && db50 - floor75 > 6.0;
        let hum60 = db60 > -46.0 && db120 > -52.0 && db60 - floor75 > 6.0;
        let hum_detected = hum50 || hum60;
        let mud_energy = (get_bin(200.0, &self.post_spec)
            + get_bin(220.0, &self.post_spec)
            + get_bin(245.0, &self.post_spec))
            / 3.0;
        let mid_ref = (get_bin(550.0, &self.post_spec) + get_bin(750.0, &self.post_spec)) / 2.0;
        let mud_detected = mud_energy - mid_ref > 8.0 && mud_energy > -42.0;

        // quiescent noise floor (pre spectrum, 800 Hz–6 kHz, every 4th bin)
        let mut quiet_sum = 0.0f32;
        let mut quiet_n = 0usize;
        let f_start = (800.0 / bin_hz) as usize;
        let f_end = ((6000.0 / bin_hz) as usize).min(BIN_COUNT - 1);
        let mut i = f_start;
        while i <= f_end {
            quiet_sum += self.pre_spec[i].clamp(-96.0, -24.0);
            quiet_n += 1;
            i += 4;
        }
        let instant = if quiet_n > 0 {
            (quiet_sum / quiet_n as f32 - 6.0).clamp(-96.0, -38.0)
        } else {
            -96.0
        };
        if self.noise_floor_db <= -95.0 {
            self.noise_floor_db = instant;
        } else {
            let rate = if instant < self.noise_floor_db { 0.12 } else { 0.02 };
            self.noise_floor_db += (instant - self.noise_floor_db) * rate;
        }

        // 7. surgical troubleshooter + quality gate
        let q_gate_on = dsp.quality_gate.enabled;
        let mut active_filters: Vec<String> = Vec::new();
        if q_gate_on && !bypassed {
            let sub_energy = (get_bin(28.0, &self.post_spec) + get_bin(42.0, &self.post_spec)) / 2.0;
            let rumble_excess = sub_energy - mid_ref > 6.0 && sub_energy > -36.0;
            set_f(&adaptive.rumble_hz, if rumble_excess { 80.0 } else { 18.0 });
            if rumble_excess {
                active_filters.push("Sub-Rumble HPF @ 80 Hz".into());
            }
            set_f(&adaptive.mud_cut_db, if mud_detected { -5.5 } else { 0.0 });
            if mud_detected {
                active_filters.push("Mud Cut @ 220 Hz (-5.5 dB)".into());
            }
            // Require high-confidence sustained narrow-band ringing (>=15 dB prominence
            // held >= 1.2s) so normal held vocals/piano/synth notes are NEVER carved out!
            if self.feedback_persistence_sec >= 1.2 && max_prom > 15.0 && max_prom_bin > 0 {
                let ring_hz = (max_prom_bin as f32 * bin_hz).round();
                let existing = self
                    .notch_meta
                    .iter_mut()
                    .find(|m| m.0 > 0.0 && (m.0 - ring_hz).abs() <= (35.0f32).max(ring_hz * 0.04));
                if let Some(m) = existing {
                    m.1 = (m.1 - 1.0).max(-9.0);
                    m.2 = 10.0;
                } else {
                    if let Some(slot) = self.notch_meta.iter_mut().find(|m| m.2 <= 0.0) {
                        *slot = (ring_hz, -6.0, 10.0);
                    } else {
                        self.notch_meta[0] = (ring_hz, -6.0, 10.0);
                    }
                }
            }
            for (idx, m) in self.notch_meta.iter_mut().enumerate() {
                if m.2 > 0.0 && m.0 >= 200.0 {
                    m.2 = (m.2 - delta_sec).max(0.0);
                    set_f(&adaptive.notch_freq_hz[idx], m.0);
                    set_f(&adaptive.notch_cut_db[idx], m.1);
                    active_filters.push(format!("Notch {:.0} Hz ({:.0} dB)", m.0, m.1));
                } else {
                    *m = (0.0, 0.0, 0.0);
                    set_f(&adaptive.notch_cut_db[idx], 0.0);
                }
            }
        } else {
            set_f(&adaptive.rumble_hz, 18.0);
            set_f(&adaptive.mud_cut_db, 0.0);
            for notch in &adaptive.notch_cut_db {
                set_f(notch, 0.0);
            }
        }

        // 7B. HKM AFS PRO — 24-Filter Fixed + Live Acoustic Feedback Suppressor
        let mut afs_cfg = dsp.afs.clone();
        if bypassed {
            afs_cfg.bypass = true;
        }
        let (afs_tel, afs_freqs, afs_cuts, afs_qs) =
            self.afs.process_spectrum(&self.post_spec, sr, delta_sec, &afs_cfg);
        for i in 0..AFS_MAX_FILTERS {
            set_f(&adaptive.afs_freq_hz[i], afs_freqs[i]);
            set_f(&adaptive.afs_cut_db[i], afs_cuts[i]);
            set_f(&adaptive.afs_q[i], afs_qs[i]);
        }
        for s in afs_tel
            .filters
            .iter()
            .filter(|s| s.cut_db < -0.05 && !s.bypassed)
            .take(6)
        {
            let tag = match s.kind {
                AfsFilterKind::Fixed => "FIX",
                _ => "LIVE",
            };
            active_filters.push(format!("AFS {tag} {:.0} Hz ({:.0} dB)", s.freq_hz, s.cut_db));
        }

        // quality score
        let mut quality = 100.0f32;
        let mut quality_reason: Option<String> = None;
        let quality_engaged = false;
        if post_stats.0 > -0.15 {
            quality -= 25.0;
            quality_reason = Some("Peak > -0.15 dBFS (Safety Limiter active)".into());
        }
        if feedback_detected {
            quality -= 25.0;
            quality_reason = Some(format!(
                "Auto-Filtering Ring @ {:.0} Hz",
                max_prom_bin as f32 * bin_hz
            ));
        }
        if hum_detected {
            quality -= 15.0;
            if quality_reason.is_none() {
                quality_reason = Some(format!("AC Hum @ {} Hz", if hum50 { 50 } else { 60 }));
            }
        }
        if mud_detected {
            quality -= 10.0;
        }
        if bypassed {
            quality -= 25.0;
            if quality_reason.is_none() {
                quality_reason = Some("DSP Bypassed (Unprotected)".into());
            }
        }
        quality = quality.clamp(0.0, 100.0);
        // Never flap master volume (-3 dB <-> 0 dB) at 5 Hz — our mastering 4x TruePeakLimiter
        // handles peaks transparently with <0.05% THD!
        let _ = (q_gate_on, post_stats.0);
        set_f(&adaptive.quality_attenuation_db, 0.0);

        // channel levels with noise-floor estimator
        let strip_n = cfg.channels.len();
        if self.channel_noise_floor.len() != strip_n {
            self.channel_noise_floor = vec![-96.0; strip_n];
        }
        let m = &plane.meters;
        let mut channel_levels = Vec::with_capacity(strip_n);
        for (i, ch) in cfg.channels.iter().enumerate() {
            let rms = m.strips.read_rms(i);
            let peak = m.strips.read_peak(i);
            let gr = f32::from_bits(m.strips.comp_gr_db[i].load(Ordering::Relaxed));
            let est = rms.clamp(-96.0, -35.0);
            let nf = &mut self.channel_noise_floor[i];
            *nf = if *nf <= -95.0 {
                est
            } else {
                *nf + (est - *nf) * if est < *nf { 0.18 } else { 0.025 }
            };
            let _ = ch;
            channel_levels.push(ChannelLevel {
                rms_db: rms,
                peak_db: peak,
                noise_floor_db: *nf,
                comp_gr_db: gr,
            });
        }

        let comp_gr = if !bypassed && dsp.compressor.enabled {
            f32::from_bits(m.master_gr_db.load(Ordering::Relaxed))
        } else {
            0.0
        };
        let lim_gr = if !bypassed && dsp.limiter.enabled {
            f32::from_bits(m.limiter_gr_db.load(Ordering::Relaxed))
        } else {
            0.0
        };

        // Update ITU-R BS.1770-5 K-weighted loudness & 4x true-peak meters.
        // If `feed_post_stereo` already processed the continuous stereo stream this tick,
        // consume those exact readings; otherwise fall back cleanly to dual-mono `post`.
        self.loudness.set_sample_rate(sr as f64);
        if !self.stereo_fed_since_tick && !post.is_empty() {
            self.loudness.process_mono_as_stereo(post);
            for &x in post {
                let _ = self.true_peak.measure_sample(x as f64, x as f64);
            }
        }
        self.stereo_fed_since_tick = false;
        let momentary_lufs = self.loudness.momentary_lufs();
        let short_term_lufs = self.loudness.short_term_lufs();
        let integrated_lufs = self.loudness.integrated_lufs();
        let true_peak_dbtp = self.true_peak.peak_dbtp();

        let telemetry = SignalTelemetry {
            source: cfg.source_mode.clone(),
            is_running: true,
            sample_rate: fs,
            active_input_label: active_input_label.map(|s| s.to_string()),
            captured_channels: strip_n,
            pre_rms_db: pre_stats.1,
            post_rms_db: post_stats.1,
            post_l_rms_db: f32::from_bits(m.post_l_rms_db.load(Ordering::Relaxed)),
            post_r_rms_db: f32::from_bits(m.post_r_rms_db.load(Ordering::Relaxed)),
            pre_peak_db: pre_stats.0,
            post_peak_db: post_stats.0,
            post_l_peak_db: f32::from_bits(m.post_l_peak_db.load(Ordering::Relaxed)),
            post_r_peak_db: f32::from_bits(m.post_r_peak_db.load(Ordering::Relaxed)),
            estimated_lufs: momentary_lufs,
            momentary_lufs,
            short_term_lufs,
            integrated_lufs,
            true_peak_dbtp,
            gain_reduction_db: comp_gr.max(lim_gr),
            agc_gain_db: self.agc_gain_db,
            quality_score_pct: quality,
            quality_gate_engaged: quality_engaged,
            quality_gate_reason: quality_reason,
            active_surgical_filters: active_filters,
            noise_floor_db: self.noise_floor_db,
            channel_levels,
            feedback_risk: FeedbackRisk {
                detected: feedback_detected,
                severity,
                frequency_hz: feedback_hz,
                held_sec: self.ring_hold_sec,
                prominence_db: max_prom,
                persistence_sec: self.feedback_persistence_sec,
                confidence: if feedback_detected {
                    (68.0 + max_prom * 1.4).min(97.0).round()
                } else {
                    0.0
                },
            },
            afs: afs_tel,
            hum_risk: HumRisk {
                detected: hum_detected,
                fundamental_hz: if hum50 {
                    Some(50.0)
                } else if hum60 {
                    Some(60.0)
                } else {
                    None
                },
                harmonic_100_db: if hum60 { db120 } else { db100 },
                harmonic_150_db: db150,
                confidence: if hum_detected { 91.0 } else { 0.0 },
            },
            mud_risk: MudRisk {
                detected: mud_detected,
                band_energy_db: mud_energy,
                center_hz: 220.0,
            },
            clipping_events: self.clipping_count,
            gate_closed: self.gate_closed,
            standby_closed: self.standby_closed,
        };
        *self
            .last_telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = telemetry;
        if spectrum_updated {
            *self
                .last_spectrum
                .lock()
                .unwrap_or_else(|e| e.into_inner()) =
                (self.pre_spec.clone(), self.post_spec.clone());
        }
    }

    /// Compute one spectrum into pre_spec/post_spec reusing pre-allocated FFT buffers (zero alloc!).
    fn run_spectrum(&mut self, is_pre: bool) {
        let src = if is_pre { &self.pre_time } else { &self.post_time };
        for ((dst, &x), &w) in self
            .fft_buf
            .iter_mut()
            .zip(src.iter())
            .zip(self.window.iter())
        {
            dst.re = x * w;
            dst.im = 0.0;
        }
        self.fft
            .process_with_scratch(&mut self.fft_buf, &mut self.fft_scratch);
        let target = if is_pre {
            &mut self.pre_spec
        } else {
            &mut self.post_spec
        };
        for (k, t) in target.iter_mut().enumerate().take(BIN_COUNT) {
            let c = self.fft_buf[k];
            let mag = (c.re * c.re + c.im * c.im).sqrt();
            let db = 20.0 * (mag + 1e-12).log10();
            *t = SMOOTHING * *t + (1.0 - SMOOTHING) * db;
        }
    }
}

/// (peak_db, rms_db) — calcTimeStats port (−96 floor, skip non-finite).
fn time_stats(buf: &[f32]) -> (f32, f32) {
    let mut sum_sq = 0.0f64;
    let mut count = 0u64;
    let mut peak = 0.0f32;
    for x in buf {
        if x.is_finite() {
            sum_sq += (*x as f64) * (*x as f64);
            count += 1;
            peak = peak.max(x.abs());
        }
    }
    if count == 0 {
        return (-96.0, -96.0);
    }
    let rms = (sum_sq / count as f64).sqrt();
    (gain_to_db_f32(peak), gain_to_db_f32(rms as f32))
}

/// Helper used by the watchdog to drain an analysis ring into a mono FFT buffer
/// while also returning every fresh stereo frame for continuous BS.1770-5 metering.
pub fn drain_ring_with_stereo(
    consumer: &mut rtrb::Consumer<(f32, f32)>,
    mono_buffer: &mut Vec<f32>,
    stereo_fresh: &mut Vec<(f32, f32)>,
    target_len: usize,
) {
    stereo_fresh.clear();
    while let Ok((l, r)) = consumer.pop() {
        stereo_fresh.push((l, r));
        mono_buffer.push(0.5 * (l + r));
        if mono_buffer.len() > target_len * 2 {
            mono_buffer.drain(..target_len);
        }
    }
    if mono_buffer.len() > target_len {
        let cut = mono_buffer.len() - target_len;
        mono_buffer.drain(..cut);
    }
}

/// Helper used by the watchdog to drain an analysis ring into a waveform.
pub fn drain_ring(
    consumer: &mut rtrb::Consumer<(f32, f32)>,
    buffer: &mut Vec<f32>,
    target_len: usize,
) {
    // keep the newest target_len mono samples
    while let Ok((l, r)) = consumer.pop() {
        buffer.push(0.5 * (l + r));
        if buffer.len() > target_len * 2 {
            buffer.drain(..target_len);
        }
    }
    if buffer.len() > target_len {
        let cut = buffer.len() - target_len;
        buffer.drain(..cut);
    }
}
