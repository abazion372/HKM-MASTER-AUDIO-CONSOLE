//! Native telemetry analyzer & adaptive protection controller — the Rust
//! port of `telemetryAnalyzer.ts`, running on the watchdog thread at ~5 Hz.
//!
//! Reads pre/post master waveforms from SPSC rings (fed by the render
//! thread), computes Blackman-windowed 4096-point spectra with 0.72 smoothing
//! (AnalyserNode semantics, unnormalized dB scale so all detection thresholds
//! transfer 1:1), and drives: noise gate, standby gate, Smart AGC, dynamic
//! de-esser, sub-rumble HPF, mud cut, surgical feedback notches and the
//! output quality normalizer. Publishes the same `SignalTelemetry` JSON the
//! webview always consumed.

use super::control::{ControlPlane, ANALYSIS_FRAMES};
use super::dsp::{db_to_gain_f32, gain_to_db_f32};
use super::params::EngineConfig;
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
    pub gain_reduction_db: f32,
    pub agc_gain_db: f32,
    pub quality_score_pct: f32,
    pub quality_gate_engaged: bool,
    pub quality_gate_reason: Option<String>,
    pub active_surgical_filters: Vec<String>,
    pub noise_floor_db: f32,
    pub channel_levels: Vec<ChannelLevel>,
    pub feedback_risk: FeedbackRisk,
    pub hum_risk: HumRisk,
    pub mud_risk: MudRisk,
    pub clipping_events: u64,
}

pub struct Analyzer {
    window: Vec<f32>,
    fft: Arc<dyn rustfft::Fft<f32>>,
    pre_time: Vec<f32>,
    post_time: Vec<f32>,
    pre_spec: Vec<f32>,
    post_spec: Vec<f32>,
    // state
    agc_gain_db: f32,
    gate_closed: bool,
    standby_silence_sec: f32,
    standby_closed: bool,
    persistent_peak_bin: i32,
    feedback_persistence_sec: f32,
    ring_hold_sec: f32,
    latched_ring_hz: Option<f32>,
    clipping_count: u64,
    noise_floor_db: f32,
    notch_meta: [(f32, f32, f32); 4], // (freq, cut_db, hold_sec)
    channel_noise_floor: Vec<f32>,
    last_telemetry: Mutex<SignalTelemetry>,
    last_spectrum: Mutex<(Vec<f32>, Vec<f32>)>, // (preDb, postDb)
    freq_axis: Vec<f32>,
}

impl Analyzer {
    pub fn new(fs: u32) -> Self {
        let mut planner = rustfft::FftPlanner::new();
        Analyzer {
            window: blackman_window(FFT_SIZE),
            fft: planner.plan_fft_forward(FFT_SIZE),
            pre_time: vec![0.0; FFT_SIZE],
            post_time: vec![0.0; FFT_SIZE],
            pre_spec: vec![-96.0; BIN_COUNT],
            post_spec: vec![-96.0; BIN_COUNT],
            agc_gain_db: 0.0,
            gate_closed: false,
            standby_silence_sec: 0.0,
            standby_closed: false,
            persistent_peak_bin: -1,
            feedback_persistence_sec: 0.0,
            ring_hold_sec: 0.0,
            latched_ring_hz: None,
            clipping_count: 0,
            noise_floor_db: -96.0,
            notch_meta: [(0.0, 0.0, 0.0); 4],
            channel_noise_floor: Vec::new(),
            last_telemetry: Mutex::new(Self::idle_telemetry(fs)),
            last_spectrum: Mutex::new((vec![-96.0; BIN_COUNT], vec![-96.0; BIN_COUNT])),
            freq_axis: (0..BIN_COUNT)
                .map(|i| i as f32 * fs as f32 / FFT_SIZE as f32)
                .collect(),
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
            gain_reduction_db: 0.0,
            agc_gain_db: 0.0,
            quality_score_pct: 100.0,
            quality_gate_engaged: false,
            quality_gate_reason: None,
            active_surgical_filters: Vec::new(),
            noise_floor_db: -96.0,
            channel_levels: Vec::new(),
            feedback_risk: FeedbackRisk::default(),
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
        }
    }

