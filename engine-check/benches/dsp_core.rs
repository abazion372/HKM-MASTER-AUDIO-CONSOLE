//! In-repo DSP benchmark suite (criterion).
//!
//! This is the benchmark that the v2.4.2 independent audit demanded live
//! INSIDE the repository ("no criterion benches; the harness lives outside
//! the repo"). It measures the real production code paths — the same call
//! the render thread makes — and the core filter head-to-head against the
//! `biquad` crate (the most widely deployed Rust biquad), so every
//! performance claim in docs/PERFORMANCE.md is reproducible by anyone with:
//!
//! ```text
//! cargo bench --manifest-path engine-check/Cargo.toml
//! ```
//!
//! Methodology notes (measured, not estimated — see docs/PERFORMANCE.md):
//! - `filter/hkm_svf_settled` is the honest head-to-head vs the `biquad`
//!   crate: both are steady-state filtering of pink-noise program. HKM runs
//!   f64 with per-sample parameter smoothing *available* (engaged only in
//!   `filter/hkm_svf_modulating`); the reference is f32 with no smoothing.
//! - `graph/*` are the full production graph (all DSP stages on) at three
//!   honest system sizes; per-iteration cost is compared against the
//!   128-frame realtime deadline in the docs.

#[path = "../../src-native/src/engine/mod.rs"]
pub mod engine;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use engine::dsp::{set_nominal_fs, BiquadKind, SmoothBiquad, TruePeakLimiter};
use engine::fir::FirKernel;
use engine::graph::{OfflineRenderer, RoutingCtx};
use engine::params::*;
use std::f32::consts::PI;
use std::time::Instant;

const FS: f32 = 48_000.0;
const BLOCK: usize = 128;

/// Deterministic pink-noise program material (Paul Kellet filter, xorshift32).
fn pink_noise(n: usize, gain: f32, seed: &mut u32) -> Vec<(f32, f32)> {
    let mut b = [0.0f32; 7];
    let mut out = Vec::with_capacity(n);
    let mut rng = *seed;
    for _ in 0..n {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let white = (rng as f32 / u32::MAX as f32) * 2.0 - 1.0;
        b[0] = 0.99886 * b[0] + white * 0.0555179;
        b[1] = 0.99332 * b[1] + white * 0.0750759;
        b[2] = 0.96900 * b[2] + white * 0.1538520;
        b[3] = 0.86650 * b[3] + white * 0.3104856;
        b[4] = 0.55000 * b[4] + white * 0.5329522;
        b[5] = -0.7616 * b[5] - white * 0.0168980;
        let pink = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + white * 0.5362;
        b[6] = white * 0.115926;
        let l = (pink * 0.11).clamp(-1.0, 1.0) * gain;
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let white_r = (rng as f32 / u32::MAX as f32) * 2.0 - 1.0;
        b[0] = 0.99886 * b[0] + white_r * 0.0555179;
        b[1] = 0.99332 * b[1] + white_r * 0.0750759;
        b[2] = 0.96900 * b[2] + white_r * 0.1538520;
        b[3] = 0.86650 * b[3] + white_r * 0.3104856;
        b[4] = 0.55000 * b[4] + white_r * 0.5329522;
        b[5] = -0.7616 * b[5] - white_r * 0.0168980;
        let pink_r = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + white_r * 0.5362;
        b[6] = white_r * 0.115926;
        let r = (pink_r * 0.11).clamp(-1.0, 1.0) * gain;
        out.push((l, r));
    }
    *seed = rng;
    out
}

fn heavy_zone_eq_bands() -> Vec<EqBand> {
    const FREQS: [f64; 20] = [
        31.25, 44.2, 62.5, 88.4, 125.0, 176.8, 250.0, 353.6, 500.0, 707.1, 1000.0, 1414.2,
        2000.0, 2828.4, 4000.0, 5656.9, 8000.0, 11313.7, 16000.0, 20000.0,
    ];
    const GAINS: [f64; 20] = [
        4.0, 3.5, 3.0, 2.5, 2.0, 1.0, 0.5, -0.5, -1.0, -1.5, -1.0, -0.5, -2.5, -3.0, 1.5, 2.0,
        2.5, 2.0, 1.0, 0.5,
    ];
    FREQS
        .iter()
        .zip(GAINS.iter())
        .enumerate()
        .map(|(i, (f, g))| EqBand {
            enabled: true,
            type_: if i == 0 {
                EqFilterType::Lowshelf
            } else if i == 19 {
                EqFilterType::Highshelf
            } else {
                EqFilterType::Peaking
            },
            frequency: *f,
            gain_db: *g,
            q: if i == 0 || i == 19 { 0.71 } else { 1.8 },
        })
        .collect()
}

