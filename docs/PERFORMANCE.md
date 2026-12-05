# HKM Engine — Measured Performance Record

This document is the **honest** performance record of the 64-bit pure-Rust DSP
engine. Every number below was **measured on real hardware with the exact
production code path** (`OfflineRenderer → EngineGraph::process_period`, the
same call the WASAPI/ASIO render thread makes). Nothing is extrapolated, and
the limitations are stated as plainly as the wins.

Reproduce everything yourself:

```text
cargo bench --manifest-path engine-check/Cargo.toml --bench dsp_core
cargo test --release --manifest-path engine-check/Cargo.toml -- --test-threads=1
```

---

## 1. Test machine & methodology (read this first)

- **CPU:** 2-core shared Intel Xeon vCPU (cloud sandbox, ~2.9 GHz sustained
  single-thread) — deliberately reported as-is because it is a **weak** CPU:
  expect roughly 2–4x better numbers on any modern desktop core.
- **Profile:** identical to the shipped release build (opt-level 3, thin LTO,
  codegen-units 8, `+fma` target feature — see §4).
- **Statistics:** criterion (in-repo, `engine-check/benches/dsp_core.rs`) with
  reduced sample settings, cross-checked with best-of-N wall-clock harnesses;
  figures below are the best observed, rounded conservatively.
- **Program material:** deterministic pink noise (Paul Kellet filter,
  xorshift32 seed), full-scale-adjusted.

## 2. Core filter — the head-to-head benchmark

Peaking EQ 1 kHz, Q 2.2, +6 dB at 48 kHz, stereo, steady state.
Reference: the `biquad` crate (the most widely deployed Rust biquad),
both of its topologies, compiled with identical settings.

| Implementation | ns / stereo frame | vs reference |
|---|---|---|
| **HKM SVF, f64, smoothing available** — v2.4.2 (audit baseline) | 10.5 | **3.67x slower** |
| **HKM SVF, f64, smoothing available** — v2.5.0 | **2.9–3.1** | **1.03–1.15x (parity class)** |
| `biquad` crate DirectForm1, f32 | 2.8–2.9 | 1.00x (fastest ref) |
| `biquad` crate DirectForm2Transposed, f32 | 2.6–3.9 | — |

Honest reading:

- **Per filter, HKM is now in the same speed class as the fastest hand-tuned
  f32 reference — while computing in f64, with per-sample coefficient
  smoothing, click-free bypass and topology crossfades available.** The
  reference has none of those behaviours (its parameters click when moved).
- **Smoothing is effectively free:** with a knob actively moving every block
  (`hkm_svf_modulating`), the cost is 2.96 ns/frame vs 2.94 settled — the
  4-sample control-rate interpolation amortizes to nothing.
- **Accuracy is unchanged and textbook-exact:** measured steady-state
  response vs the RBJ Audio-EQ-Cookbook formula deviates at most
  **0.0212 dB (HKM) vs 0.0211 dB (biquad crate)** across 20 Hz–19 kHz — the
  two implementations share the same deviation fingerprint (a measurement-
  window artifact, not filter error).
- A dedicated engine test (`biquad_packed_fma_path_matches_textbook_within_f32_quantization`)
  locks the packed-SIMD implementation to the textbook recurrence to within
  f32 quantization noise, across all 11 filter kinds, so the fast path can
  never silently drift from the math.

## 3. Full production graph throughput

Every DSP stage enabled (strip HPF/3-band EQ/comp/pan, 20-band zone EQ, LR24
crossover, 3-way active crossover + SuperBass, 2 allpass stages, 4096-tap
partitioned FIR, zone gate+comp+clarity, amp gain, true-peak limiter, master
EQ/comp/limiter/clarity), 48 kHz, 128-frame callbacks:

