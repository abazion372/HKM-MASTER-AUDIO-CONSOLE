//! Background Telemetry, 4096-Point Real-Time FFT Spectrum (`realfft`), and
//! High-Confidence Spectral Diagnostics (Feedback Ringing, 50/60 Hz Mains Hum,
//! and 220 Hz Low-Mid Mud Analysis).
//!
//! Runs strictly on a low-priority background thread — NEVER on the real-time
//! audio callback thread — draining lock-free `rtrb` queues of `MeterFrame` and
//! `FftSamplePair` and publishing immutable snapshots for the React console UI.

use std::f32::consts::PI;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::sync::atomic::Ordering;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use realfft::RealFftPlanner;

use super::core::{FftSamplePair, MeterFrame, RealtimeCounters};
use super::params::{
    NativeChannelMeter, NativeFeedbackRisk, NativeHumRisk, NativeMudRisk, NativeTelemetrySnapshot,
    NativeZoneMeter,
};

pub const FFT_SIZE: usize = 4096;
pub const FFT_BINS: usize = FFT_SIZE / 2; // 2048 bins (matches UI RTA canvas)

#[derive(Clone, Debug, Default)]
struct SpectralDiagnostics {
    feedback: NativeFeedbackRisk,
    hum: NativeHumRisk,
    mud: NativeMudRisk,
}

pub struct TelemetrySharedState {
    pub latest_meter: RwLock<Option<MeterFrame>>,
    pub pre_spectrum_db: RwLock<Vec<f32>>,
    pub post_spectrum_db: RwLock<Vec<f32>>,
    pub noise_floor_db: RwLock<f64>,
    diagnostics: RwLock<SpectralDiagnostics>,
}