fn heavy_zone(id: &str, name: &str, role: &str, out: Option<String>, kernel: &std::sync::Arc<FirKernel>) -> SpeakerZone {
    SpeakerZone {
        id: id.into(),
        name: name.into(),
        role: role.into(),
        level_db: -3.0,
        eq_enabled: Some(true),
        eq_bands: heavy_zone_eq_bands(),
        crossover: Some(OutputCrossoverConfig {
            enabled: true,
            hpf_enabled: true,
            hpf_hz: 35.0,
            hpf_slope: OutputCrossoverSlope::LR24,
            lpf_enabled: true,
            lpf_hz: 19000.0,
            lpf_slope: OutputCrossoverSlope::LR24,
        }),
        active_crossover: Some(ActiveCrossoverConfig {
            enabled: true,
            sub_to_mid_hz: 90.0,
            mid_to_high_hz: 2600.0,
            sub: CrossoverBandConfig { gain_db: 1.0, ..Default::default() },
            mid: CrossoverBandConfig::default(),
            high: CrossoverBandConfig { gain_db: -1.5, delay_ms: 0.12, ..Default::default() },
            super_bass: Some(SuperBassConfig {
                enabled: true,
                mode: 1,
                boost_db: 5.0,
                sub_infrasound_hpf_hz: 28.0,
            }),
        }),
        phase_allpass: vec![
            AllPassPhaseBand { enabled: true, order: 2, frequency_hz: 1400.0, q: 1.1 },
            AllPassPhaseBand { enabled: true, order: 1, frequency_hz: 320.0, q: 0.7 },
        ],
        fir: RailFirConfig { enabled: true, kernel: Some(kernel.clone()) },
        dsp: Some(RailDspConfig {
            enabled: true,
            input_trim_db: 0.0,
            stereo_width: 1.05,
            gate_enabled: true,
            gate_threshold_db: -52.0,
            gate_range_db: -18.0,
            comp_enabled: true,
            comp_threshold_db: -16.0,
            comp_ratio: 2.0,
            comp_attack_ms: 20.0,
            comp_release_ms: 220.0,
            comp_makeup_db: 2.0,
            clarity: ClarityConfig {
                enabled: true,
                de_mud_pct: 18.0,
                focus_pct: 12.0,
                air_silk_pct: 10.0,
                deep_bass_pct: 12.0,
                glue_pct: 8.0,
                space_pct: 6.0,
                ..Default::default()
            },
        }),
        amp: Some(OutputAmpConfig {
            standby: false,
            limiter_enabled: true,
            limiter_ceiling_db: -1.0,
            limiter_release_ms: 300.0,
        }),
        hardware_output_id: out,
        ..Default::default()
    }
}

fn show_channel(i: usize, max: bool) -> InputChannel {
    InputChannel {
        id: format!("ch-{}", i + 1),
        gain_db: 24.0,
        fader_db: -10.0,
        hpf_hz: 80.0,
        eq_low_db: 2.0,
        eq_mid_db: -1.5,
        eq_mid_freq_hz: 900.0,
        eq_high_db: 1.5,
        pan: if i % 2 == 0 { -8.0 } else { 8.0 },
        comp_enabled: Some(true),
        comp_threshold_db: Some(-20.0),
        comp_ratio: Some(3.0),
        comp_attack_ms: Some(10.0),
        comp_release_ms: Some(150.0),
        hardware_input_id: Some(format!("in-{i}")),
        bus_sends_db: if max { vec![-6.0, -9.0, -12.0, -15.0] } else { vec![] },
        ..Default::default()
    }
}

