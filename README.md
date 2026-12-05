# HKM Audio System

**A 16-channel virtual sound console with WASAPI process-exclusion loopback, feedback analysis, gain staging intelligence and broadcast-grade DSP — for church audio teams.**

As of **v2.3.0** this repository is a **pure Rust project**: the DSP engine and the GPU-accelerated `egui` console compile as one native binary — **zero WebView2, zero HTTP server inside the console, zero JavaScript, zero Next.js**. The legacy Next.js web console, the Tauri WebView shell, the WebSocket companion relay and the Capacitor mobile app were removed completely (see [CHANGELOG](CHANGELOG.md) and [docs/AUDIT-VS-REALITY.md](docs/AUDIT-VS-REALITY.md)).

## Table of Contents
1. [Overview](#overview)
2. [Features](#features)
3. [Architecture](#architecture)
4. [Requirements](#requirements)
5. [Quickstart (Native Console)](#quickstart-native-console)
6. [Commands Reference](#commands-reference)
7. [Project Structure](#project-structure)
8. [Windows Deployment (NSIS + Auto-Updater)](#windows-deployment-nsis--auto-updater)
9. [Data & State](#data--state)
10. [Latency](#latency)
11. [Troubleshooting](#troubleshooting)
12. [Contributing](#contributing)
13. [Security](#security)
14. [License](#license)

## Overview

HKM Master Audio Console turns a Windows PC into a fully digital FOH console:
capture other applications' audio with process-exclusion loopback, mix through a
64×32 DSP graph, protect every loudspeaker rail with a mandatory oversampled
true-peak limiter, and drive physical outputs via WASAPI (shared low-latency,
exclusive) or a pure-Rust Steinberg ASIO backend.

## Features

- **16 channels / 32 rails / 4 stereo mix buses / 4 mute groups / PFL-SIP bus** with VCA-style masters
- **Pure-Rust audio backends**: IAudioClient3 low-latency shared mode (~3 ms), WASAPI exclusive (~2.7 ms), pure-Rust ASIO
- **Process-exclusion desktop loopback** (capture one app's audio, exclude others)
- **Loudspeaker protection that cannot be bypassed from the mixer surface**: HPF/LPF, crossover, delay, amp gain and the mandatory 4× oversampled true-peak limiter stay in path even under global DSP bypass
- **Out-of-the-box safe defaults** (v2.3.0): limiters ON at −0.3 dBFS, protection profile ON, reference-pure signal path; punch presets are one click, never a hidden default
- **Honest telemetry**: engine-reported path latency, per-strip input latency (IN LAT), adaptive glitch-guard cushion with decay, EBU R128 loudness, callback histograms
- **HKM AFS Pro**: 24-filter feedback suppressor with slew-limited notch deepening
- **Native OBS integration**: pure-Rust OBS WebSocket v5 client + native OBS source plugin (shared-memory bridge)
- **Studio recorder**: lossless WAV/FLAC capture
- **Room calibration**: ATM arrival-time measurement, 2049-tap room FIR, TuneEQ
- **Pure-Rust Minisign auto-updater** (Ed25519, `latest.json` from GitHub Releases)

## Architecture

```
┌────────────────────────────────────────────────────────────────────┐
│  src-native/            hkm-console-v2  (hkm-audio-system.exe)     │
│  ┌──────────────────────────────┐   ┌────────────────────────────┐  │
│  │  egui GPU console (pure Rust)│   │  engine/  (shared DSP core) │  │
│  │  9 broadcast dashboards      │──▶│  64×32 graph, strips,      │  │
│  │  zero WebView2, zero JS      │   │  rails, buses, clarity,     │  │
│  │                              │   │  AFS, analyzer, recorder   │  │
│  └──────────────────────────────┘   └────────────┬───────────────┘  │
│                                     WASAPI / IAudioClient3 / ASIO    │
└─────────────────────────────────────────────────────────┬──────────┘
        src-obs-plugin/  hkm-audio-source (Rust OBS plugin)
        engine-check/    cfg-gated Linux compile check for the engine
```

- The engine is a **plain Rust module tree** (`src-native/src/engine/`) compiled directly into the console binary — no IPC, no HTTP, no serialization on the audio path. State snapshots are `ArcSwap`ped lock-free into the render thread.
- The console persists to `%APPDATA%\HKM Audio System\console-v2.json` with a schema-migration revision (`audio_profile_rev`).
- **Removed in v2.3.0** (with the Next.js stack): the web console, its HTTP API, the bun WebSocket companion relay (`mini-services/audio-ws`), and the Capacitor mobile app. A future pure-Rust companion server is the only honest way to bring remote control back — the old companion cannot function without the web API and was removed rather than left broken.

## Requirements

- Windows 10/11 x64 (audio backends are WASAPI/ASIO; the engine core also compiles on Linux for portability checks and benchmarks)
- **x86-64 CPU with FMA** (Intel Haswell 2013+ / AMD Excavator 2015+) — the shipped build enables fused multiply-add for the DSP core (the same tier pro-audio peers require; e.g. Ableton Live 12 requires AVX2). The app checks at startup and shows a plain error on older CPUs.
- Rust stable toolchain (1.77+)
- For the installer: NSIS (`makensis`)

## Quickstart (Native Console)

```bash
# 1. Clone
git clone https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE.git
cd HKM-MASTER-AUDIO-CONSOLE

# 2. Run the pure native console (no Node, no Bun, no web server)
cargo run --manifest-path src-native/Cargo.toml --release
```

First run boots **reference-pure with limiters ON** (see `docs/AUDIT-VS-REALITY.md` for the safe-defaults contract).

## Commands Reference

| Command | Purpose |
|---|---|
| `cargo run --manifest-path src-native/Cargo.toml --release` | Build & run the console |
| `cargo test --manifest-path src-native/Cargo.toml -- --test-threads=1` | Engine + console test suite (61+ tests) |
| `cargo clippy --manifest-path src-native/Cargo.toml --all-targets -- -D warnings` | Lint gate |
| `cargo test --manifest-path src-obs-plugin/Cargo.toml` | OBS plugin tests |
| `cargo check --manifest-path engine-check/Cargo.toml` | Non-Windows engine portability check |
| `scripts/bump-version.sh 2.4.0` | Synchronize the release version across manifests |

## Project Structure

```
src-native/            Pure Rust console + engine (the product)
  src/engine/          Shared 64-bit DSP engine (graph, strips, rails, io, ...)
  src/ui_*.rs          egui dashboards (Overview, Meters, Stages, Shows)
  src/state.rs         Persisted console session (console-v2.json)
  src/obs_ws.rs        Pure-Rust OBS WebSocket v5 client
  src/updater.rs       Minisign auto-updater
  installer/           NSIS setup script
src-obs-plugin/        Native OBS source plugin (shared-memory consumer)
engine-check/          Linux compile check for the engine core
docs/                  Latency tables, routing audits, jack topology
```

## Windows Deployment (NSIS + Auto-Updater)

```bash
cargo build --manifest-path src-native/Cargo.toml --release
makensis /DAPP_VERSION=2.4.0 /DSRC_EXE=..\target\release\hkm-audio-system.exe \
         /DOUT_FILE=dist-release/setup.exe src-native/installer/hkm-v2-setup.nsi
```

Releases are built by CI (`.github/workflows/release-windows.yml`): clippy + tests,
`cargo build --release`, NSIS packaging, and **Minisign/Ed25519 signing via the
Rust `tauri-cli` signer utility** (`cargo install tauri-cli --locked` — a build-time
signing tool only; the shipped binary itself has zero Tauri/WebView/JS). The
in-app updater verifies signatures with pure-Rust `minisign-verify`.

## Data & State

- `%APPDATA%\HKM Audio System\console-v2.json` — console session (zones, strips, shows, protection profiles)
- `%LOCALAPPDATA%\HKM Audio System\` — recorder output, OBS plugin status
- OBS passwords are encrypted at rest with Windows DPAPI

## Latency

Read `docs/AUDIO-LATENCY.md` for the honest per-source latency table, the
out-of-the-box budget, and the input-alignment procedure (IN DELAY + IN LAT
readouts are on every channel strip). The DSP panel always shows the
**engine-reported** path latency — render period plus the always-on 5 ms rail
lookahead — never a UI-side guess.

## Performance (measured, reproducible)

Read `docs/PERFORMANCE.md` for the full record, and reproduce it yourself:

```
cargo bench --manifest-path engine-check/Cargo.toml --bench dsp_core
```

Headlines (2-core cloud vCPU, weak on purpose): the core filter runs at
**2.9-3.1 ns/stereo frame — parity with the fastest hand-tuned f32 `biquad`
crate reference — in f64, with click-free parameter smoothing** (smoothing
measured effectively free at 2.96 ns while actively modulating); realistic
show configurations run at 17-60% of one core; the absolute 64-strip × 32-zone
maximum is honestly **not** a single-weak-core configuration (measured 216% —
the on-screen load meter and the 85% budget warning say so in the app).
Filter accuracy is textbook-exact (max deviation from the RBJ cookbook:
0.0212 dB, same fingerprint as the reference implementation).

## Troubleshooting

- **No devices listed** — Routing → RESCAN HARDWARE.
- **OBS remote not connecting** — enable *Tools → WebSocket Server Settings* in OBS (port 4455).
- **Updater signature invalid** — only install official releases; keys ship in the binary.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Ground rules from the audit apply: test
first, fix the mechanism not the symptom, protection is not a user feature, and
evidence before claims.

## Security

See [SECURITY.md](SECURITY.md). Reporting: use the private GitHub vulnerability
reporting flow. The in-console network surface is a single outbound OBS
WebSocket client — there is **no listening server inside the console** since the
web stack removal.

## License

MIT — see [LICENSE](LICENSE).