impl TelemetrySharedState {
    pub fn new() -> Self {
        Self {
            latest_meter: RwLock::new(None),
            pre_spectrum_db: RwLock::new(vec![-96.0_f32; FFT_BINS]),
            post_spectrum_db: RwLock::new(vec![-96.0_f32; FFT_BINS]),
            noise_floor_db: RwLock::new(-96.0),
            diagnostics: RwLock::new(SpectralDiagnostics::default()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn snapshot(
        &self,
        running: bool,
        sample_rate: u32,
        backend: &str,
        exclusive_mode: bool,
        round_trip_latency_ms: f64,
        active_input_label: &str,
        counters: &RealtimeCounters,
        include_spectrum: bool,
    ) -> NativeTelemetrySnapshot {
        let meter = self.latest_meter.read().ok().and_then(|g| g.clone());
        let noise_floor_db = self.noise_floor_db.read().map(|g| *g).unwrap_or(-96.0);
        let diag = self
            .diagnostics
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();

        let (spectrum_pre_db, spectrum_post_db) = if include_spectrum {
            (
                self.pre_spectrum_db.read().ok().map(|v| v.clone()),
                self.post_spectrum_db.read().ok().map(|v| v.clone()),
            )
        } else {
            (None, None)
        };

        let xruns = counters.xruns.load(Ordering::Relaxed);
        let bypassed = counters.bypassed.load(Ordering::Relaxed);

        if let Some(m) = meter {
            NativeTelemetrySnapshot {
                running,
                sample_rate,
                backend: backend.to_string(),
                exclusive_mode,
                bypassed: m.bypassed,
                round_trip_latency_ms,
                xruns,
                active_input_label: active_input_label.to_string(),
                captured_channels: m.captured_channels,
                pre_rms_db: m.pre_rms_db,
                post_rms_db: m.post_rms_db,
                post_l_rms_db: m.post_l_rms_db,
                post_r_rms_db: m.post_r_rms_db,
                pre_peak_db: m.pre_peak_db,
                post_peak_db: m.post_peak_db,
                post_l_peak_db: m.post_l_peak_db,
                post_r_peak_db: m.post_r_peak_db,
                true_peak_db: m.true_peak_db,
                estimated_lufs: m.estimated_lufs,
                gain_reduction_db: m.gain_reduction_db,
                noise_floor_db,
                clipping_events: m.clipping_events,
                feedback_risk: diag.feedback,
                hum_risk: diag.hum,
                mud_risk: diag.mud,
                channels: m.channels,
                zones: m.zones,
                spectrum_pre_db,
                spectrum_post_db,
            }
        } else {
            NativeTelemetrySnapshot {
                running,
                sample_rate,
                backend: backend.to_string(),
                exclusive_mode,
                bypassed,
                round_trip_latency_ms,
                xruns,
                active_input_label: active_input_label.to_string(),
                captured_channels: 0,
                pre_rms_db: -96.0,
                post_rms_db: -96.0,
                post_l_rms_db: -96.0,
                post_r_rms_db: -96.0,
                pre_peak_db: -96.0,
                post_peak_db: -96.0,
                post_l_peak_db: -96.0,
                post_r_peak_db: -96.0,
                true_peak_db: -96.0,
                estimated_lufs: -70.0,
                gain_reduction_db: 0.0,
                noise_floor_db: -96.0,
                clipping_events: 0,
                feedback_risk: NativeFeedbackRisk::default(),
                hum_risk: NativeHumRisk::default(),
                mud_risk: NativeMudRisk::default(),
                channels: Vec::<NativeChannelMeter>::new(),
                zones: Vec::<NativeZoneMeter>::new(),
                spectrum_pre_db,
                spectrum_post_db,
            }
        }
    }
}

/// High-confidence narrow-band feedback, 50/60 Hz mains hum, and 220 Hz mud analyzer.
/// Designed to NEVER false-trigger on sustained worship chords or pads (requires sharp
/// single-bin prominence >= 15 dB above local shoulders + >= 1.5s continuous lock).
struct SpectralAnalyzerState {
    tracked_bin: Option<usize>,
    tracked_sec: f64,
    latched_hz: Option<f64>,
    latched_prom_db: f64,
    hold_sec: f64,
    last_eval: Instant,
}

impl SpectralAnalyzerState {
    fn new() -> Self {
        Self {
            tracked_bin: None,
            tracked_sec: 0.0,
            latched_hz: None,
            latched_prom_db: 0.0,
            hold_sec: 0.0,
            last_eval: Instant::now(),
        }
    }

    fn analyze(&mut self, post_db: &[f32], sample_rate: f64) -> SpectralDiagnostics {
        let now = Instant::now();
        let dt = now.duration_since(self.last_eval).as_secs_f64().clamp(0.01, 0.5);
        self.last_eval = now;

        let bin_hz = sample_rate / (FFT_SIZE as f64);

        // 1. 220 Hz Low-Mid Mud Energy (180..320 Hz average vs 500..2000 Hz reference)
        let mud_lo = ((180.0 / bin_hz).round() as usize).clamp(2, FFT_BINS - 1);
        let mud_hi = ((320.0 / bin_hz).round() as usize).clamp(mud_lo + 1, FFT_BINS - 1);
        let ref_lo = ((500.0 / bin_hz).round() as usize).clamp(2, FFT_BINS - 1);
        let ref_hi = ((2000.0 / bin_hz).round() as usize).clamp(ref_lo + 1, FFT_BINS - 1);

        let mud_avg = avg_slice_db(&post_db[mud_lo..=mud_hi]);
        let ref_avg = avg_slice_db(&post_db[ref_lo..=ref_hi]);
        let mud_detected = mud_avg > -32.0 && (mud_avg - ref_avg) > 7.5;
        let mud = NativeMudRisk {
            detected: mud_detected,
            band_energy_db: mud_avg,
            center_hz: 220,
        };

        // 2. 50 Hz / 60 Hz Mains Hum Risk (checks fundamental + 2nd & 3rd harmonics vs neighbors)
        let eval_hum = |fund: f64| -> (f64, f64, f64, f64) {
            let b1 = (fund / bin_hz).round() as usize;
            let b2 = ((fund * 2.0) / bin_hz).round() as usize;
            let b3 = ((fund * 3.0) / bin_hz).round() as usize;
            let p1 = peak_around(post_db, b1);
            let p2 = peak_around(post_db, b2);
            let p3 = peak_around(post_db, b3);
            let n1 = shoulder_avg(post_db, b1, 3, 6);
            let n2 = shoulder_avg(post_db, b2, 3, 6);
            let prom = (p1 - n1).min(p2 - n2);
            (p1, p2, p3, prom)
        };
        let (h50_1, h50_2, h50_3, prom50) = eval_hum(50.0);
        let (h60_1, h60_2, h60_3, prom60) = eval_hum(60.0);
        let hum = if prom50 >= prom60 && prom50 > 12.0 && h50_1 > -52.0 && h50_2 > -58.0 {
            NativeHumRisk {
                detected: true,
                fundamental_hz: Some(50),
                harmonic100_db: h50_2,
                harmonic150_db: h50_3,
                confidence: ((prom50 - 8.0) * 5.0).clamp(55.0, 98.0),
            }
        } else if prom60 > 12.0 && h60_1 > -52.0 && h60_2 > -58.0 {
            NativeHumRisk {
                detected: true,
                fundamental_hz: Some(60),
                harmonic100_db: h60_2,
                harmonic150_db: h60_3,
                confidence: ((prom60 - 8.0) * 5.0).clamp(55.0, 98.0),
            }
        } else {
            NativeHumRisk {
                detected: false,
                fundamental_hz: None,
                harmonic100_db: h50_2.max(h60_2),
                harmonic150_db: h50_3.max(h60_3),
                confidence: 0.0,
            }
        };

        // 3. Sustained Narrow-Band Feedback Ringing (250 Hz .. 8500 Hz)
        // Strict narrow-band criterion: peak > -30 dB AND prominence >= 15.0 dB over
        // ±4..12 neighbor bins, sustained on the same bin (±1) for >= 1.5s.
        let fb_lo = ((250.0 / bin_hz).round() as usize).clamp(14, FFT_BINS - 16);
        let fb_hi = ((8500.0 / bin_hz).round() as usize).clamp(fb_lo + 1, FFT_BINS - 16);
        let mut best_bin: Option<usize> = None;
        let mut best_prom = 0.0_f64;

        for b in fb_lo..=fb_hi {
            let val = post_db[b] as f64;
            if val < -30.0 {
                continue;
            }
            // Must be a true local maximum
            if post_db[b] < post_db[b - 1] || post_db[b] < post_db[b + 1] {
                continue;
            }
            let local_bg = shoulder_avg(post_db, b, 4, 12);
            let prom = val - local_bg;
            if prom > best_prom {
                best_prom = prom;
                best_bin = Some(b);
            }
        }

        if let Some(b) = best_bin.filter(|_| best_prom >= 15.0) {
            let same_bin = self
                .tracked_bin
                .map(|prev| prev.abs_diff(b) <= 1)
                .unwrap_or(false);
            if same_bin {
                self.tracked_sec += dt;
            } else {
                self.tracked_bin = Some(b);
                self.tracked_sec = dt;
            }
            if self.tracked_sec >= 1.5 {
                self.latched_hz = Some((b as f64 * bin_hz).round());
                self.latched_prom_db = best_prom;
                self.hold_sec = 6.0;
            }
        } else {
            self.tracked_sec = (self.tracked_sec - dt * 2.0).max(0.0);
            if self.tracked_sec <= 0.0 {
                self.tracked_bin = None;
            }
            if self.hold_sec > 0.0 {
                self.hold_sec = (self.hold_sec - dt).max(0.0);
                if self.hold_sec <= 0.0 {
                    self.latched_hz = None;
                    self.latched_prom_db = 0.0;
                }
            }
        }

        let feedback = if let Some(hz) = self.latched_hz {
            NativeFeedbackRisk {
                detected: true,
                severity: if self.latched_prom_db >= 19.0 {
                    "ring".to_string()
                } else {
                    "watch".to_string()
                },
                frequency_hz: Some(hz),
                held_sec: self.hold_sec,
                prominence_db: self.latched_prom_db,
                persistence_sec: self.tracked_sec.max(1.5),
                confidence: ((self.latched_prom_db - 10.0) * 6.0).clamp(70.0, 99.0),
            }
        } else {
            NativeFeedbackRisk::default()
        };

        SpectralDiagnostics { feedback, hum, mud }
    }
}

fn avg_slice_db(s: &[f32]) -> f64 {
    if s.is_empty() {
        return -96.0;
    }
    let sum: f64 = s.iter().map(|&v| v as f64).sum();
    (sum / s.len() as f64).clamp(-96.0, 0.0)
}

fn peak_around(bins: &[f32], center: usize) -> f64 {
    if center == 0 || center + 1 >= bins.len() {
        return -96.0;
    }
    bins[center - 1]
        .max(bins[center])
        .max(bins[center + 1]) as f64
}

fn shoulder_avg(bins: &[f32], center: usize, inner: usize, outer: usize) -> f64 {
    let mut sum = 0.0_f64;
    let mut cnt = 0usize;
    let lo_start = center.saturating_sub(outer);
    let lo_end = center.saturating_sub(inner);
    for b in lo_start..=lo_end {
        if b < bins.len() {
            sum += bins[b] as f64;
            cnt += 1;
        }
    }
    let hi_start = (center + inner).min(bins.len().saturating_sub(1));
    let hi_end = (center + outer).min(bins.len().saturating_sub(1));
    for &bin in bins.iter().take(hi_end + 1).skip(hi_start) {
        sum += bin as f64;
        cnt += 1;
    }
    if cnt == 0 {
        -96.0
    } else {
        sum / cnt as f64
    }
}

/// Spawns the low-priority FFT + meter + spectral diagnostics aggregator thread.
/// Uses a `Condvar` wakeup (`80 ms` idle cadence, `<1 ms` instant shutdown) and
/// skips both 4096-point FFTs completely during settled digital silence!
pub fn spawn_telemetry_worker(
    stop: Arc<(Mutex<bool>, Condvar)>,
    target_rate: Arc<AtomicU32>,
    shared: Arc<TelemetrySharedState>,
    mut meter_rx: rtrb::Consumer<MeterFrame>,
    mut fft_rx: rtrb::Consumer<FftSamplePair>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("hkm-telemetry-fft".to_string())
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let mut planner = RealFftPlanner::<f32>::new();
                let r2c = planner.plan_fft_forward(FFT_SIZE);
                let mut scratch = r2c.make_scratch_vec();
                let mut in_pre = vec![0.0_f32; FFT_SIZE];
                let mut in_post = vec![0.0_f32; FFT_SIZE];
                let mut out_pre = r2c.make_output_vec();
                let mut out_post = r2c.make_output_vec();

                // Precompute Hann window + normalization scale (2 / sum(win))
                let mut window = vec![0.0_f32; FFT_SIZE];
                let mut win_sum = 0.0_f32;
                for (i, w) in window.iter_mut().enumerate() {
                    let v = 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE as f32 - 1.0)).cos());
                    *w = v;
                    win_sum += v;
                }
                let mag_norm = 2.0 / win_sum.max(1.0);