fn master_dsp() -> DspConfig {
    DspConfig {
        bypassed: false,
        eq_bands: vec![
            EqBand { enabled: true, type_: EqFilterType::Peaking, frequency: 200.0, gain_db: -1.5, q: 1.2 },
            EqBand { enabled: true, type_: EqFilterType::Peaking, frequency: 3000.0, gain_db: -2.0, q: 2.5 },
            EqBand { enabled: true, type_: EqFilterType::Highshelf, frequency: 8000.0, gain_db: 1.0, q: 0.71 },
        ],
        compressor: CompressorConfig {
            enabled: true,
            threshold_db: -18.0,
            ratio: 2.5,
            attack_ms: 12.0,
            release_ms: 140.0,
            makeup_db: 3.0,
        },
        limiter: LimiterConfig { enabled: true, ceiling_db: -1.0, release_ms: 300.0, zero_latency: false },
        clarity: ClarityConfig {
            enabled: true,
            de_mud_pct: 18.0,
            focus_pct: 12.0,
            air_silk_pct: 10.0,
            deep_bass_pct: 12.0,
            glue_pct: 8.0,
            space_pct: 6.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn fir_kernel() -> std::sync::Arc<FirKernel> {
    let taps: Vec<f32> = (0..4096)
        .map(|i| {
            let t = i as f64 - (4096.0 - 1.0) / 2.0;
            let fc = 0.45;
            let sinc = if t.abs() < 1e-9 { 2.0 * fc } else { (2.0 * fc * PI as f64 * t).sin() / (PI as f64 * t) };
            let w = 0.54 - 0.46 * (2.0 * PI as f64 * i as f64 / 4095.0).cos();
            (sinc * w) as f32
        })
        .collect();
    FirKernel::from_taps(1, &taps, FS as u32, "bench-4096")
}

fn bench_filters(c: &mut Criterion) {
    set_nominal_fs(FS);
    let mut g = c.benchmark_group("filter");
    g.throughput(Throughput::Elements(BLOCK as u64));

    let mut seed = 0xBADC0DEu32;
    let program = pink_noise(BLOCK * 256, 0.5, &mut seed);

    // HKM settled filter (steady state) — the honest head-to-head case.
    let mut filt = SmoothBiquad::new(BiquadKind::Peaking, FS, 1000.0, 2.2, 6.0, false);
    let mut buf = program.clone();
    for chunk in buf.chunks_mut(BLOCK) {
        filt.process_block(chunk);
    }
    g.bench_function("hkm_svf_settled", |b| {
        b.iter_batched(
            || program.clone(),
            |mut buf| {
                for chunk in buf.chunks_mut(BLOCK) {
                    filt.process_block(chunk);
                }
                buf
            },
            criterion::BatchSize::LargeInput,
        )
    });

    // HKM modulating filter — worst case: coefficient smoothing engaged on
    // every block (the price of click-free knob moves; the reference cannot
    // do this at all without clicking).
    let mut filt_mod = SmoothBiquad::new(BiquadKind::Peaking, FS, 1000.0, 2.2, 6.0, false);
    let mut sweep = 800.0f32;
    g.bench_function("hkm_svf_modulating", |b| {
        b.iter_batched(
            || program.clone(),
            |mut buf| {
                sweep = (sweep + 37.0).min(4000.0);
                filt_mod.set(sweep, 2.2, 6.0, 0.018);
                for chunk in buf.chunks_mut(BLOCK) {
                    filt_mod.process_block(chunk);
                }
                buf
            },
            criterion::BatchSize::LargeInput,
        )
    });

    // Reference: the biquad crate, both topologies, as shipped (f32).
    use biquad::{Biquad as _, Coefficients, DirectForm1, DirectForm2Transposed, Hertz, Type};
    let coeffs = Coefficients::<f32>::from_params(
        Type::PeakingEQ(6.0),
        Hertz::<f32>::from_hz(FS).unwrap(),
        Hertz::<f32>::from_hz(1000.0).unwrap(),
        2.2,
    )
    .expect("coeffs");
    let mut l_in = Vec::with_capacity(program.len());
    let mut r_in = Vec::with_capacity(program.len());
    for &(l, r) in &program {
        l_in.push(l);
        r_in.push(r);
    }
    g.bench_function("biquad_crate_df1_f32", |b| {
        b.iter(|| {
            let mut df_l = DirectForm1::<f32>::new(coeffs);
            let mut df_r = DirectForm1::<f32>::new(coeffs);
            let mut sink = 0.0f32;
            for i in 0..l_in.len() {
                sink += df_l.run(l_in[i]);
                sink += df_r.run(r_in[i]);
            }
            std::hint::black_box(sink);
        })
    });
    g.bench_function("biquad_crate_df2t_f32", |b| {
        b.iter(|| {
            let mut df_l = DirectForm2Transposed::<f32>::new(coeffs);
            let mut df_r = DirectForm2Transposed::<f32>::new(coeffs);
            let mut sink = 0.0f32;
            for i in 0..l_in.len() {
                sink += df_l.run(l_in[i]);
                sink += df_r.run(r_in[i]);
            }
            std::hint::black_box(sink);
        })
    });
    g.finish();
}

fn bench_graph(c: &mut Criterion, label: &str, n_ch: usize, n_zones: usize, use_mix_buses: bool) {
    let kernel = fir_kernel();
    let channels: Vec<InputChannel> = (0..n_ch).map(|i| show_channel(i, use_mix_buses)).collect();
    let mut labels = std::collections::HashMap::new();
    let zones: Vec<SpeakerZone> = (0..n_zones)
        .map(|i| {
            if i == 0 {
                heavy_zone("zone-1", "Main L/R", "main-lr", None, &kernel)
            } else {
                labels.insert(format!("aux-ep-{i}"), format!("Zone Speaker {i}"));
                heavy_zone(&format!("zone-{}", i + 1), &format!("Zone {}", i + 1), "aux", Some(format!("aux-ep-{i}")), &kernel)
            }
        })
        .collect();
    let mix_buses = if use_mix_buses {
        (0..4)
            .map(|b| MixBusConfig {
                id: format!("bus-{}", b + 1),
                name: format!("Mix Bus {}", b + 1),
                level_db: -3.0,
                mute: false,
                solo: false,
                pan: 0.0,
                assign_main: true,
                comp_enabled: true,
                comp_threshold_db: -14.0,
                comp_ratio: 2.0,
                comp_attack_ms: 15.0,
                comp_release_ms: 200.0,
                comp_makeup_db: 1.5,
                ..Default::default()
            })
            .collect()
    } else {
        vec![]
    };
    let cfg = EngineConfig {
        source_mode: "live-mic".into(),
        channels,
        mix_buses,
        dsp: master_dsp(),
        zones,
        monitor: MonitorParams { audible: true, level_db: 0.0, ..Default::default() },
        ..Default::default()
    };
    let ctx = RoutingCtx { primary_endpoint: None, primary_channels: 2, endpoint_labels: labels };
    let mut seed = 0xC0FFEEu32;
    let inputs: Vec<Vec<(f32, f32)>> = (0..n_ch).map(|_| pink_noise(BLOCK * 16, 0.5, &mut seed)).collect();

    let mut renderer = OfflineRenderer::new(FS, cfg, ctx);
    // Warm-up so the measurement is steady state, not lazy init.
    let _ = renderer.render_interleaved(&inputs, BLOCK * 16, BLOCK);

    let mut g = c.benchmark_group("graph");
    g.throughput(Throughput::Elements((BLOCK * 16) as u64));
    g.sample_size(20);
    g.bench_function(label, |b| {
        b.iter_custom(|iters| {
            let t0 = Instant::now();
            for _ in 0..iters {
                let out = renderer.render_interleaved(&inputs, BLOCK * 16, BLOCK);
                std::hint::black_box(&out);
            }
            t0.elapsed()
        })
    });
    g.finish();
}

fn bench_graphs(c: &mut Criterion) {
    set_nominal_fs(FS);
    bench_graph(c, "a1_typical_show_8x2", 8, 2, false);
    bench_graph(c, "a2_big_system_24x8_buses", 24, 8, true);
    bench_graph(c, "a3_engine_max_64x32_buses", 64, 32, true);
}

fn bench_limiter(c: &mut Criterion) {
    set_nominal_fs(FS);
    let mut g = c.benchmark_group("limiter");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let mut seed = 0x5EEDu32;
    let program = pink_noise(BLOCK * 256, 0.85, &mut seed);
    let mut lim = TruePeakLimiter::new(FS);
    lim.set_zero_latency(false);
    lim.configure(true, -1.0, 300.0);
    let mut buf = program.clone();
    for chunk in buf.chunks_mut(BLOCK) {
        lim.process_block(chunk);
    }
    g.bench_function("true_peak_4x_oversampled_5ms_lookahead", |b| {
        b.iter_batched(
            || program.clone(),
            |mut buf| {
                for chunk in buf.chunks_mut(BLOCK) {
                    lim.process_block(chunk);
                }
                buf
            },
            criterion::BatchSize::LargeInput,
        )
    });
    g.finish();
}

criterion_group!(benches, bench_filters, bench_graphs, bench_limiter);
criterion_main!(benches);