| Config | v2.4.2 (audit) | v2.5.0 | realtime budget of one core |
|---|---|---|---|
| A1 — typical show, 8 strips × 2 zones | 656 µs (24.6%) | **463 µs (17.4%)** | 5.8x headroom |
| A2 — big system, 24 × 8 + 4 mix buses | 2,235 µs (83.8%) | **1,591 µs (59.7%)** | 1.7x headroom |
| A3 — absolute engine max, 64 × 32 + 4 buses | 7,890 µs (296%) | **5,759 µs (216%)** | **does NOT fit one weak core** |

Honest reading:

- Realistic show sizes (A1, A2) run comfortably in real time on one core of a
  weak cloud vCPU with 1.7–5.8x headroom.
- **A3-class configurations (64 strips × 32 zones, everything on, plus FIR)
  still need ~2 cores of this vCPU class (≈1 modern desktop core).** The
  engine does not claim otherwise: the on-screen load meter plus the new
  **85% realtime-budget warning banner** (v2.5.0) tell the operator when the
  configured system exceeds what the machine can carry — measured, not
  estimated.
- True-peak limiter (4x polyphase-sinc oversampled, 5 ms lookahead mode):
  **366–373x realtime**; holds a −1.0 dBFS ceiling within 0.01 dB under +2.9
  dBFS sine and 0 dBFS square-click abuse (worst observed output −1.0083 dBFS).

## 4. What changed in v2.5.0 (and what it costs)

1. **Biquad hot path rewritten (settled state):** register-resident
   integrator state, input-only branch-free conditioning, block-end
   sub-1e-24 flush. Identical fault-injection semantics (NaN/±Inf/denormal
   inputs land on exact 0).
2. **Explicit packed-stereo SIMD + FMA path:** on x86-64+FMA (the shipped
   tier, see below) both channels run the TPT-SVF recurrence in one packed
   `__m128d` register chain with fully fused multiply-adds; the state update
   is algebraically expanded (same linear map) so the per-sample dependency
   chain is only 2 FMAs deep. A portable scalar path with identical math is
   compiled everywhere and locked by an equivalence test.
3. **Compressor de-bloated:** settled knob parameters are snapped and
   hoisted out of the loop (bit-identical: `next_sample` snaps at the same
   epsilon); the below-knee path no longer calls `powf` twice per sample
   (`db_to_gain(0.0)` is exactly `1.0`, so both calls collapse to
   constants on the common path).
4. **`sanitize_f64`/`sanitize_f32` are branch-free** (two compares + select)
   — they run in every per-sample loop in the engine.
5. **Shipped CPU baseline is now x86-64+FMA** (Intel Haswell 2013+ / AMD
   Excavator 2015+): Rust never emits FMA implicitly, so the engine spells
   the fused ops out, and the shipped build enables the feature in
   `.cargo/config.toml`. `main()` gates on the feature at startup and exits
   with a plain-language error (not a crash) on pre-2013 CPUs. Pro-audio
   peers require the same tier (e.g. Ableton Live 12 requires AVX2).
6. **The benchmark suite now lives in the repository**
   (`engine-check/benches/dsp_core.rs`, criterion) and is compile-gated in
   CI, together with the engine test suite on Linux.
7. **In-repo REW filter-settings import** (Output EQ workspace) and the
   **FIR ceiling raised from 4096 to 8192 taps** per rail (64 × 128-frame
   partitions; convolver latency unchanged at 128 frames ≈ 2.7 ms).

## 5. Known limits (unchanged, stated plainly)

- Single-threaded render graph; the packed L/R SIMD is the only
  vectorization the serial recurrence mathematically admits (filtering is a
  feedback loop — samples cannot be vectorized across time). FFT work
  (partitioned FIR, resampler) is vectorized by the FFT library.
- Windows-only audio I/O (WASAPI/ASIO/loopback/virtual cables). Linux
  builds are engine verification + benchmark platforms, not audio hosts.
- All numbers are from a shared cloud vCPU; run `cargo bench` on your
  hardware for your numbers. Do not quote this document's figures as
  universal constants.
