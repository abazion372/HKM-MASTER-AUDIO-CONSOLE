# Changelog

All notable changes to HKM Audio System are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [2.8.1] - 2026-12-08 — Capture Endpoint Health Supervisor: the banner loop is structurally impossible now

### Honest root-cause record: what v2.8.0 fixed — and what it could not
The user's desktop PC (ASUS Xonar DGX / C-Media CMI8786) STILL showed the
`capture init failed ... 0x888900xx` banner after v2.8.0. Post-mortem of the
v2.7.0 open ladder + v2.8.0 capture-bus arbitration revealed the hole both
fixes shared: they treated every open failure as TRANSIENT contention. A
capture endpoint the card's driver PERMANENTLY rejects (broken C-Media mux
path, ghost "2-" device instance, an endpoint disabled/removed after a driver
reinstall, a stuck external exclusive holder) failed the whole ladder — and
the feed thread then re-attempted the whole ladder every backoff cycle
forever:

- the red banner was re-set every ~1.2 s — clicking DISMISS brought it back
  within a second (the reported "still there, VERY annoying");
- each attempt fired ~25 WASAPI `Initialize` calls (x3 quick retries),
  hammering the legacy C-Media stack ~60 calls/s — enough to destabilize KS
  pin creation for the card's HEALTHY endpoints too;
- the bus-holder cycle (3 failed opens -> release -> 5 s cooldown ->
  re-claim -> reset) repeated forever, starving the healthy Microphone
  endpoint of the card's single recording pin in bursts.

### The fix — a health supervisor, not another guess at driver behavior
No more theorizing about which quirk the Xonar has: the POLICY now guarantees
that NO failure class — known or unknown — can produce an error loop, while
full recovery is automatic the moment the driver accepts a stream:

- **ONE red banner per failure episode** (`capture_banner_text`): full
  per-stage detail — `all 18 open modes rejected — last
  AUDCLNT_E_DEVICE_IN_USE (0x8889000A) ...` + the actionable hint. Never
  re-set per retry; DISMISS works.
- **Failure classification** (`classify_open_failure`, official
  `audiosessionerror.h` values cross-checked against the Windows SDK):
  `Busy` (AUDCLNT_E_DEVICE_IN_USE — flat 2.5 s probing, frees at any
  moment), `Transient` (device invalidated / audio service starting / CPU
  quota — up to 8 quick retries), `Hard` (everything else after the WHOLE
  ladder including the device's own mix format was rejected).
- **Quarantine + exponential probing** (`ProbeSchedule`): 5 s -> 10 s ->
  20 s -> 40 s -> 80 s -> 160 s cap. Each cycle fires ONE cheap shared-mode
  mix-format `Initialize` (`probe_capture_alive` — the same mode the Windows
  Sound panel preview uses) — never the full ladder. Silent: no banner
  writes during quarantine, one amber `AUDIO INFO` notice instead
  ("offline — auto-recovering in the background").
- **Immediate bus release on hard failures**: healthy sibling endpoints
  take the card's recording pin within one 2 s park poll (previously: after
  3 full-ladder failures + cooldown cycle). The amber PARKED notice names
  the sibling or the external app truthfully.
- **Automatic full recovery**: probe success -> bus claim -> full open ->
  green "recovered — streaming again (mode)" notice + label-guarded banner
  clear (a feed can never wipe another feed's or the render path's status).
- **Device-state gate** (`resolve_capture_device`): saved strip bindings can
  outlive a driver reinstall or a Windows disable — Disabled / NotPresent /
  Unplugged endpoints now fail with the exact remedy ("'X' is DISABLED in
  Windows Sound settings — right-click it in mmsys.cpl and Enable") instead
  of a cryptic driver code.
- **Ghost-instance merge** (`plan_capture_buses`): after driver
  reinstalls Windows re-enumerates a card as "2-/3-" duplicates —
  "Microphone (ASUS Xonar DGX Audio Device)" and "Stereo Mix (2- ASUS Xonar
  DGX Audio Device)" carried DIFFERENT bus keys and collided on the card's
  ONE recording pin forever. Numbered variants of the same adapter now
  merge into one arbitration group when the union shows >= 2 distinct
  classic mux sources (the HDAudio codec signature) — two identical USB
  microphones are still never merged (single source name -> independent
  pins).
- **Permanently machine-readable diagnostics**: every episode start, class
  change and recovery is appended (timestamped, rotated at 512 KB) to
  `%APPDATA%\HKM Audio System\capture-diagnostics.log` with the FULL
  per-stage HRESULT trace (`open-01=0x88890027, open-02=0x88890008, ...`)
  — full 8-digit codes + official `AUDCLNT_E_*` symbol names
  (`audclnt_symbol`: the complete 0x88890001..0x88890041 table). If any
  card ever misbehaves again, that one file pinpoints the exact call the
  driver rejected — no more ambiguous "0x888900" strings.
- Tests: 5 new (90 total, all passing) — official symbol table, failure
  classification, probe schedule back-off/recovery, banner/trace/notice
  text, ghost-instance plan merge (exact Xonar + dual-USB-mic fixtures).
  Windows paths cross-validated via `x86_64-pc-windows-msvc` clippy
  `-D warnings` + full-test compile of `src-obs-plugin`.

## [2.8.0] - 2026-12-07 — True Xonar DGX root-cause fix: single-card capture-bus arbitration

### The culprit, identified once and for all
The persistent desktop-PC `AUDIO NOTICE: Capture 'Aux (ASUS Xonar DGX Audio
Device)': capture init failed (all shared modes + exclusive rescue exhausted):
... 0x888900xx` banner was **HKM defeating itself**. Legacy HDAudio codecs
(ASUS Xonar DGX / C-Media CMI878x, onboard Realtek/Conexant) expose MULTIPLE
capture endpoints — Microphone, Line In, Aux, Wave, Stereo Mix, What U Hear —
that are **all bridged onto the codec's SINGLE hardware recording pin**.
Windows can hold only ONE of them open at a time. HKM's auto hardware sync
placed every enumerated endpoint on its own strip ("ALL 13 INPUTS LOADED")
and opened them ALL simultaneously: the first feed won the pin, every sibling
failed with `AUDCLNT_E_DEVICE_IN_USE` (0x8889000A) at every ladder stage —
shared AND exclusive — and the v2.7.0 self-healing reconnect loop retried
forever, re-spamming the red banner every backoff cycle while blaming
"another app" (which was HKM itself).

### The fix — one active recording feed per physical card
- **Capture-bus arbitration (`engine/io.rs`):** bound HDAudio-mux capture
  endpoints are grouped by physical card (`mux_capture_group_key`: classic
  mux-source names + matching parenthesized adapter; Windows' duplicate
  numbering "2-/3-" kept so two identical USB mics never merge). Each card
  group shares one `CaptureBus` claim/release slot with holder tracking.
- **Deterministic preferred source (rank 0):** PA/broadcast priority — Stereo
  Mix / What U Hear first, then Wave, then Microphone, then Line In, then Aux;
  strip order breaks ties. Higher ranks stagger their claim so rank 0 wins at
  startup — no init race.