                let mut ring_pre = vec![0.0_f32; FFT_SIZE];
                let mut ring_post = vec![0.0_f32; FFT_SIZE];
                let mut ring_pos = 0usize;
                let mut samples_accum = 0usize;

                let mut smooth_pre_db = vec![-96.0_f32; FFT_BINS];
                let mut smooth_post_db = vec![-96.0_f32; FFT_BINS];
                let mut noise_floor = -96.0_f64;
                let mut spectral_analyzer = SpectralAnalyzerState::new();
                let mut idle_spectrum_settled = true;

                let (stop_lock, stop_cvar) = &*stop;
                let mut stop_guard = stop_lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*stop_guard {
                    drop(stop_guard);

                    // 1. Drain meter frames (keep freshest)
                    let mut newest: Option<MeterFrame> = None;
                    while let Ok(m) = meter_rx.pop() {
                        newest = Some(m);
                    }
                    if let Some(m) = newest {
                        if m.pre_rms_db > -95.0 {
                            if noise_floor <= -95.0 {
                                noise_floor = m.pre_rms_db;
                            } else if m.pre_rms_db < noise_floor {
                                noise_floor = 0.85 * noise_floor + 0.15 * m.pre_rms_db;
                            } else {
                                noise_floor = 0.995 * noise_floor + 0.005 * m.pre_rms_db;
                            }
                            if let Ok(mut nf) = shared.noise_floor_db.write() {
                                *nf = noise_floor;
                            }
                        }
                        if let Ok(mut guard) = shared.latest_meter.write() {
                            *guard = Some(m);
                        }
                    }

                    // 2. Drain FFT samples into rolling 4096-sample buffer
                    let mut drained = 0usize;
                    while let Ok(pair) = fft_rx.pop() {
                        ring_pre[ring_pos] = pair.pre;
                        ring_post[ring_pos] = pair.post;
                        ring_pos = (ring_pos + 1) & (FFT_SIZE - 1);
                        samples_accum += 1;
                        drained += 1;
                        if drained >= 8192 {
                            break;
                        }
                    }

                    // 3. Compute 4096-point RTA & spectral diagnostics ONLY when audio is present
                    if samples_accum >= FFT_SIZE {
                        samples_accum = 0;
                        let mut ring_peak = 0.0_f32;
                        for (&a, &b) in ring_pre.iter().zip(ring_post.iter()) {
                            let m = a.abs().max(b.abs());
                            if m > ring_peak {
                                ring_peak = m;
                            }
                        }

                        if ring_peak < 1e-6 {
                            // Zero-CPU idle silence decay (skips both 4096-pt FFTs!)
                            if !idle_spectrum_settled {
                                let mut max_bin = -96.0_f32;
                                for v in &mut smooth_pre_db {
                                    *v = 0.65 * *v + 0.35 * (-96.0);
                                    if *v > max_bin {
                                        max_bin = *v;
                                    }
                                }
                                for v in &mut smooth_post_db {
                                    *v = 0.65 * *v + 0.35 * (-96.0);
                                    if *v > max_bin {
                                        max_bin = *v;
                                    }
                                }
                                if max_bin <= -95.5 {
                                    smooth_pre_db.fill(-96.0);
                                    smooth_post_db.fill(-96.0);
                                    idle_spectrum_settled = true;
                                }
                                if let Ok(mut g) = shared.pre_spectrum_db.write() {
                                    g.copy_from_slice(&smooth_pre_db);
                                }
                                if let Ok(mut g) = shared.post_spectrum_db.write() {
                                    g.copy_from_slice(&smooth_post_db);
                                }
                                if let Ok(mut d) = shared.diagnostics.write() {
                                    *d = SpectralDiagnostics::default();
                                }
                            }
                        } else {
                            idle_spectrum_settled = false;
                            for i in 0..FFT_SIZE {
                                let idx = (ring_pos + i) & (FFT_SIZE - 1);
                                let w = window[i];
                                in_pre[i] = ring_pre[idx] * w;
                                in_post[i] = ring_post[idx] * w;
                            }
                            if r2c
                                .process_with_scratch(&mut in_pre, &mut out_pre, &mut scratch)
                                .is_ok()
                                && r2c
                                    .process_with_scratch(&mut in_post, &mut out_post, &mut scratch)
                                    .is_ok()
                            {
                                for k in 0..FFT_BINS {
                                    let mag_pre = out_pre[k].norm() * mag_norm;
                                    let mag_post = out_post[k].norm() * mag_norm;
                                    let db_pre = if mag_pre > 1e-6 {
                                        (20.0 * mag_pre.log10()).clamp(-100.0, 0.0)
                                    } else {
                                        -100.0
                                    };
                                    let db_post = if mag_post > 1e-6 {
                                        (20.0 * mag_post.log10()).clamp(-100.0, 0.0)
                                    } else {
                                        -100.0
                                    };
                                    smooth_pre_db[k] = 0.65 * smooth_pre_db[k] + 0.35 * db_pre;
                                    smooth_post_db[k] = 0.65 * smooth_post_db[k] + 0.35 * db_post;
                                }
                                if let Ok(mut g) = shared.pre_spectrum_db.write() {
                                    g.copy_from_slice(&smooth_pre_db);
                                }
                                if let Ok(mut g) = shared.post_spectrum_db.write() {
                                    g.copy_from_slice(&smooth_post_db);
                                }
                                let sr = target_rate.load(Ordering::Relaxed).max(8000) as f64;
                                let diag = spectral_analyzer.analyze(&smooth_post_db, sr);
                                if let Ok(mut d) = shared.diagnostics.write() {
                                    *d = diag;
                                }
                            }
                        }
                    }

                    stop_guard = stop_lock.lock().unwrap_or_else(|e| e.into_inner());
                    if *stop_guard {
                        break;
                    }
                    let (g, _) = stop_cvar
                        .wait_timeout(stop_guard, Duration::from_millis(80))
                        .unwrap_or_else(|e| e.into_inner());
                    stop_guard = g;
                }
            }));
        })
        .expect("spawn hkm-telemetry-fft thread")
}