    pub fn spectrum(&self) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
        let (pre, post) = self.last_spectrum.lock().unwrap().clone();
        (self.freq_axis.clone(), pre, post)
    }

    pub fn telemetry(&self) -> SignalTelemetry {
        self.last_telemetry.lock().unwrap().clone()
    }

    /// One analyzer tick. `pre`/`post` are the latest analysis waveforms
    /// (mono downmixes, FFT_SIZE frames, oldest→newest).
    pub fn tick(
        &mut self,
        plane: &ControlPlane,
        cfg: &EngineConfig,
        fs: u32,
        pre: &[f32],
        post: &[f32],
        active_input_label: Option<&str>,
    ) {
        let n = pre.len().min(FFT_SIZE);
        if n == 0 {
            *self.last_telemetry.lock().unwrap() = Self::idle_telemetry(fs);
            return;
        }
        let delta_sec = 0.2f32; // fixed cadence of the watchdog loop
        let bin_hz = fs as f32 / FFT_SIZE as f32;

        self.pre_time.copy_from_slice(&pre[FFT_SIZE - n..]);
        self.post_time.copy_from_slice(&post[FFT_SIZE - n..]);
        let pre_stats = time_stats(&self.pre_time);
        let post_stats = time_stats(&self.post_time);

        // spectra (AnalyserNode semantics: Blackman, unnormalized, dB, 0.72 smoothed)
        self.run_spectrum(true);
        self.run_spectrum(false);

        let adaptive = &plane.adaptive;
        let set_f = |a: &std::sync::atomic::AtomicU32, v: f32| a.store(v.to_bits(), Ordering::Relaxed);

        let dsp = &cfg.dsp;
        let bypassed = dsp.bypassed;

        // 1. noise gate (2 dB hysteresis)
        if !bypassed && dsp.gate.enabled {
            if self.gate_closed {
                if pre_stats.1 >= dsp.gate.threshold_db as f32 + 2.0 {
                    self.gate_closed = false;
                }
            } else if pre_stats.1 < dsp.gate.threshold_db as f32 {
                self.gate_closed = true;
            }
            let gate_linear = if self.gate_closed {
                db_to_gain_f32(-dsp.gate.range_db.abs() as f32)
            } else {
                1.0
            };
            set_f(&adaptive.gate_gain, gate_linear);
        } else {
            self.gate_closed = false;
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
            for b in lo..=hi {
                if self.pre_spec[b] > peak_sib {
                    peak_sib = self.pre_spec[b];
                }
            }
            let over = peak_sib - dsp.de_esser.threshold_db as f32;
            let cut = if over > 0.0 { -over * 0.75 } else { 0.0 };
            set_f(&adaptive.de_ess_cut_db, cut.min(0.0));
        } else {
            set_f(&adaptive.de_ess_cut_db, 0.0);
        }

        if post_stats.0 > -0.2 {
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
            if self.feedback_persistence_sec >= 0.2 && max_prom > 9.5 && max_prom_bin > 0 {
                let ring_hz = (max_prom_bin as f32 * bin_hz).round();
                let existing = self
                    .notch_meta
                    .iter_mut()
                    .find(|m| m.0 > 0.0 && (m.0 - ring_hz).abs() <= (35.0f32).max(ring_hz * 0.04));
                if let Some(m) = existing {
                    m.1 = (m.1 - 1.5).max(-14.0);
                    m.2 = 12.0;
                } else {
                    if let Some(slot) = self.notch_meta.iter_mut().find(|m| m.2 <= 0.0) {
                        *slot = (ring_hz, -9.0, 12.0);
                    } else {
                        self.notch_meta[0] = (ring_hz, -9.0, 12.0);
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
            for idx in 0..4 {
                set_f(&adaptive.notch_cut_db[idx], 0.0);
            }
        }

        // quality score
        let mut quality = 100.0f32;
        let mut quality_reason: Option<String> = None;
        let mut quality_engaged = false;
        if post_stats.0 > -0.3 {
            quality -= 25.0;
            quality_reason = Some("Peak > -0.3 dBFS (Safety Limiter + Normalize active)".into());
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
        if q_gate_on && !bypassed && post_stats.0 > -0.15 {
            quality_engaged = true;
            set_f(&adaptive.quality_attenuation_db, -3.0);
        } else {
            set_f(&adaptive.quality_attenuation_db, 0.0);
        }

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
            estimated_lufs: (post_stats.1 - 0.6).max(-70.0),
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
        };
        *self.last_telemetry.lock().unwrap() = telemetry;
        *self.last_spectrum.lock().unwrap() = (self.pre_spec.clone(), self.post_spec.clone());
    }

    /// Compute one spectrum into pre_spec/post_spec. `is_pre` selects target.
    fn run_spectrum(&mut self, is_pre: bool) {
        let src = if is_pre { &self.pre_time } else { &self.post_time };
        let mut buf: Vec<Complex<f32>> = src
            .iter()
            .zip(self.window.iter())
            .map(|(x, w)| Complex {
                re: x * w,
                im: 0.0,
            })
            .collect();
        let mut planner_scratch = vec![Complex { re: 0.0, im: 0.0 }; self.fft.get_inplace_scratch_len()];
        self.fft
            .process_with_scratch(&mut buf, &mut planner_scratch);
        let target = if is_pre { &mut self.pre_spec } else { &mut self.post_spec };
        for (k, t) in target.iter_mut().enumerate().take(BIN_COUNT) {
            let mag = (buf[k].re * buf[k].re + buf[k].im * buf[k].im).sqrt();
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