- **Parking, not failing:** sibling feeds claim only when the card is free.
  While parked they poll quietly every 2 s and surface ONE amber `AUDIO INFO`
  notice ("Input '…' PARKED — '…' owns this card's single recording bus;
  auto-switches when free") plus a per-strip `WASAPI · BUS PARKED` OLED state.
  **No red banner, no retry hammering, no dead-listed inputs.**
- **Automatic takeover:** the moment the active source unbinds, loses its
  stream (unplug) or its feed thread exits (RAII `BusGuard` releases on every
  exit path incl. panic unwind), the next parked sibling claims the card
  within one poll cycle. A holder whose open fails 3× in a row releases the
  bus and cools down 5 s so a healthy sibling takes over.
- **Multi-stream drivers untouched:** VB-CABLE, NDI Webcam Tools (the user's
  Webcam 2 + Webcam 3 run simultaneously), and MOTU/RME-class per-channel
  interfaces are deliberately never arbitrated — zero behavior change there.
- **Hot-swap safety:** the bus registry (`RunningEngine.capture_buses`) keeps
  stable `Arc` identity across hot-swaps so live feeds never lose their lease.
- **Truthful `0x8889000A` diagnosis:** if the bus is busy while HKM holds the
  card, the holder is genuinely external (e.g. OBS in exclusive mode) — the
  banner now says exactly that instead of the misleading "uncheck Exclusive
  Mode in Windows Sound" advice.
- **Live per-strip latency:** the device-side latency estimate is now a
  thread-updated atomic (refreshed on every open, reconnect and post-park
  takeover) instead of a one-shot value captured at feed start.
- Tests: 5 new arbitration tests (85 total, all passing) covering the exact
  user endpoint set (Microphone / Line In / Aux / Wave / Stereo Mix on one
  Xonar DGX), multi-stream exclusions, two-identical-USB-mic separation,
  claim/release/guard-drop semantics, plan ranking, hot-swap Arc stability and
  takeover. Windows paths cross-validated via `x86_64-pc-windows-msvc` clippy
  `-D warnings` + test typecheck.

## [2.7.0] - 2026-12-07 — Constant Studio Loudness to OBS + Xonar DGX Capture Rescue

### 1. Constant studio loudness to OBS — Broadcast Loudness Ride (`engine/loudness.rs`, new)
The stream/OBS bus now carries the studio-standard broadcast processor chain, researched
and implemented against EBU R 128 / R 128 s2, EBU Tech 3343/3344, ITU-R BS.1770-5 and the
FFmpeg `loudnorm` reference implementation:

```
master mix → stream trim → Loudness Rider (slow LUFS AGC) → 4× True-Peak Limiter → OBS
```

- **The problem:** program levels reaching OBS varied wildly between songs/segments —
  "hikes and lower peaks". Fast compressors fix this audibly (pumping); the studio answer
  is a slow loudness-domain gain rider plus a true-peak limiter (exactly what loudnorm,
  Orban/Angel's Wings-class processors and every broadcast chain do).
- **LoudnessRider:** gain decisions every 100 ms from the **3 s short-term LUFS** of the
  *final* broadcast output (closed loop — post-rider, post-limiter), target **−16 LUFS**
  (EBU R 128 s2 streaming band / AES streaming recommendation), **±1.5 LU punch window**
  (program dynamics inside the window pass completely untouched — punch is preserved,
  no "loudness sausage"), slew-limited to **2 dB/s up / 3 dB/s down** (inaudible,
  loudnorm-class Gaussian-equivalent ballistics), **R128-style silence gate at −50 LUFS**
  (never amplifies room tone; quiet-but-real program still gets full boost authority),
  and authority clamps **+6/−12 dB** (operator-controlled).
- **Console UI (Broadcast tab):** `RIDE ON/OFF` keycap, `TARGET` (LUFS), `BOOST`/`CUT`
  authority encoders, and a live `M / S / I LUFS + RIDER dB` readout (green when the
  stream is on target, amber >4 LU off). Settings persist (`monitor.streamLoudnessRider`
  etc.).
- **Telemetry:** lock-free atomic LUFS meters (`streamLufsM/S/I`, `streamRiderDb`)
  published per block.
- **Limiter follows the broadcast targets:** the stream True-Peak limiter stays ahead of
  the rider (slow-to-fast studio order is never violated); ceiling still operator-set
  (−1 dBTP default; −2 dBTP recommended when the encoder overshoots — EBU Tech 3344).
- Six new unit tests: wire bypass when disabled, hot-signal cut toward target, silence
  gate (zeros + room tone never boost), slew/clamp invariants, quiet-signal boost capped.

### 2. Xonar DGX / legacy C-Media capture rescue — `capture init failed: ... 0x888900xx` fixed
- **Root cause class:** the ASUS Xonar DGX (C-Media CMI8786) — like other legacy
  ASIO-class cards — ships a capture APO that can reject *every* `IAudioClient::Initialize`
  in shared mode, including the driver's own `GetMixFormat()` (`AUDCLNT_E_UNSUPPORTED_FORMAT
  0x88890008`, the `0x888900` truncated rendering in the field report). Laptop onboard
  Realtek devices never hit this — which is exactly why the laptop copy works.
- **Fix A — Stage 5 exclusive-mode rescue (new):** after all shared modes
  (IAudioClient3 WaveRT → events-shared mix format → autoconvert fallbacks → polling)
  fail, the capture ladder now negotiates a native device format via
  `IsFormatSupported`-with-quirks (WAVEFORMATEX + channel-mask fallbacks, CamillaDSP's
  proven driver-quirk playbook) on the mix format plus six common native formats, and
  opens event-driven then polling **exclusive** capture with the driver's default device
  period. Exclusive bypasses the broken shared-mode APO entirely and talks to the KS pins
  these drivers support (they ship ASIO on the same pins).
- **Fix B — self-healing from the very first open (stability foundation):** an initial
  capture open failure used to **kill the feed thread permanently** — the input stayed
  dead until a settings change, and a cold start with one failing input aborted the whole
  engine with a joined error. Now the feed enters the same backoff reconnect loop
  (150 ms → 1.2 s) as lost-stream self-healing, surfaces the decoded reason in the
  status line, and the input comes alive automatically the moment the driver accepts a
  stream (OBS Studio reconnect semantics).
- **Fix C — full AUDCLNT_E decode table:** every `0x888900xx` code now decodes to an
  actionable operator hint (device-in-use, service-not-running, exclusive-mode-disabled
  policy, buffer alignment, CPU usage, resources invalidated, ...), **including truncated
  `0x888900`-style renderings** that previously fell through with no diagnosis (the exact
  field-report failure). Retryable classes are retried with backoff.
- Windows-only paths were cross-validated by clippy/check for the `x86_64-pc-windows-msvc`
  target (this caught a real `&mut` error before it could reach Windows CI).

### 3. OBS plugin: live loudness telemetry in the Properties panel
- The engine now publishes live BS.1770 loudness (M/S/I LUFS + Loudness Rider gain) into
  the SHM bridge's previously-reserved slots — **byte-compatible with the v1 layout**
  (old plugins ignore it, old engines simply don't show it).
- The OBS source's Properties panel displays the true broadcast loudness
  (`Loudness S −16.2 LUFS (I −16.0, M −15.4) | Rider −0.8 dB`) alongside the connection
  status and a sample-rate/sync guidance line — verify your stream loudness without
  leaving OBS.
- New `docs/OBS-INTEGRATION.md`: the full researched OBS feature map — what's integrated
  (plugin, WS v5 remote, loudness telemetry), per-source OBS features (sync offset,
  tracks, monitoring, hotkeys), obs-websocket v5 capability categories, and a feasibility
  matrix for deeper integrations (OBS audio-filter variant, marketplace listing).

## [2.6.0] - 2026-12-06 — Latency Audit Release: Zero-Latency FIR Convolution + Automatic Input Alignment (ADC)

### Latency Audit (every input & output path, engine-side)
Every latency-contributing stage was audited from source and classified as intentional (documented, kept) or non-intentional (fixed):

| Path | Latency | Verdict |
|---|---|---|
| ASIO-direct hardware inputs | driver-only 0–3 ms (not read back) | Physics — kept |
| WASAPI input rings (exclusive 3/4 ms, shared-ll 6/8 ms, legacy 12/14 ms) | glitch-guard with decay | Intentional — kept |
| Process loopback / desktop / virtual cable | Windows engine + app buffer (structural) | Physics — **cannot be reduced** → now auto-aligned (below) |
| 44.1k↔48k resampler path | ~1.4 ms (32-frame staging + sinc group delay) | Intentional, minimized — kept |
| Rail limiter 5 ms lookahead (PA rails, always-on) | uniform across all rails | Intentional — kept |
| Zone delay / per-channel `inputDelayMs` knobs | user-set | Intentional — kept |
| **Per-rail partitioned FIR convolver** | **0–2.67 ms, machine-dependent and jittery** | **NON-INTENTIONAL — FIXED (now exactly 0.00 ms everywhere)** |

### Fix 1 — FIR Convolution Is Now Exactly Zero-Latency on Every Machine (Gardner Hybrid)
- **The finding:** the partitioned FFT convolver staged input into 128-frame partitions before emitting, so its wet path carried **0 frames of extra delay when the render period was a multiple of 128 frames, but up to ~2.67 ms on any other period size** (480-frame IAudioClient3 periods end in a 96-frame partial chunk; 64-frame ASIO buffers stage two chunks). The result was an unreported, machine-dependent inter-zone skew (a FIR-voiced zone physically lagged a non-FIR zone by up to 2.67 ms, smearing PA crossover summation) plus a wet/dry skew during the engage/bypass crossfades. The in-code doc comment even claimed a fixed "128 frames = 2.67 ms" that was true on no consistent basis.
- **The fix:** Gardner hybrid overlap-add — the first TWO partitions (taps `0..256`) now execute in exact direct time-domain form at true output time, and FFT partitions `2..N` are staged one full partition EARLY into an absolute-position overlap-add ring (their products need only past history). Together this delivers **0 frames (0.00 ms) algorithmic latency at ANY host block size ≤ 128 frames — 32/48/64/96/128-frame periods alike, deterministically on every machine** — with identical filtering (magnitude response locked by tests at sub-128 block sizes). CPU cost of the direct head: ~256 MACs/stereo frame — measured in the noise of the existing convolver budget.

### Fix 2 — Automatic Input Alignment (ADC / PDC): the best-practice setting for structurally unfixable input latencies
- **The scenario:** some inputs (process loopback, desktop audio, virtual cables, mismatched-rate devices) structurally carry 15–35 ms more latency than ASIO-direct or IAudioClient3 microphones, and **no engine setting can reduce that** — it is Windows/driver physics. The industry-standard remedy (Pro Tools ADC, Cubase/Logic PDC, JUCE `setLatencySamples` hosts, digital consoles) is automatic delay compensation: measure every path's latency, then delay every faster path to the slowest one's timeline.
- **The setting (`dsp.align.autoInputAlign`, console top bar `ALIGN AUTO`/`ALIGN MAN`, default ON):** the engine EMA-tracks each bound strip's live published input latency (~1.5 s smoothing — rides out ring-occupancy jitter and glitch-guard cushion steps), anchors on the slowest bound input, and automatically inserts `(anchor − own)` ms of delay on every faster strip — additive with the manual `IN DELAY` knob, clamped to the 250 ms delay-line ceiling, applied through the existing dual-tap crossfaded delay lines (25 ms glide, click-free) with a 0.25 ms hysteresis deadband. **Single input or uniform-latency inputs (e.g. all-ASIO): exactly 0 ms — zero behavior change out of the box.**
- **Telemetry:** per-channel `+AUTO x.x ms` chips next to the live `IN LAT` readout (channel editor), a shared anchor readout, and `reportedLatencyMs` now includes the aligned input anchor while engaged — the engine-side estimate finally reflects the true input-to-output alignment timeline.

### Engine & Config
- `DspConfig.align` (`autoInputAlign`, camelCase, serde-defaulted) — old saved configs (no `align` section) backfill to ADC ON; deserialization never fails (test-locked).
- `EngineStatus` gains `channelAlignMs[]` and `alignAnchorMs`; `FastMeters` gains `channel_align_ms[]` / `align_anchor_ms`.
- Five new engine tests: FIR exact zero-latency + full-IR reproduction at 32-frame blocks, brickwall magnitude lock at 64-frame blocks, auto-align convergence + impulse co-alignment (fast strip delayed to the slow input's timeline, slow strip untouched), off-switch exact-zero behavior, and legacy-config backfill.

## [2.5.0] - 2026-12-05 — Benchmark-Gap Release: Filter Parity With Hand-Tuned References, In-Repo Benchmark Suite, REW Import

### Performance (all measured — see docs/PERFORMANCE.md)
- **Core filter: 3.6x faster, now in the same speed class as the fastest hand-tuned f32 reference.** The settled-state biquad hot path was rewritten: register-resident integrator state, input-only branch-free conditioning, block-end sub-1e-24 flush, and — on the shipped x86-64+FMA tier — an explicit packed-stereo `__m128d` path with a fully fused (2-FMA-deep) algebraically expanded state update. Measured peaking-EQ cost dropped from **10.5 to 2.9-3.1 ns/stereo frame vs the `biquad` crate reference at 2.8-2.9 ns (3.67x slower → 1.03-1.15x, parity class)** — while keeping f64 precision, per-sample coefficient smoothing (measured at 2.96 ns while actively modulating — effectively free), and click-free bypass/topology crossfades the reference does not have.
- **Full-graph throughput ~1.4x across the board** (same all-DSP-on worst-realistic configs as the v2.4.2 independent audit): typical show 8×2 now 463 µs/callback (17.4% of one weak vCPU core), big system 24×8+buses 1,591 µs (59.7%), absolute engine max 64×32+buses 5,759 µs (216%). Compressor: settled knob parameters snapped and hoisted out of the per-sample loop (bit-identical), below-knee path no longer calls `powf` twice per sample; `sanitize_f64`/`sanitize_f32` are branch-free everywhere.
- **Shipped CPU baseline is now x86-64+FMA** (Intel Haswell 2013+ / AMD 2015+; `.cargo/config.toml`). `main()` gates on the feature at startup and exits with a plain-language error box on pre-2013 CPUs instead of crashing. A portable scalar fallback path with identical math stays compiled and test-locked on every target.
- **Equivalence + accuracy tests added:** the packed-SIMD filter path is locked to the textbook TPT recurrence within f32 quantization across all 11 filter kinds; settled filter responses are locked to the analytic (RBJ cookbook) transfer function within 0.05 dB.

### Honest Realtime Envelope
- **Runtime load warning:** when the engine's continuously-measured per-callback cost exceeds 85% of the audio deadline, the console now shows a crimson banner naming the measured load and deadline misses, with the plain instruction to reduce load or move to a faster machine. The engine does not claim the absolute 64×32 configuration fits one weak core — the meter decides, not marketing (docs/PERFORMANCE.md states the same numbers).

### Benchmark Suite Moves In-Repo (closes audit gap)
- Added `engine-check/benches/dsp_core.rs` (criterion): settled and modulating filter micro-benchmarks head-to-head with the `biquad` crate (both topologies), full production-graph benches at the three honest system sizes, and the true-peak limiter bench. CI now runs the engine test suite on Linux and compile-gates the benchmark suite. Anyone can reproduce every performance claim with `cargo bench --manifest-path engine-check/Cargo.toml --bench dsp_core`.

### Room-Tuning Ecosystem
- **REW filter-settings import** (Output EQ workspace → IMPORT REW): paste a REW "Filter Settings" text export (comma or period decimal locales, PK/LS/HS/LP/HP/NO types, OFF/None lines) and it maps onto the zone's 20-band parametric EQ, with a report of applied/dropped filters. Parser lives in the engine (`engine/rew.rs`) with full tests.
- **FIR ceiling raised 4096 → 8192 taps per rail** (64 × 128-frame partitions; convolver latency unchanged at 128 frames ≈ 2.7 ms), with an 8192-tap processing test.

## [2.4.2] - 2026-12-05 — Pro Gain-Staging, True Overload vs Limiter Telemetry & Low-Volume Protection

### Audio Engine & Protection Fixes
- **Separate Active Limiting (`LIM`) from True Overload (`OVL`):** Removed the sustained-GR (`gr_sustain_blocks >= 8`) trigger in `OutputRail` that flashed red `OVL` whenever a protective limiter cleanly absorbed `>= 3 dB` below ceiling; red `OVL` and `Clip Events` now fire strictly on genuine near-`0 dBFS` overloads while active limiting glows amber `LIM` with exact `LIM GR` telemetry.
- **Noise Gate & Low-Volume Safeguards:** Added a `350 ms` hold timer before `Analyzer` closes the Master Noise Gate, clamped master/zone gate thresholds safely (`-80..-20 dBFS`) and standby thresholds (`-85..-40 dBFS`), surfaced `GATE SHUT` / `STBY MUTE` status alerts, and added `audio_profile_rev < 4` self-healing in `load_from_disk()` to rescue extreme (`> -20 dBFS`) gate thresholds.
- **Mixed-Period Shared / Virtual Cable Capture Stability:** Added `effective_capture_ring_ms` so `"shared"` / `"shared-poll"` sources (such as VB-Audio Virtual Cable 10–20 ms bursts) receive a period-safe capture ring floor (`12..24 ms`) under low-latency `shared-ll` render loops without adding delay to WaveRT/Exclusive inputs.
- **Disabled-Limiter Safety Knee Tuning:** Raised `TruePeakLimiter`'s memoryless bypass safety knee slightly to `0.965..0.983` (`-0.31 dBFS`) while keeping `D-1` / `R-1` protection intact.

### Native Console UX & Cleanup
- **Signed Input Preamp/Trim (`0.0 dB` Unity):** Non-loopback `TRIM` / `PREAMP` encoders now present signed gain around unity (`-24.0..+36.0 dB` centered at `0.0 dB`) with pre-fader `PRE` peak readouts and dedicated red strip `CLIP` indicators (`>= -0.15 dBFS`), while preserving `gain_db = 24.0` serialization compatibility.
- **Scroll-Wheel Protection:** Rotary `console_encoder` widgets now require `Ctrl` or `Shift` held during wheel scroll so panel/trackpad scrolling never accidentally spikes Gain, Gate, Width, or Delay parameters.
- **Repository Hygiene:** Removed untracked pre-`v2.3.0` leftovers (`db/`, `next-env.d.ts`, `src-tauri/`, local `release/` outputs) and added `/release/` and `/dist-release/` to `.gitignore`.

## [2.4.1] - 2026-12-03 — v2.4.0 Unified Release, Signal-Chain Fixes & Green CI

### Audio Engine & Console Fixes
- **True-Peak Limiter Clean Headroom:** Adjusted `TruePeakLimiter::soft_ceiling` safety knee from `0.98 * ceiling` to `0.996 * ceiling` (preventing harmonic soft-clipping THD during steady +6 dB overdrive while keeping the `5 ms` lookahead PA punch curve intact), cached `slow_attack_coeff`, and hoisted polyphase FIR history slices.
- **Glitch-Guard Microsecond Tracking:** Switched adaptive capture-ring clean streak tracking (`clean_us`) from truncated milliseconds to microseconds so sub-millisecond block intervals decay reliably after `10 s` of clean pulls.
- **Reference-Pure Default Clarity:** Fixed `ClarityModel::preset("reference-pure")` so `auto_loudness_match` defaults to `false` for true bit-transparent out-of-the-box signal flow.
- **v2.4.0 Merge & Cross-Platform Plumbing:** Fixed ASIO module visibility (`MAX_FEEDS`), synced `render_workspace_dsp` / `render_workspace_routing` latency telemetry parameters, and completed `engine-check` non-Windows cross-check dependencies (`flac-codec`, `winreg`, Win32 features).

### CI & Supply Chain Security
- Added repository [deny.toml](deny.toml) policy (`cargo-deny` licenses, advisories, bans, sources), upgraded `pin-project-lite` (`0.2.18 -> 0.2.19`), and configured `cargo-audit --deny warnings` for both `src-native` and `src-obs-plugin`.

## [2.4.0] - 2026-12-03 — Unified Merge: GitHub v2.1.6 (8-Bus + Per-Speaker DSP) integrated into the Pure-Rust v2.3.0 Console

### Merged from the parallel GitHub line (v2.1.6, `dfa2bce`)

- **8 independent stereo output buses** — `MAX_BUSES` 4 -> 8, `B1..B8` strip sends, Speaker `SRC` bus selector, 1-click `5-BUS PARALLEL SPLIT` preset (`Inputs -> Mixer -> 5+ Output Buses -> Per-Speaker Chain`).
- **Dedicated per-speaker DSP** — `RailDspConfig` / `RailDspProcessor` (Trim, Stereo Width, Gate, Compressor, Clarity) running **before** the per-rail 20-band EQ / Crossover / Amp stages, with the `DSP TARGET:` selector (`MASTER BUS (SHARED)` vs `SPK 1..N`). The engine-side work (params/rail/tests/control) authored under `src-tauri/src/engine/` on the GitHub line was merged into the relocated `src-native/src/engine/` tree (v2.3.0 moved the engine in-tree when the Tauri shell was removed — nothing was discarded).
- **Console UX from v2.1.6** — high-visibility labeled `ON`/`OFF` switches (58x22 pill), `MONITOR`/`SIGNAL`/`SYSTEM` nav spine groups, top-level `Broadcast` tab (OBS Bridge / Recorder / OBS Remote), 4-subtab `Routing`, `[DSP] [EQ] [XOV]` quick-jump buttons, `Speakers` tab rename.
- **Dropped with the web stack (deliberately):** the v2.1.6 app-side touches to `src/`, `src-tauri/` shells and `package.json` were version bumps and web UI touches on stack that v2.3.0 removed by directive — superseded here.

### Merge conflict resolutions

- `render_workspace_dsp` now takes BOTH `engine_dsp_ms` (v2.2.0 honest DSP-load telemetry) and `navigate_to` (v2.1.6 cross-tab quick jumps).
- Versions unified at `2.4.0` (console + engine + OBS plugin + installer).

## [2.3.0] - 2026-12-03 — External-Audit Gap Closure + Pure-Rust Transition (Next.js Stack Removed Completely)

### External audit verified against the real system state

The external remediation plan (written against the v2.1.5 snapshot) was re-verified
finding-by-finding against the actual v2.2.0 code with file:line evidence —
`docs/AUDIT-VS-REALITY.md` holds the full verdict table. 3 findings were already
closed by v2.2.0 (stale), 8 were genuine; all genuine gaps are fixed here.

### D-1 — Out-of-the-box protection ON (was: limiter off by default)

- Console zone + master limiter defaults `false -> true` at `-0.3 dBFS`; `ProtectionProfile::default()` now `enabled: true` (mandatory rail, min HPF 20 Hz, ceiling cap -0.2 dBFS) — `rail.rs` already forced the limiter through this profile, so fresh sessions could not send above-ceiling signal even with the flag off.
- Session migration rev 3 re-arms limiters on existing sessions (the only escape hatch remains the explicit `commissioning_override`).
- Clean-unity reset no longer disarms the master limiter; the `-1.0 dBFS` ceiling drift on reset (boot default was -0.3) is fixed.
- New tests: engine defaults (`audit_d1_out_of_the_box_defaults_are_safe_on_both_sides` — forced rail limiter even with the zone flag off), console/engine defaults agreement, clean-reset protection, zone factory protection.

### Q-1 — Reference-pure default signal path

- `ClarityModel::default()` is now `reference-pure` (bit-transparent boot). "CLEAN PUNCH" remains a 1-click preset — punch comes from the v2.2.0 PA curve, not from colouring the default session.

### LAT-1/4/6 — Honest latency telemetry (the audit's biggest real gap)

- All console latency readouts (header OLED, Overview DSP tile, DSP panel) now render the ENGINE-REPORTED path latency (`status().reported_latency_ms` = render period + always-on 5 ms rail lookahead). They previously guessed "0.0 ms" from UI flags while the engine ran 5 ms rail lookahead.
- Per-strip `IN LAT` (ring occupancy + device estimate) on every channel-strip OLED and in Path Processing — the previously dead `FastMeters.channel_latency_ms` telemetry is now rendered.
- "Zero-Latency (0.0 ms DSP)" toggle relabeled `Stream ZL (PA rails stay 5 ms LA)`; the online toast reports the real engine-path latency.
- Desktop-loopback disclosure in the DSP panel: loopback adds ~1 OS period (~10 ms) before the DSP path; the alignment pointer (IN DELAY) is shown.
- **IN DELAY knob (0-250 ms) ported to the native console** — the engine's per-strip dual-tap crossfaded alignment delay existed since v2.2.0 but the knob lived only in the (now removed) web UI.

### LAT-3 — Cushion logic made pure & tested

- `cushion_after_underrun` / `cushion_after_clean_pull` extracted as pure functions (+4 ms/underrun capped 16 ms; -4 ms after 10 s clean pulls) with a dedicated unit test; the dead `db/hkm-state.json` test block was removed with the web state file.

### Pure-Rust transition — Next.js removed completely

The repository is now a **pure Rust project**: one native binary, zero WebView2,
zero in-console HTTP/WS server, zero JavaScript.

- **Removed completely:** `src/` (Next.js web console + HTTP API), `src-tauri/` (Tauri WebView2 shell, local API server, secret provisioning), `public/`, `prisma/`, `db/`, `mini-services/audio-ws` (bun WebSocket companion relay), `mobile-app/` (Capacitor companion), all web configs (`next.config.ts`, `tsconfig.json`, `tailwind.config.ts`, `postcss.config.mjs`, `components.json`, `eslint.config.mjs`, `bun.lock`, `package.json`, `.env*`, `Caddyfile`), the Node scripts (`prepare-desktop.mjs`, `fetch-bun-server.mjs`, `make-icons.mjs`, `bump-version.mjs` -> pure-shell `scripts/bump-version.sh`), and sandbox-import artifacts (`.zscripts/`, `examples/`, `tests/*.sh`, `agent-ctx/`, `download/`).
- **Engine moved in-tree:** `src-tauri/src/engine/` -> `src-native/src/engine/` (compiled straight into the console binary; `#[path]` include removed); icons moved to `src-native/icons/`; `engine-check/` retargeted; OBS plugin doc references updated.
- **Honest consequence documented:** the mobile FOH companion is gone with the web API it depended on — removed rather than left broken; a pure-Rust companion server is the only honest path back (README + AUDIT-VS-REALITY).
- **CI:** web lint job removed; Rust job keys on the real lockfiles; new `security` job (cargo-deny + cargo-audit on both shipped lockfiles) closes audit H-5; new `engine-portability` Linux check.
- **Release pipeline:** Node/Bun steps removed; installer signing uses `cargo install tauri-cli --locked` purely as a Minisign/Ed25519 signer utility (build-time tool only — the shipped binary remains zero-Tauri/zero-JS; the pure-Rust updater's `minisign-verify` check is unchanged).

## [2.2.0] - 2026-12-03 — Full Signal-Path Audit: PA Punch, Real EQ/Crossover Controls, Zero-Creep Input Latency, Pumping Eliminated

### Final Amplification / Punch (the "no punch vs a real power amp" fixes)

- **Full-scale output ceilings:** default limiter ceilings raised `-1.0 -> -0.3 dBFS` (master + every zone amp + ProtectionProfile cap aligned `-0.5 -> -0.2 dBFS`). The old policy, combined with a hidden `x0.985` engine-internal margin, hard-capped the DAC at ~`-1.14 dBFS` — ~12% of full-scale voltage silently forfeited before the power amp ever saw signal. The hidden `x0.985` margin is removed (the tanh soft-knee already prevents overshoot).
- **PA rails always run the 5 ms lookahead mastering curve:** the old zero-latency limiter mode reacted AFTER the first half-cycle of every kick/snare attack was already shaved — the literal definition of missing punch. 5 ms of feed-forward delay is inaudible on a PA feed; `reportedLatencyMs` and `GraphValidator` now honestly report it.
- **Punch envelope retune:** limiter hold is mode-aware (18 ms in zero-latency mode for 55 Hz ripple-free bass; 5 ms in lookahead mode), and the slow-release envelope dropped from `2.2x release (capped 260 ms)` to `1.5x (capped 150 ms)` — brief peaks now recover BETWEEN hits at music tempos instead of holding the whole mix down ~200 ms per hit.
- **Per-zone limiter release (`limiterReleaseMs`, default 90 ms):** rail limiters no longer share the master limiter's exact time constants; the Amp Rack exposes a release control (35..500 ms).
- **Master BUS OUT clamp extended to +12 dB** (was +6 in the engine while the UI knob went to +12 — the top half of the knob was dead).
- **CLIP LED now lights on sustained gain reduction** (>=3 dB held >=21 ms) — the old LED only lit at -0.2 dBFS peak, so 8 dB of steady limiter riding showed as "clean".
- **SuperBass sub cushion** no longer compresses the sub band while the boost is idle, and its knee moved `-1.9 -> -0.9 dBFS` headroom.

### EQ / Crossover — Real Controls

- **REAL bypass for cut-type EQ bands (was cosmetic):** the 20-band zone EQ only zeroed `gain_db` on BAND OFF / zone EQ BYPASS — highpass/lowpass/notch/allpass bands kept filtering (gain is unused by design in cut types). Bands now crossfade through the true bypass path (mirroring the master chain), fixing both the per-band OFF toggle and the zone-level EQ BYPASS switch.
- **Full 15-slope crossover library in the UI:** the engine implements 6-48 dB/oct Linkwitz-Riley/Butterworth/Bessel (BW6..BS48) — all real & tested — but the UI exposed only LR12/LR24. The Crossover Rack now offers all 15, preserves them on session hydration (the old normalization silently rewrote any non-LR12 slope to LR24), and warns that LR12 is not phase-coherent across a 2-way split (invert the high rail).
- **Knob ranges aligned to engine clamps:** EQ Q `0.3-14 -> 0.2-18`, HPF cutoff max `4k -> 12k`, LPF min `80 -> 40 Hz`, master CEILING range `-12..0 -> -12..-0.3`, rail CEILING to `-24..-0.2`, RELEASE min `10 -> 40 ms`.
- **Honest help desk:** removed claims of a 31-band GEQ sub-view and a standalone MATRIX module that don't exist (both remain engine-real, UI-pending).

### Input Latency — Zero-Creep, Aligned, Measured

- **Glitch-guard cushion now decays:** after any underrun a feed's prebuffer gate grows +4 ms (max 16 ms) and STAYED there forever — one transient OS stall permanently raised that input's latency while other inputs stayed put (inputs drifted apart mid-session: "sometimes some inputs come with latency"). After 10 s of clean pulls it now shrinks back -4 ms per step.
- **Per-strip input delay compensation (`inputDelayMs`, 0-250 ms):** dual-tap crossfading `DelayLine` per strip (pre-preamp) with a new IN DELAY knob in the channel editor — delay fast sources (ASIO-direct mics) to match slower feeds (loopback/process-loopback/virtual cable) so all inputs land on one timeline.
- **Live per-channel input latency telemetry:** the render thread publishes ring occupancy + a device-side open-time estimate per feed; the console shows a live "IN LATENCY" readout per channel (amber when > 20 ms). 0.0 ms = ASIO-direct.
- **Process loopback uses the device-minimum buffer first** (old attempt order requested 20 ms first — structurally lagging loopback 20-40 ms behind mic paths).
- **SRC staging latency cut ~2 ms** for mismatched-rate devices (staging chunk `128 -> 32` frames).
- **ASIO-primary WASAPI feeds are prebuffer-paced** (8 ms gate, no more 0-10 ms occupancy sawtooth jitter) and all pacing targets in ASIO mode now agree on one 8 ms figure (ring PLL target, prebuffer gate, overrun trim).

### Pumping Eliminated (zero quality loss from gatekeeping)

- **Single-limit guarantee:** the master limiter now ALWAYS defers to per-rail limiters whenever any physical rail exists. The old all-or-nothing rule silently re-engaged the master limiter (identical 80 ms constants) whenever ONE zone had its limiter off — two cascaded duckers = audible double-duck. Every rail limiter instance, enabled or not, still applies the non-defeatable memoryless DAC safety ceiling.
- **Loudness-match / limiter feedback loop severed:** the clarity auto-loudness trim froze its boost side at unity whenever a true-peak limiter runs downstream (the old loop: limiter ducks -> trim boosts +1.9 dB -> limiter ducks more = whole-program 0.3-1 Hz breathing).
- **Web default clarity = CLEAN PUNCH:** `studio-clarity` ships glue 0% and loudness-match OFF (matching the native app) instead of 3 parallel glue comps + loudness-match + 2 limiters fighting over the same peaks.
- **80 Hz sidechain HPFs on channel-strip and FX-pedal compressors** (master/mix-bus already had them) — bass-heavy channels no longer modulate full-band gain at note rate.
- **AFS notch deepening is slew-limited** (1.5 dB per retrigger instead of hard -3 dB steps — no more "wa-wa" hollowing on held notes).
- **Service presets de-stacked:** Youth limiter release `35 -> 90 ms`; comp makeup trimmed (3.5 -> 2.0 / 2.0 -> 1.5 dB) so comp+makeup peaks stop slamming straight into the limiter.

## [2.1.6] - 2026-12-03 — 8-Bus Parallel Architecture, Per-Speaker DSP & Switch/Tab UX Overhaul

### Architecture & DSP
- **8 Independent Stereo Output Buses:** Upgraded `MAX_BUSES` from `4` to `8`, added `B1..B8` strip sends, Speaker `SRC` bus selector, and a 1-click `5-BUS PARALLEL SPLIT` preset for independent parallel speaker/zone routing (`Inputs -> Mixer -> 5+ Output Buses -> Per-Speaker Chain`).
- **Dedicated Per-Speaker DSP:** Added `RailDspConfig` / `RailDspProcessor` running per-speaker Trim, Stereo Width, Gate, Compressor, and Clarity **before** the per-rail 20-band EQ, Crossover, and Amplifier stages, with a `DSP TARGET:` selector (`MASTER BUS (SHARED)` vs `SPK 1..N`) in the DSP workspace.

### Console UI & Navigation
- **High-Visibility Labeled Switches:** Upgraded `console_led_switch` from `38x19` to a `58x22` rounded pill with explicit bold `"ON"` / `"OFF"` labels, `PointingHand` hover cursors, tooltips, and higher-contrast tactile buttons (`console_tactile_button_sized` and `console_sub_tabs`).
- **Reorganized Navigation & De-clumped Workspaces:** Grouped left nav spine into `MONITOR` / `SIGNAL` / `SYSTEM`, promoted a dedicated top-level `Broadcast` tab (`OBS Bridge`, `Studio FLAC/WAV Recorder`, `OBS Remote`), focused `Routing` into 4 clean subtabs (`Patchbay`, `N x M Matrix`, `Room Cal`, `Diagnostics`), and added clearer `MUTE`, `STANDBY`, `LIMITER`, `POL Ø` labels and `[DSP] [EQ] [XOV]` quick-jump buttons.

## [2.1.5] - 2026-12-02 — External Audit Remediation & Low-Latency IAudioClient3 Overhaul

### Security & Safety (`HKM-001`..`HKM-015`, `N-1`..`N-5`, `R-1`, `M-2`..`M-5`)

- **Dedicated Non-Destructive Cue/PFL Bus (`HKM-001`):** Pressing `PFL` on any channel or Mix Bus now routes pre-fader audio cleanly into a dedicated Cue/PFL monitor bus (`out.cue` + configurable Cue/Headphones render endpoint) leaving the Main PA bit-identical. Destructive Solo-In-Place is separated behind an explicit `SIP ARM` guard (`sip_mode_armed`, labeled `SIP!`).
- **4 Stereo Mix Buses + 4 Mute Groups (`HKM-002` / `F-1`):** Added 4 pre-allocated stereo Mix Buses (Subgroup -> Main L/R or Aux -> Output Rail) with bus compressor, pan, fader, PFL, Matrix bus sends, and 4 global Mute Groups alongside existing VCAs.
- **Hard-Ramp Emergency Mute <= 3 ms (`HKM-005`):** Replaced the 15 ms exponential smoother fade during Emergency Mute with a dedicated `3.0 ms` linear click-free hard gate reaching `<-60 dB` within `3.0 ms` across PA, Matrix, Aux, and Stream buses.
- **Opt-In Brickwall Limiters, Memoryless Anti-Clip Guard & Zone ProtectionProfile (`HKM-004` / `R-1`):** Master and Zone brickwall limiters now default **OFF** (`limiter_enabled: false`) so power amps run with unthrottled dynamics; a memoryless `0.96 -> 0.982` DAC safety ceiling (`TruePeakLimiter::soft_ceiling_range`) prevents harsh digital clipping and Windows Shared Mode `CAudioLimiter` (`-0.14 dBFS`) pumping without any envelope attack/release ducking. Added per-zone `ProtectionProfile` enforcement for mandatory HPF and capped limiter ceiling + protection-safe snapshot recall (`F-2`).
- **Full-Range 20 Hz Input Default & Zero-Ducking `"CLEAN PUNCH"` (`HKM-003`):** Hardware inputs now default to `20 Hz` HPF (true `20 Hz – 20 kHz` range); removed negative sustain pull-down and aggressive K-weighted vocal AGC ducking (`[-3.5 dB]` -> capped neutral) in `ClarityKitchen`; added `"CLEAN PUNCH"` as the native console default preset (`focus 38%`, `air 22%`, `deep bass 32%`, `glue 0%`, `de_mud 0%`, `space 0%`, zero ducking) while `EngineConfig::default()` stays pure flat (`reference-pure`); added one-time `audio_profile_rev = 2` session migration.
- **Production `GraphValidator` & Fault-Latched Panic Fence (`HKM-006`, `N-1`, `M-2`):** Wired `GraphValidator::validate` into `NativeEngine::start` and `apply_config` (blocking self-loopback & NaN/Inf configs, catching discrete channel overlaps in `compute_routes`); added configurable Center/LFE split (`center_lfe_xover_hz`); upgraded panic fence (`process_period_guarded`) to reset graph state, latch `fault_latched` to silence, and require explicit operator `RE-ARM ENGINE`.
- **Safe Failover Policy (`HKM-007`):** Removed silent hijacking of the Windows OS Default Speaker when a chosen output fails; now fails safely to silence + operator alarm unless an explicit `failover_endpoint_id` or opt-in `allow_default_failover` is configured.
- **Low-Latency `IAudioClient3` & `0x888900xx` Capture Hardening (`M-5`):** Added `IAudioClient3` WaveRT shared low-latency initialization (~3 ms periods), `AUDCLNT_STREAMOPTIONS_RAW`, 5-stage capture init ladder (handling `0x88890008` / `0x88890017` / transient busy errors), adaptive `4–8 ms` capture sync cushions, and bounded WASAPI render queue depth.
- **Compressor & Preamp Semantics (`HKM-011`, `HKM-012`):** Disabled implicit auto-makeup by default on channel strips so compressor ratios match textbook static curves; exposed strip compressor Attack, Release, and Makeup; fixed `InputChannel::default().gain_db` to `24.0` (`0 dB` unity).
- **Credential & Legacy Stack Hardening (`HKM-008`, `HKM-010`, `N-3`, `M-3`, `N-5`):** Encrypted persisted `obs_password` at rest using Windows DPAPI (`CryptProtectData`/`CryptUnprotectData`); provisioned per-launch CSPRNG `HKM_DESKTOP_SECRET` in Tauri launcher; removed unauthenticated `Origin` desktop auth bypass in `mini-services/audio-ws`; authenticated & field-allowlisted `/api/remote/session`; redacted credentials on unauthenticated GET.
- **SHM Safety & Validation (`L-4`, `N-4`):** Added `SAFETY` invariants and strict header/channel/capacity/bounds validation in `obs_shm.rs` and `src-obs-plugin/src/shm.rs`.

## [2.1.4] - 2026-12-02 — Adaptive Multi-Display Console Layout & Scrollable Workspaces

- Responsive multi-DPI/multi-resolution layout (`840x520` minimum, `ScrollArea` across `CentralPanel`, dynamic strip bays with zero arbitrary 4/6-item truncation, adaptive broadcast cards).

## [2.1.3] - 2026-12-02 — Native OBS Source Plugin & Lossless FLAC Recorder

- Added lock-free named Shared Memory bridge (`Local\HKM_Broadcast_Audio_v1`) + native 64-bit OBS Studio source DLL (`src-obs-plugin/`); added pure-Rust streaming 24-bit/16-bit lossless FLAC recording in `recorder.rs`.

## [2.1.2] - 2026-12-01 — Virtual Cable Protection & Multichannel Hardening

- Protected virtual cables from isolation mutes and accidental 16ch 5.1 expansion; hardened WASAPI fallback paths.

## [2.1.0] - 2026-12-01 — Pure-Native Console v2 (`src-native/`), Studio WAV Recorder & OBS WS v5

- Introduced `hkm-console-v2` pure-Rust `egui` GPU console directly embedding the shared DSP engine (`src-tauri/src/engine/`).

## [Unreleased] — Native Routing, DSP, and Console Audit

### Changed

- Replaced name/order-based playback selection and simulated or inferred
  connectors with current OS-enumerated endpoints and exact Windows jack
  metadata. Stale jack assignments are metering-only in the native engine;
  the default Main PA follows the selected endpoint or OS default.
- Reworked the persistent signal-flow dock and console menus from numbered
  stages into Mixer, DSP, EQ, Crossover, Amplifiers, and Patchbay modules.
- Aligned Tauri's development-server probe and local-server capability with the
  configured port 3900; the embedded production server remains on its
  allowlisted loopback port range.
- Matched output EQ plots to the native TPT-SVF filter model and sample rate.
  Output crossovers now expose LR12/LR24; legacy BW18 values migrate to LR24,
  and an invalid collapsed passband mutes its rail.
- Added bounded +1 dB sub-zone bass voicing controls that require an enabled
  crossover passband and rail limiter. They do not model cabinet excursion or
  speaker thermal limits.

### Documentation

- Reconciled the routing, latency, FX, and README descriptions with the current
  Rust/WASAPI engine. Older version entries below remain release-history
  snapshots and do not describe the current implementation contract.
- See [Dashboard Audio Routing Audit](docs/DASHBOARD-AUDIO-ROUTING-AUDIT.md),
  [Physical Output Routing](docs/DISCRETE-JACK-ROUTING.md), and
  [Audio Latency](docs/AUDIO-LATENCY.md).

## [1.4.2] - 2026-11-29 — Live-Service Audio Stability & Zero-Restart Self-Healing Engine

### Added

- **Zero-Restart Self-Healing Audio Watchdog (`LiveAudioEngine`):** Runs an unthrottled 1-second Web Worker heartbeat (with automatic fallback timer) whenever the engine is live. Automatically detects and recovers in-place from:
  - `AudioContext` suspensions / OS interruptions (`onstatechange` + auto-resume + full context rebuild after 3s).
  - Chromium / WebView2 hardware audio clock freezes (`ctx.currentTime` stall detection after 2s — rebuilds `AudioContext`, DSP graph, channel strips, and output router seamlessly without restarting the app).
  - Non-finite (`NaN` / `Infinity`) DSP buffer poisoning (instant clean graph reset before IIR filters can latch permanently silent).
  - Live `MediaStreamTrack` disconnects (`track.onended` + dead-stream eviction and automatic re-acquisition on `live-mic` and `specialized-interface` inputs).
  - Disconnected speaker output sinks (automatic failover to the next available physical speaker on `devicechange`, plus automatic resume of paused aux/stream `HTMLAudioElement` sinks).
  - Manual **Audio → Re-Sync Audio Path (Zero Restart)** operator escape hatch in `AppMenuBar`.
- **Rust Native WASAPI Auto-Reconnect (`src-tauri/src/win_audio.rs`):** Both process-loopback capture (`capture_pump`) and native shared/exclusive RAW output (`raw_output_pump`) now run inside self-healing reconnect loops with bounded backoff (`250ms–1000ms`) instead of exiting permanently on `AUDCLNT_E_DEVICE_INVALIDATED` (HDMI wake, USB plug/unplug, default device switch, or sample-rate reset). Exclusive WASAPI failures mid-service automatically fail over to shared low-latency output rather than going silent.
- **Anti-Background-Throttling & Live-Service Awake Protection (`src-tauri/src/lib.rs`, `useAudioEngine.ts`):** Disabled WebView2 background timer throttling and occluded-window renderer backgrounding so minimizing HKM behind ProPresenter/OBS never stalls audio; added Windows `SetThreadExecutionState` system-awake protection + browser `navigator.wakeLock` while live.

### Fixed

- **Fail-Open Standby & Noise Gates While Backgrounded (`TelemetryAnalyzer`):** Immediately releases `standbyGateGainNode` and `gateGainNode` to unity (`1.0`) whenever the console window is hidden or main-thread timers stall (`> 1.0s`), preventing browser background throttling from ever locking the sanctuary PA behind a closed gate.
- **NaN-Proof AudioWorklets & WASAPI Sample Decoding:** Sanitized all floating-point audio samples and envelope/ring-buffer states in `desktop-loopback-worklet.js`, `raw-output-tap-worklet.js`, `fx-worklets.js`, `audioUtils.ts`, and `win_audio.rs` so corrupt driver frames can never poison filters or gates silent.

## [1.4.1] - 2026-11-29 — Live Input & Output Audio Path Reliability Fix

### Fixed

- **FX Inserts Rack Air-Gap Silence (`ChannelFxRack`):** Fixed a critical WebAudio routing break where enabling a channel's FX Rack with `0/12` pedals engaged (or after pedal teardown) crossfaded `dryGain` to `0` while `wetGain` had no upstream wire — muting channel output to the Master Bus while the pre-FX input meter still showed live signal. Added a unity passthrough wire (`input -> wetGain`) on attach/teardown and kept `dryGain` at unity until at least one pedal engine is actively engaged.
- **Master PA Speaker Output Auto-Engagement & Unity Level (`OutputRouter`, `useAudioEngine`):** Starting the audio engine via any path (`START AUDIO`, source switch, hardware port bind, or desktop bridge) now automatically enables live speaker monitoring (`PA ON` / `MON ON`) at `0 dB` unity instead of leaving `monitorGain` silently muted at `-9 dB`.
- **Virtual Cable Output Hijack & Loopback Protection (`useHardwareManager`, `OutputRouter`, `TraceableOutputPatchbay`):** Excluded virtual cables (`VB-Audio CABLE Input`, `CABLE In 16ch`, `VoiceMeeter`) from physical 5.1/7.1 multi-jack probing, aux zone sinks, and discrete jack routing. Added startup auto-heal to route Master PA directly to real physical speakers and clear loopback stream sinks when virtual cables are present, and prioritized physical speakers in `AUTO-PATCH`.
- **Live Input Audio Capture & Pre-Fader Metering (`SourceCaptureManager`, `StageMixingConsole`, `useAudioEngine`):** Fixed telemetry freeze when switching/unmuting channels, added resilient `getUserMedia` fallback constraints for mono mics and virtual cables, added direct `START AUDIO / LIVE` + latching `PA ON / PA OFF` hardware controls with active speaker readout on `StageMixingConsole`, and excluded virtual cable inputs from false physical-mic acoustic loopback warnings.

## [1.4.0] - 2026-11-29 — Real-World 6-Stage Signal Flow, 20-Band Per-Output EQ & Slim Hardware Console Strip

### Added

- **Interactive Master Signal Flow Blueprint (`SignalFlowCanvas`) & Persistent 6-Stage Chevron Spine (`SignalFlowPipelineBar`):** Replaced the 16-tab sidebar with one canonical real-world sound system pipeline (`Signal Flow` | `1 Mixing & Inputs` ➔ `2 DSP Processing` ➔ `3 Equalization` ➔ `4 Crossover` ➔ `5 Amplification` ➔ `6 Speakers`). Clicking any hardware rack unit in the blueprint jumps directly to that stage and output rail.
- **Per-Output Real-Time WebAudio DSP Engine (`OutputRailChain`):** Every independent output rail (`Output 1 Main`, `Output 2 Subwoofer`, `Output 3 Midrange`, `Output 4 Fill`, `Output 5 Delay`, plus unlimited user-added outputs) now runs its own real-time WebAudio chain: **20-Band Parametric EQ** (`20x BiquadFilterNode`, `31 Hz–20 kHz`) ➔ **Independent HPF + LPF Crossover** (`LR24` / `BW18` / `LR12`, enabling true bandpass on Midrange and subsonic+LPF on Subwoofers) ➔ **Power Amplifier** (`DelayNode`, peak `DynamicsCompressorNode` limiter, gain/polarity/standby/mute) ➔ **Per-Output Live Analyser** (RMS, Peak, Clip LED, Limiter GR).
- **20-Band Precision Per-Output EQ Rack (`StageOutputEqRack`):** Full-width interactive SVG frequency response curve (`31 Hz–20 kHz · ±18 dB`), 20 single-row vertical EQ faders (double-click to zero), selected-band surgical parametric inspector (`FREQ`, `GAIN`, `Q WIDTH`, filter shape, `BAND ON/OFF`), and `Copy EQ to…` across outputs.
- **Per-Output Crossover & Power Amplifier Racks (`StageOutputCrossoverRack`, `StageOutputAmpRack`):** System-wide multi-output crossover band overlay with 1-click role templates, plus dedicated per-output rack Power Amp units with live VU meters, limiter GR indicators, delay in `ms` & meters, polarity invert, standby, and mute.
- **Traceable Output Wiring Patchbay (`TraceableOutputPatchbay`):** Single source of truth for output routing with color-coded Bezier patch cords, hover-to-trace isolation, live animated signal-flow dashes, 2-step click-to-wire, 1-click unplug, and `AUTO-PATCH` across physical devices and discrete 5.1/7.1 PCIe sound card jacks.
- **Slim Fixed Real-Console Channel Strip + Active-Only Input Tabs + Dedicated FX Inserts Bay (`StageMixingConsole`):**
  - Top tab bar illuminates only currently available/connected inputs (empty slots stay collapsed inside the `N Inactive` bind popover).
  - Slim (`216px`), fixed, unscrollable cobalt-blue beveled hardware channel strip with an extra-long `0.25 dB` precision fader (`+10` to `-∞` calibrated scale ticks), parallel neon-green tube meter + segmented LED ladder, backlit silicone switch bank (`MIC/LINE/INST`, `+48V`, `PAD`, `Ø`, `SOLO`, `MUTE`), dual-LED pan indicator, and bottom recessed sage LCD readout.
  - Matching slim `MAIN SUM` strip, fixed `KNOBS & PORT` rack (`PREAMP`, `HPF`, `PAN`, 3-band tone EQ, `MID HZ`, `GATE`, `COMP`, `DCA`), and a permanently docked right-hand `FX INSERTS BAY` with zero overlap.

### Removed

- **17 Duplicate / Conflicting Workflow Files Removed (Single Source of Truth):** Deleted `ConsoleLeftPanel`, `ConsoleRightPanel`, `CentralDspChainView`, `ConsoleInstrumentDeck`, `DspEngineModule`, `StereoGraphicEqModule`, `ActiveCrossoverModule`, `InputSourcesDrawer`, `LivePatchbayDrawer`, `OutputDestinationsDrawer`, `UniversalRoutingModule`, `SpeakerZonesModule`, `Sidebar`, `MasterPreviewDock`, `MicrophoneIntelligenceModule`, `InstrumentIntelligenceModule`, `VirtualDiBassModule`, and `StageInputRack` (-10,700+ net lines removed). Secondary utilities (`Presets`, `Livestream / OBS`, `Recorder`, `Feedback RTA`, `Acoustics`, `Soundcheck`, `AI`, `MIDI`, `Hardware`, `Help`) remain cleanly accessible from **Signal Flow & Tools**.

### Fixed

- Guarded non-finite / `null` numeric telemetry and fader values (`toFixed` crash containment and React controlled `<input>` null-value warnings).
- Fixed per-channel telemetry index lookup (`telemetry.channelLevels[ch.index - 1]`) and optional `fxRack` guards.

## [1.3.0] - 2026-11-27 — The Bolted Deck & the Reference Bay: a physical console

### Changed

- **The center panel is now a bolted DECK — a distinct physical surface.** A machined border rail, a unique near-black brushed-metal background (stronger specular edge, vertical brush lines), a deep drop shadow and **four recessed Phillips screws at the corners** set the center processing surface apart from the two side panels — it reads as the console's master section bolted into the chassis, not another card on the same screen.
- **The Input Bay was rebuilt to the reference console panel.** The redundant channel tab rail (a second, thinner copy of the same focus controls) is gone — the bay rows are the single focus surface. Each row is now a real channel strip: **number badge with solo/mute LEDs**, name + live RMS readout, **twin thin vertical segmented LED ladders (RMS + PEAK, green→amber→red)**, a **machined preamp-gain position knob** (ring color = MIC/LINE/INST domain), the mix-bus assign LEDs, and beveled **M / S keys**. Zero instruction text survives ("OPEN SLOT — tap to assign…" is now an `OPEN SLOT · PATCH` key with the sentence on hover; per-row source/mode/gain text moved to tooltips).
- **A physical-hardware CSS kit** (`hw-deck`, `hw-screw`, `hw-engraved`, `hw-led-track`/`hw-led-seg` LED ladders, `hw-knob-face`, `hw-fader-cap` with center guide line, `hw-fader-slot`, `hw-key` beveled keycaps, `hw-lcd` recessed readouts, `hw-lamp` LED jewels) is applied across the console: the main faders and channel strips got **glossy 3D caps in milled slots**, knobs got **brushed-metal faces with specular highlights**, smooth meter bars became **discrete LED segment ladders**, flat buttons became **beveled keycaps**, and labels became **engraved silkscreen**. Light themes get matched overrides; `prefers-reduced-motion` kills all lamp transitions.
- **Every module swept again for text — the strict "text is for labelling only" rule, enforced.** All 16 module dashboards plus every drawer, dock, modal and bar were re-audited: instructional sentences became operation keys or LED status chips with the full text on hover; advisory paragraphs became engraved chips (`DIST 10–15 CM · HPF 110–130 HZ · RF HW PAIRED`); AI quick-questions became silkscreen keys (`MIC CLARITY`, `BASS HUM`…) that still send the full question; empty-state prose became LED states (`NO EVENTS`, `NO INPUTS · RESCAN`, `NO OUTPUTS · RESCAN`, `NO DATA · MEASURE`); long card headers became console silkscreen (`DSP LOAD`, `HEADROOM`, `ENGINE`, `CLOCK STATUS`, `BUS MATRIX · PATCHBAY`, `MULTITRACK RECORDER`).
- **The chrome got the same treatment**: the top-bar tagline became a nameplate (`HKM MASTER CONSOLE`), TOOLS lost its inline BPM readout (it lives in the popover's TAP tool), the LOCK pill became a **latching LOCK key with LED** (no more UNLOCKED/LOCKED label swap), preset recall shows short names with the full name on hover, and `CONFIRM RESET?` became `CONFIRM ?`.

### Removed

- **The Help Desk nav tab.** The manual lives in the menu bar only (**Help → Help Desk — Operation Manual…**), the way real consoles keep the manual off the surface; the first-run rail's HELP DESK chip became an icon-only key. The module itself is unchanged and still deep-links from every dashboard (SETUP GUIDE / GUIDE / WORKFLOW keys).

### Fixed

- Stale Turbopack CSS cache could serve an older stylesheet after rapid edits (dev-only; noted during verification).

### Functionality preserved

Design/layout only — every handler, state machine and data flow is untouched (the bay rows keep the exact focus/M/S/assign semantics and level-data paths; the tab rail was a duplicate surface). Verified: ESLint **0 errors**, TypeScript **0 errors**, and a full browser sweep of all 16 modules + both side panels + both tabs + drawers (no layout breakage, no console errors; all surfaces render label-only text).

## [1.2.0] - 2026-11-27 — The Help Desk & the De-Texted Console: a Real Surface, a Real Manual

### Changed

- **Every dashboard is now operation-first, like a physical console surface.** A full audit of all 16 module dashboards found paragraphs, numbered checklists and instructional sentences sitting on the mixing surfaces — the things real consoles never print on the metal. All of it is now operational: **LED status chips** (with the full sentence preserved on hover tooltips), **engraved capability chips** (e.g. `APP CAPTURE · NO VIRTUAL CABLE · MAIN DSP BUS`), **operation keys** where text used to describe an action, and **compact empty states** with a status LED instead of placeholder prose. The worst offenders — the Livestream OBS 4-step setup article, the Band module's DI ground-loop checklist, the Hardware module's capture-method bullet lists, the Acoustics prose analysis and room-tuning checklist — are all transformed. Text remains on surfaces **for labelling only**, per real console silkscreen practice (short, uppercase, engraved).

- **New HELP DESK module (nav tab + Help menu): a comprehensive operation manual, off the surfaces.** Everything removed from the dashboards is organized into a searchable, categorized field guide — Quick Start, Input Conditioning & Channel Strip, DSP Chain, Console Deck phases, Feedback, Acoustics/REW workflow, Speakers, Routing, Microphones, Band/DI practices, Virtual DI string-scale fundamentals, Livestream/OBS setup, Recorder, Sound Check, Presets/Cues, AI Engineer authority model, System Audio Bridge methods, MIDI control surfaces, Keyboard Shortcuts and a Sunday-morning Troubleshooting FAQ. Any dashboard can deep-link into a topic (GUIDE / SETUP / WORKFLOW keys); the menu bar's Help menu opens it too.

- **The first strip card got its width back.** The INPUT CONDITIONING card (first column of the DSP signal chain) was stuffed thin after consolidating the whole input strip into it. The left panel was narrowed (272→228px, 300→256px @2xl) and the chain grid now gives the strip column a 1.4fr share (~187px at 1600px wide) — the **fader keeps real console proportions** (full-height, calibrated tick ladder), the gain arc now sits **beside the PREAMP knob** the way consoles pair a meter with its trim pot, and the connector badge/range note collapsed into engraved labels with tooltips. The routing overlay seams were re-flowed for the new column geometry.

- **New operational controls where advice used to be**: the Virtual DI's string-scale note is now a **4-STR / 5-STR key group** that actually sets the Subsonic HPF (40 Hz / 32 Hz) with a live readout; the Band module's DI advisory paragraph became a **GND LIFT REC / HUM / DI CLEAN LED row** plus a collapsed **RIG NOTES (n)** note key; the Presets diff inspector became a **live-vs-target readout with per-parameter change LEDs**; the Recorder's stem-lane placeholder sentence became a **live 24-segment LED ladder** driven by channel telemetry; the welcome banner is now a single-line **status rail** with LED step chips.

### Fixed

- **A literal `\n` artifact** rendered inside the Hardware module's capture-method chip row (stray escape from a prior edit) — removed.
- **Canvas label collision** in the Virtual DI low-end scope: the "FILTER CURVE PREVIEW (ENGINE STANDBY)" legend overlapped the XOVER label at the top of the graph; it now renders bottom-right.
- **Pre-existing type error** (`title` receiving `string | null | undefined`) in the Hardware module status line — normalized to `?? undefined`.

## [1.1.5] - 2026-11-26 — One Input Strip, Zero Duplication: the Channel Bay

### Changed

- **The left input panel no longer repeats the central strip.** The old "super input strip" duplicated the Central DSP Chain's INPUT CONDITIONING card control-for-control (preamp knob, 48V/PAD/Ø, fader, mute) — two places to look, two places to forget. Every per-channel control now lives **exactly once**, in the INPUT CONDITIONING card: the **INPUT SOURCE selector (MIC / LINE / INST)** moved in at the top of the column, joined by the input-domain silkscreen badge (**MIC XLR / LINE TRS / INST 1MΩ**), the mode gain-range note, a **SOLO key beside ACTIVE**, and the **MIX BUS assign keys (MAIN PA / STREAM / SUB)** below the fader. The preamp knob and gain arc are now **mode-aware** — they re-scale to the selected domain's silkscreen range (MIC +0..+60, LINE −12..+12 trim, INST +8..+55), and the arc position follows the mode range instead of a fixed 0..60.

- **The freed left-panel space became the CHANNEL BAY — the whole input bank at a glance.** One live row per channel: channel number chip with mute/solo state LEDs, name + hardware source label, live RMS readout, an animated horizontal meter with peak-hold tick, the input-mode badge, preamp/fader position, and three mix-bus assign LEDs — plus quick per-row **M/S (mute/solo) keys** and click-anywhere-to-focus (the row loads into the central console strip, X32 channel-bay style). A `live/total` counter in the bay header shows how many inputs are flowing. The panel finally answers "what is happening on every input right now" — something the single-channel strip never could.

### Fixed

- **+48V now carries the mic-domain hardware interlock everywhere.** Switching a channel out of MIC mode auto-disengages phantom power (exactly like smart consoles — sending +48V into a guitar or unprotected DI can destroy it), and the 48V key is physically locked out on LINE and INST with an explanatory tooltip. Previously the central card allowed engaging phantom on any mode.
- **Open-slot guidance is now actionable**: the identity header's "OPEN SLOT" note is a one-tap button that opens the hardware input patch tray directly below, instead of passive text. The patch tray now starts collapsed so the Channel Bay owns the panel space until patching is needed.
- **Mix-bus keys stay on one line** and the fader cap at its minimum position no longer grazes the bus keys — measured 8 px clearance at 1366×768 and 1600×900, with zero card overflow at both sizes.

## [1.1.4] - 2026-11-26 — Unmistakable Mute States & the 5 ms Exclusive Floor

### Fixed

- **A muted input no longer looks "engaged".** The channel MUTE pill in the Central DSP Chain (INPUT CONDITIONING column) rendered its MUTED state as a **cyan glowing pill** — the same colour family the console uses for *active/selected*, so a silenced channel read as highlighted. Muted is now unmissable by hardware-console convention: a **solid red pill** with speaker-X icon, diagonal "red-tape" stripes (the way engineers physically tape over muted faders), a steady breathing glow, a red **MUTED** badge beside *Selected CH#* in the column header, an **INPUT MUTED** readout in the gain arc, a **red routing seam** under the column, and a dimmed preamp/fader so the whole column reads as a dead channel. ACTIVE stays green; OPEN SLOT stays gray.
- **The left-console channel strip now tells the same story**: the MUTE key latches red with the icon + stripes, the channel identity header tints red with a pulsing speaker-X status, the super fader goes dark (a muted channel is a dead channel — like real consoles), and the channel tab in the rail carries a red strike-through and base bar so muted channels are identifiable at a glance from the tab rail alone.
- **Footer MUTE ALL and BYPASS DSP are now persistent latching console switches** instead of popping buttons: constant silkscreen labels (no more MUTE ALL ↔ UNMUTE ALL or BYPASS DSP ↔ DSP BYPASSED text swaps), hardware state LEDs (dark = live, glowing = engaged), fixed label widths (measured 140/156 px in both states — zero layout shift), smooth 200 ms transitions and a calm breathing glow when engaged. The same pattern is applied to SAFE MUTE in the top bar, the Master Preview dock, the right telemetry panel and the DSP engine module, so every master-mute control in the app behaves identically.
- **Every state toggle is now a first-class switch for assistive tech**: `aria-pressed` plus descriptive labels ("Channel 1 mute — currently MUTED (click to unmute)") on the chain pill, strip MUTE key, channel tabs and all master-mute buttons; the breathing glow is disabled under `prefers-reduced-motion`.
- **Pre-existing lint blocker removed**: the session store's state-sync retry closure captured its own `useCallback` binding (react-hooks/immutability). Rewritten as a local attempt function — retry semantics unchanged.

### Changed

- **Exclusive-mode latency floor 10 ms → 5 ms**: the WASAPI period/format ladder now attempts a 5 ms f32 period first — on DACs that accept it, exclusive mode's queued period (and therefore its latency) is halved. Devices that reject it fall through the existing 10 → 20 ms / PCM16 ladder automatically, and the armed period remains visible in the status line (`exclusive 2ch/32bit · 5ms f32 (240 frames/period)`).
- **Final zero-latency audit — every remaining millisecond accounted for**: the shared-mode adaptive target (5 ms) was re-verified as the true floor (the write-to-target discipline makes playback time independent of poll interval, so only underrun tolerance is at stake — and it is already sized to the measured browser/IPC jitter); the loopback cushion's adaptive start (10 ms → 4 ms floor) was re-verified against the Windows 10 ms packet cadence; the output tap remains at the 128-frame render-quantum spec floor. The complete stage-by-stage ledger is now documented in the `win_audio.rs` module docs.

### Added

- **`docs/AUDIO-LATENCY.md`** — a user-facing guide: the latency table for every path (shared/exclusive, desktop-audio vs mic), where each millisecond lives and why it cannot be lower on Windows, how to reach the floor (exclusive mode, zero alignment delays, direct monitoring), and how to judge sync correctly (clap-and-listen, not video lips — the video decoder adds its own delay that no audio app can match).
- **Crash-recovery, diagnostics and update tooling re-audited** as part of a maturity pass (loopback-only local server, token-gated remote companion, persisted-session recovery and diagnostics export all confirmed in place).

## [1.1.3] - 2026-11-26 — Persistent Ring Indicator, Zero-Default Delays & Crash Containment

### Fixed

- **The red RING badge no longer pops on/off**: it strobed (`animate-pulse`) and vanished/reappeared with every analysis frame that dipped below the detection threshold. Redesigned per alert-UI best practice: a confirmed ring **latches for 8 s** after it stops (steady, readable, keeps its frequency), severity escalates through **CLEAR → WATCH → RING** (gray NO RING → amber resonance-building → solid red) with smooth 500 ms color transitions, and every badge site is a **persistent slot** — always present in the same position, no layout pop-in. Console right panel (both tabs), feedback analyzer header + confidence gauge, sidebar badge and FFT critical-frequency markers all ride the same latched state.
- **Zone/crossover alignment delays no longer ship pre-applied**: sub 4.5 ms, high 0.8 ms, zone-sub 1.2 ms, rear balcony 48.1 ms and foyer 64.1 ms defaults are all now 0 — input and output are 100 % time-aligned out of the box. Alignment delay is strictly opt-in per zone (the distance-based tools remain). These pre-applied defaults were the bulk of the "remaining few ms" listeners could still hear.
- **Loopback worklet cushion is adaptive**: starts at 10 ms (the Windows engine's packet cadence), decays toward a 4 ms floor after sustained clean cycles, and grows +2 ms on starvation up to 15 ms so jittery machines self-heal instead of stuttering. Surge ceiling 50 → 25 ms.

### Added

- **Crash containment (ErrorBoundary)**: a render crash in any console module used to leave a dead white screen mid-service. The app root now catches the fault, keeps a recovery card alive with the failing component stack, and offers one-click reload — the persisted session restores the full mix — plus copy-diagnostics. Global `window.onerror` / `unhandledrejection` capture feeds the support log.

## [1.1.2] - 2026-11-26 — Deep Latency Pass & Fast-Browser Update Path

Second latency pass after 1.1.1's audit: a full stage-by-stage ledger showed the shared path still carried ~40 ms and the exclusive path 20–40 ms by design of the pumps, plus 10 ms of batching in the raw tap. Everything controllable is now at its floor.

### Fixed

- **Shared raw output still sat ~40 ms before the DAC**: the pump kept the 40 ms endpoint buffer topped off eagerly (same disease as the old 200 ms bug, smaller dose). New adaptive writer holds the endpoint at a small padding target (starts ≈5 ms) and writes only what is needed to reach it; on a proven underrun the target grows by 5 ms steps up to half the buffer, so jittery machines self-heal instead of glitching. Startup prefill is the target, not the whole buffer. Poll 3 → 2 ms; pending backlog anchor tightened (cap 40 → 20 ms, watermark 10 → 2 ms).
- **Exclusive WASAPI period 20 ms → 10 ms** (the period is the latency — one period is always queued), with a new period/format ladder that auto-falls back to 20 ms f32 / 10 ms pcm16 / 20 ms pcm16 when a device rejects the floor, so arming can no longer fail on period pickiness. Pending anchor: >2 periods → 1 period (20–40 ms queued) becomes >1.5 periods → half a period (≈5 ms).
- **Raw output tap batching 10 ms → 2.7 ms** (128 frames — one render quantum per post); the PCM queue's worst transient drops from 160 ms to 43 ms.
- Net: output-side controllable latency ~50–90 ms → ~8–15 ms worst case (≈8 ms typical). The remaining floor is structural: the Windows engine's 10 ms packet cadence (the loopback cushion is cadence-matched to it — cutting it causes rhythmic stutter) and the source application's own output latency, which no downstream app can remove.

### Added

- **Update dialog: live speed / ETA / MB progress** — the in-app download now shows real throughput instead of a bare percentage.
- **"Download in Browser (fast)"** — diagnosis showed the fast few-second updates of the v0.2.x/v1.0.x era were actually the browser fallback (BOM'd manifests made the in-app updater no-op); now that manifests are clean the in-app Rust downloader runs, and on networks where non-browser processes are throttled (AV HTTPS inspection / DPI / proxies) it crawls while the browser is fast. The dialog auto-detects sustained slow downloads (<250 KB/s) and offers the browser path, plus an always-available Browser button. Same installer, same signature, same auto-update behaviour.

## [1.1.1] - 2026-11-26 — Zero Unintended Latency & True Whole-DSP Bypass

System audio is now in tight sync with the source everywhere — the only delay left in the signal path is delay you configure on purpose (zone alignment / user delayMs). Full audit of the capture → DSP → render chain removed every buffer that silently added latency by default.

### Fixed

- **End-to-end system audio latency (the "everything is delayed" default)**:
  - Shared raw output kept a **200 ms endpoint buffer permanently topped off** — every block sat ~200 ms before the DAC even at idle. Now a 40 ms buffer with a 10 ms top-up threshold and 3 ms polling: the buffer drains toward the watermark instead of staying full, so steady-state latency is only the watermark.
  - **No drift correction anywhere**: the producer (Web Audio) and consumer (WASAPI) clocks are independent, so jitter accumulated a backlog that persisted up to 1 s (256-deep mpsc queue + 1 s pending caps). Both render pumps now anchor backlog to a small watermark (shared: 10 ms beyond the 40 ms buffer; exclusive: one period beyond two periods) and continuously drain to it, and the PCM queue is 16-deep drop-on-full so a backlog can never persist.
  - Exclusive WASAPI period 30 ms → **20 ms**.
  - Capture pump poll 8 ms → **2 ms** (was adding up to 8 ms jitter per packet).
  - AudioContext `latencyHint` `'balanced'` → **`'interactive'`** (balanced silently added 20–50 ms of graph latency).
  - Desktop loopback worklet surge ceiling 80 ms → **50 ms** (the intentional 10 ms cushion is kept).

### Added

- **True one-button whole-DSP bypass (footer BYPASS DSP)**: previously `dsp.bypassed` only neutralized parameters, so audio still flowed through every biquad and each `DynamicsCompressorNode` (~6 ms lookahead each even at 1:1). Bypass now rewires the console into a genuine pass-through: the master bus sum routes straight to the post analyser and each channel strip gets a dry preamp→panner wire, so bypass is **zero-processing**. Gain, polarity, pan, faders, mute/solo, zone delays and routing keep working while bypassed; intentional zone delays remain exactly where they are configured. Amber button state, the TOTAL SIGNAL BYPASS banner and the RESTORE DSP button wire up automatically.

### Changed

- Repository line endings normalized for `*.bat`/`*.cmd`/`*.ps1` per `.gitattributes` (stored LF, checked out CRLF on Windows) — ends a perpetual phantom-diff on `mobile-app/android/gradlew.bat`.

## [1.1.0] - 2026-11-25 — N-Channel Jacks, Native Jack Metadata, Companion Live-Sync & Android App

Unifies the v1.0.4 stability line with the sandbox engineering track: every v1.0.1–v1.0.4 fix is included (this is a superset of v1.0.4 — no regression), plus the features below.

### Added

- **>8-channel discrete jack topology (Dante / MADI / pro PCIe cards)**: the probe cap rises from 8 to 32 channels. Cards beyond 7.1 explode into the 4 named HDA jacks plus generated `AUX n L/R` pairs (aux-1 = channels 8/9, aux-2 = 10/11, …; odd aux = Teal, even aux = Violet; trailing unpaired channel skipped). Layout badges show `10-CH`, `16-CH`, etc. and the Jack Bay footer instructs setting the card to its full discrete channel count. Aux jacks are manual-assign only (never auto-taken); all legacy ≤8-channel layouts are byte-identical.
- **Real jack metadata from the Windows Device Topology API (`IKsJackDescription`)**: the Rust shell now enumerates physical jack colour / connector type / panel location / connection state per endpoint (`list_jack_descriptions` command). The Discrete Jack Bay folds the card's actual silkscreen colours into the probed jacks (nearest HDA colour mapping), so jacks are labelled the way the card physically prints them.
- **Exclusive WASAPI per-jack output (v2 native engine path)**: `start_raw_output` accepts `exclusive` — the endpoint opens in `AUDCLNT_SHAREMODE_EXCLUSIVE` with an event-driven stream for bit-perfect per-jack delivery (no shared-mixer/APO interference). Endpoints without float support in exclusive mode fall back to 16-bit PCM. The raw output engine also honours the console-selected render endpoint (default-device fallback on hot-unplug) and supports N-channel `WAVEFORMATEXTENSIBLE` streams.
- **Phone companion live-sync (speaker zones)**: new `zone:patch` WebSocket protocol — level, mute, delay and jack assignment changes made on the phone apply to the desktop console in real time and vice versa, with permission enforcement (`allowMuteControl` / `allowMasterTrim` sanitisation server-side). RemoteCompanionView gains per-zone level steppers (−24..+12 dB), zone mutes, delay/jack chips, a ZONES/CHANNELS toggle, wake-lock while connected, haptics, and a connection-health footer.
- **Android companion app — HKM FOH Companion (real APK)**: Capacitor 7 shell (`org.hkmaudio.companion`) bundling an offline pairing screen; after token pairing the WebView drives the console's live companion surface over the LAN (WebSocket relay), so the engineer can walk the venue and run the PA from the phone. Installable APK shipped in `public/downloads/HKM-FOH-Companion.apk` and attached to this release. PWA install (manifest + service worker) also supported for iOS.
- **Companion pairing gate**: opening `/?mode=remote` without a valid token shows a pairing card with manual 16-char token entry; fatal auth errors (revoked session/kicked) are surfaced distinctly from retryable PIN failures.

### Fixed

- **Desktop→companion live sync never fired**: the WebSocket relay's `/internal/*` POST handlers read the request body off an un-awaited `req.json()` Promise, so `state:sync` broadcasts and single-client kicks silently no-op'd since introduction. Fixed (awaited body).
- **`latest.json` BOM broke the in-app updater**: every previous release's updater manifest was hand-uploaded with a UTF-8 BOM + CRLF (PowerShell), which the Tauri updater cannot parse — installed apps therefore never saw updates. Release manifests are now generated by the build pipeline as clean JSON; installed v1.0.x apps will pick up this release and update automatically.
- **Jack probe audit message miscounted cards** (reported jack endpoints as cards); now groups by parent device and reports true multi-channel card count.

### Changed

- `detectSinkChannelCount` caps at 32 (was 8) for both `maxChannelCount` and the known probed/native WASAPI count paths, so >8-channel cards keep their aux jacks when addressed through native metadata.
- ESLint/TSconfig ignore the `mobile-app/` and `src-tauri/` subtrees (self-contained sub-projects).

## [1.0.4] - 2026-11-25

### Fixed

- Windows startup crash (0xC0000409 / `OleInitialize` RPC_E_CHANGED_MODE): the main thread now initialises COM as MTA before the WebView2 OLE layer, so the app opens reliably on every launch and after updates.

## [1.0.3] - 2026-11-25

### Fixed

- NSIS installer preinstall hook now releases the whole previous process tree (app + sidecar) before extracting files — no more file-lock aborts during updates.
- In-app updater restart loop: post-update relaunch is clean and idempotent.

## [1.0.2] - 2026-11-25

### Added

- **Simultaneous multi-output routing**: any zone assigned to a hardware output different from the primary device renders in parallel through its own DSP chain (PCIe card + USB interface + HDMI + headphones all live at once).
- **Discrete PCIe jack crossover separation**: per-jack Linkwitz-Riley/Butterworth crossover filtering, and on the orange CENTER/SUB jack the FC channel carries the high-passed Center feed while LFE carries the low-passed Sub feed when both zones exist.

### Fixed

- Universal PC stability and post-update clean-install hardening.

## [1.0.1] - 2026-11-25

### Fixed

- OBS capture: the WebView2 audio tree is protected from source-isolation mute, and the in-process WASAPI stream renders for OBS capture reliably.

## [1.0.0] - 2026-11-24 — First Verified Stable Release

Full code-quality, crash-risk and 24/7-resource audit passed (lint + strict TypeScript clean, browser-verified zero console errors, metered audio path with effects engaged), plus the fixes below. This is the first release stamped as a verified stable baseline for always-on church consoles.

### Added

- **Guitar FX Rack — real-world pedalboard per input channel (research-grounded)**: every channel strip now carries a 12-slot stompbox rack in canonical pedal order (Gate → Wah → Octaver → Comp → Overdrive → Distortion → Phaser → Chorus → Flanger → Tremolo → Delay → Reverb). Any pedal can be engaged on any input from the channel's strip — the rack reloads with the selected channel tab, exactly like the rest of the super input strip:
  - **Real-world archetypes with professional parameter ranges** (Tube-Screamer/Klon asymmetric tanh diode clip with 720 Hz mid hump, MXR Phase 90 4/8-stage allpass cascade, Boss CH-1 antiphase stereo chorus, Boss DD-8 dotted-eighth delay with **tap tempo**, NS-2-style AudioWorklet noise gate, POG-style octave voices via full-wave rectifier + zero-crossing divider, Boss RV-6 style convolved reverb with synthesized Room/Hall/Plate/Spring impulse responses). Research reference: `docs/GUITAR-FX-RACK.md`.
  - **Zero-idle-cost engineering**: pedals are lazy-built on first stomp, engage/disengage through a 15 ms dry/wet crossfade (never disconnect mid-audio), delay and reverb keep their trails ringing out before the wet node graph is disposed entirely — an unengaged pedal costs zero audio-thread CPU, and a bypassed rack collapses to a unity passthrough.
  - Sound-true implementation details: 8192-point WaveShaper curves with 4× oversampling, `setTargetAtTime` everywhere (no zipper noise), LFO-to-AudioParam modulation in seconds, feedback loops always contain a DelayNode, IRs cached per type/decay at the context sample rate.
  - FX state persists per channel with migration-safe normalization (older sessions default to all-bypassed); mobile companion patches keep working.
- **Single-instance app**: the second launch now focuses the existing window instead of spawning a zombie instance.
- **Native microphone permission grant**: the WebView2 microphone permission is granted natively at the shell level — the Chromium "wants to use your microphones" prompt never appears, not on first run, not after an update, and not when the console server changes port.
- NSIS installer hooks (`src-tauri/windows/installer-hooks.nsh`) covering install and uninstall.

- **Discrete output jack routing — 5.1/7.1 sound cards treated as separate FRONT / REAR / CENTER-SUB / SIDE outputs (PCIe + onboard)**: multi-channel endpoints are exploded into per-jack stereo pairs following the WAVEFORMATEXTENSIBLE channel order and the industry HD Audio jack colour code (green FL/FR, orange FC/LFE, black BL/BR, grey SL/SR). A zone can be assigned to a specific physical jack so the console drives each port as its own independently aligned output — exactly like a matrixed zone-output card:
  - `PROBE DISCRETE JACKS` probes every enumerated output endpoint (`AudioContext` `{sinkId}` → `destination.maxChannelCount`, 30-day label-matched cache) and exposes 5.1/7.1 devices as discrete jacks.
  - **Discrete Jack Bay** on the Outputs tab: per-jack colour-coded rows with live level meters, zone assignment selects with **conflict-free auto-swap** (one zone per jack, enforced again by an engine first-wins interlock), church-install AUTO-ASSIGN (Main PA → green front, Sub → orange center/sub, Overflow/Rear-fill → black rear, Stage monitor → grey side) and a desktop "WIN SOUND" shortcut to set the Windows speaker configuration to 5.1/7.1.
  - Engine: per-jack zone chains (independent trim/delay/polarity/mute) feed a `ChannelMerger` into the destination with `channelInterpretation: 'discrete'` for true 1:1 jack-conductor mapping; legacy stereo routing is restored automatically when the sink is stereo or no jacks are assigned; Main PA auto-lands on the green front jack when a surround card becomes the sink.
  - **Simulated 7.1 PCIe Jack Card** training toggle (TOOLS popover): rehearse discrete jack routing without hardware — front pair stays audible on stereo devices while other jacks remain metered.
  - Research + design reference: `docs/DISCRETE-JACK-ROUTING.md` (WASAPI shared/exclusive vs ASIO separation methods, conflict rules, native v2 roadmap incl. `dwChannelMask` parsing and per-jack ASIO streams).
- **Real-world instrument input (guitar/bass) — MIC / LINE / INST input source switch**: every channel strip now carries the physical console input section exactly like an Allen & Heath ZED or interface Hi-Z "INST" engagement. Each strip's Row 0 is a 3-segment MIC/LINE/INST selector plus 48V / PAD / Ø hardware buttons with true interlock semantics:
  - **MIC** (+48V capable): mic preamp gain +0..+60 dB, phantom power available.
  - **LINE**: line trim −12..+12 dB around unity (jack domain, phantom locked out).
  - **INST (Hi-Z ≥1MΩ)**: instrument gain +8..+55 dB for guitar/bass pickups — phantom **hard-locked and auto-disengaged** on switch (48V into an instrument or unprotected DI destroys it, exactly the interlock smart consoles implement).
  - Switching modes auto-rescales the stored preamp gain into the new mode's silkscreen range; PAD (−20 dB) and polarity Ø apply to the real DSP chain in every mode.
- **Instrument Rig Checklist**: when the focused channel runs INST, the Phase 1 · Stage Preamp deck shows the real-world guitar rig checklist (Hi-Z/INST jack or DI, phantom warning, −6 dBFS strum target, ground-lift hum discipline, PAD for hot pedalboards).
- **Electric Guitar (Worship Rig) instrument profile** in the Band module: Hi-Z source type, amp-mud/fizz EQ hints, single-coil level expectations, and DI ground-lift diagnostics.

### Fixed

- **Installer failure "Error opening file for writing: …\binaries\hkm-server.exe"**: the NSIS installer previously tried to overwrite the console-server sidecar while the previous version's process was still running (Windows file lock → Abort/Retry/Ignore dialog). The installer now force-closes both the app and its sidecar in the PREINSTALL hook before any file is extracted, so updates and reinstalls are silent and conflict-free. The app also kills orphaned `hkm-server.exe` processes at startup before binding its port — a crashed previous run no longer locks the fixed port 37741 (which also kept the WebView permission origin stable).
- **`Extract: binaries\PLACEHOLDER.txt` in the install log**: the repo placeholder file is no longer bundled once the real `hkm-server.exe` runtime is present.
- **Microphone permission re-asked after each install**: root cause was the console server falling back to a different fixed port when a stale sidecar held 37741 — each port is a different WebView2 origin, so the permission prompt returned. Fixed by the stale-sidecar kill + stable primary port + the native permission grant above.
- **24/7 resource audit gaps** (all closed):
  - Multitrack recorder: recorded take blobs were never revoked on delete and grew unbounded (minutes of audio pinned in memory forever); recording continued with the mic held open if the module was unmounted mid-take; the 10 Hz waveform interval was torn down and recreated on every 5 Hz telemetry commit. Takes are now capped at 20 with immediate blob revocation, capture hard-stops on unmount, and the interval reads telemetry through a ref.
  - OBS reconnect logic: a manual disconnect permanently disabled auto-reconnect (OBS restarts overnight were never re-detected); connect-timeouts double-counted reconnect attempts and exhausted the retry budget after ~3 real tries; the 1.8 s status polling continued while the window was hidden. All fixed; polling now pauses when hidden (state transitions still arrive instantly via subscribed events).
  - Desktop/companion WebSocket reconnect now uses exponential backoff (2 s → 10 s cap) instead of fixed 2 s forever.
  - Livestream module meters re-rendered the whole 1k-line tree at ~30 fps with unquantized float state — now quantized to 0.5 dB with equality-guarded setters, matching every other meter loop in the app.
  - WebSocket mini-service touched the JSON store (fs stat + possible re-read) for every 5 Hz telemetry frame before its early-return — the hot path is now handled first, so a running console performs zero store I/O per frame.
  - Telemetry analyzer allocated two fresh Float32Array(2048) spectra per 5 Hz tick (~80 KB/s GC garbage) — now double-buffered with swap.
  - Removed 2.5 k lines of dead `LiveConsoleModule` code (never imported; contained inert 60 fps loops — a maintenance trap).
  - Wall clock timer no longer wakes a hidden window (recomputed on visibilitychange instead).
  - Hardware scan survives `enumerateDevices` rejections instead of surfacing unhandled promise rejections.
  - MIDI learn no longer fires a network POST inside a `setState` updater (impure updater).
  - Removed the hardcoded OBS WebSocket password shipped in the client bundle.

### Changed

- **Gain Staging Assistant is input-mode aware**: INST channels stage to the −16 dBFS instrument domain (others follow the console nominal target), verdict guidance speaks instrument language (single-coil quietness, transient headroom, pedalboard clipping), and Auto-Stage clamps into each mode's gain range.
- **Phase 1 · Stage Preamp**: header now carries the input-mode domain chip (MIC · 48V READY / LINE · ±12 dB / INST · Hi-Z 1MΩ), the preamp knob re-labels and re-ranges per mode, and +48V is interlocked off non-mic domains.

## [0.2.37] - 2026-11-24

### Added

- **Signed in-app silent updates**: `bundle.createUpdaterArtifacts` is now enabled, so every release ships `latest.json` plus minisign `.sig` signatures. Installed apps auto-detect new versions, download, cryptographically verify against the embedded public key, and update themselves in place — no browser download needed anymore.

### Changed

- **Channel fader bay moved into the left input panel**: the center console deck no longer carries the full-width 285px motorized fader bank at the bottom — the phase processing rack (Preamp, HPF & Gate, PEQ, Comp, GEQ, Xover, Matrix) now owns the full center height. Each left-panel channel strip is now a complete console strip: calibrated dB scale, precision vertical fader (-48..+10 dB), 10-segment LED meter, preamp gain trim, Mute/Solo, and MAIN/STRM/SUB bus assign keys — selection, metering, level, gain and routing all in one place. Left panel widened 214px → 272px (300px at 2xl) to host the strips.

## [0.2.36] - 2026-11-24

### Fixed

- **Console phase tabs fully labeled**: the 7 signal-flow tabs (PREAMP, HPF & GATE, 4-BAND PEQ, VCA COMP, 31-BAND GEQ, 3-WAY XOVER, MATRIX & PA) previously truncated to ellipses ("1. P…", "2. HP…") and hid their live value readouts below XL screen width. They are now two-line hardware strips — full processor name on top, live value below — that stretch evenly on wide screens and scroll on narrow ones instead of clipping, readable from across the room. Added full tooltips and `aria-current` for accessibility.

## [0.2.2] - 2026-11-24

### Fixed (24/7 quiet-operation resource audit)

- **OBS write amplification**: volatile OBS telemetry (bitrate, dropped frames, CPU %, timecode) no longer flows into the persisted session state. A connected OBS previously caused a full ~250KB state PUT + JSON store rewrite every ~2 seconds around the clock (~10GB/day of disk writes on always-on machines)
- **JSON store writes**: compact serialization (~35% fewer bytes per write) plus a skip-when-identical guard; remote token/permission changes still persist immediately via a dedicated non-deduplicated path
- **State sync**: the client now skips `/api/state/sync` PUTs when the persistable payload is unchanged, so React state identity churn never reaches the disk
- **WebSocket service**: telemetry frames are no longer serialized when no mobile companion is attached; desktop consoles receive a trimmed `state:full` (remoteAccess only, ~280B instead of ~256KB); `state:sync` broadcasts are no longer echoed to desktop clients that ignore them
- **Spectrum churn**: silent inputs no longer commit new spectrum Float32Array objects at 5Hz
- **Render load**: `TopBar` is memoized with stabilized callback props, preventing full shell re-renders at telemetry cadence
- **State growth**: in-memory configuration snapshots capped at 30

## [0.2.1] - 2026-11-24

### Added
- Tauri 2 desktop shell (`src-tauri/`) with NSIS bundling, `currentUser` install mode, and WebView2 bootstrapper
- Full icon set (Windows Store logos, standard PNG sizes, Android mipmaps) generated via `scripts/make-icons.mjs`
- `scripts/fetch-bun-server.mjs` — downloads the official Bun windows-x64 runtime and installs it as `src-tauri/binaries/hkm-server.exe` for a self-contained desktop server
- `scripts/prepare-desktop.mjs` — pre-bundle verification (standalone server, binaries dir, runtime fetch with `--skip-bun` escape hatch)
- Desktop npm scripts: `desktop:dev`, `desktop:build`, `desktop:fetch-server`, `desktop:icons`
- Documentation suite: README, CHANGELOG, CONTRIBUTING, SECURITY, LICENSE, GitHub issue/PR templates, CI workflow
- `.gitattributes` and `.editorconfig` for consistent line endings across Windows builds

### Changed
- Package metadata aligned with the product (name, description, repository, license)

## [0.2.0] - 2026-11-24

### Added
- Live patchbay with input-source and output-destination drawers
- Console left panel: channel strips, metering, and gain-staging intelligence
- Audio naming utilities for endpoint labeling
- WebSocket remote-companion mini-service (`mini-services/audio-ws`, port 3030) with desktop/mobile roles, pairing tokens, and internal control endpoints
- REST API namespaces: `ai`, `architecture`, `audit`, `automations`, `hardware`, `health`, `keyboard-shortcuts`, `midi-mappings`, `network`, `presets`, `remote`, `state`, `venue`, `versions`
- Build/dev tooling under `.zscripts/`

## [0.1.0] - 2026-11-24

### Added
- Initial project scaffold: Next.js 16 (App Router) + TypeScript + Tailwind CSS 4 + shadcn/ui
- HKM console application module (`src/hkm/`): audio engine, components, hardware catalog, MIDI, plugins, services, stores, types, utils
- JSON state store with in-process caching (`src/lib/hkm-store.ts`)
- Prisma schema (User/Post scaffold models) with SQLite datasource
- Hardware endpoint recognition utilities

[Unreleased]: https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE/releases/tag/v0.1.0
