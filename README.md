# HKM Audio System

**Pure-Native Windows Audio Console, Loudspeaker Processor & Broadcast Engine**

A pure-Rust native Windows pro-audio console (`src-native/`, GPU-accelerated `egui` UI) built directly over HKM's deterministic real-time DSP engine (`src-tauri/src/engine/`): `IAudioClient3` low-latency WASAPI WaveRT (~3 ms), exclusive WASAPI & Steinberg ASIO support, Windows per-process/app loopback capture, 64 input strips, 4 stereo Mix Buses (Subgroups & Aux) + 4 VCAs + 4 Mute Groups, dedicated pre-fader **Cue/PFL** bus, 24-filter Acoustic Feedback Suppressor (AFS), N×M Matrix mixer, 6–48 dB/oct crossovers & linear-phase FIR per output rail, mandatory hardware `ProtectionProfile` enforcement, lossless 24-bit/16-bit WAV & FLAC recording, and a zero-latency lock-free Shared-Memory OBS Studio source plugin (`src-obs-plugin/`).

*(Note: The older Tauri + Next.js + Bun WebSocket mobile-companion console under `src/`, `src-tauri/`, and `mini-services/` remains in the repository as a **legacy stack** sharing the exact same Rust DSP engine. See [SECURITY.md](SECURITY.md).)*

[![CI](https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE/actions/workflows/ci.yml/badge.svg)](https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-informational.svg)](LICENSE)
[![Platform: Windows](https://img.shields.io/badge/Platform-Windows%2010%2B-0078D6?logo=windows)](https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE)

---

## Table of Contents

- [Overview](#overview)
- [Features](#features)
- [Architecture](#architecture)
- [Tech Stack](#tech-stack)
- [Requirements](#requirements)
- [Quickstart (Web)](#quickstart-web)
- [Commands Reference](#commands-reference)
- [Project Structure](#project-structure)
- [API Surface](#api-surface)
- [Remote Companion (WebSocket Service)](#remote-companion-websocket-service)
- [Windows Desktop Deployment](#windows-desktop-deployment)
- [Environment Variables](#environment-variables)
- [Data & State](#data--state)
- [Troubleshooting](#troubleshooting)
- [Contributing](#contributing)
- [Security](#security)
- [License](#license)

## Overview

HKM Audio System (`hkm-console-v2`) is a zero-WebView2, zero-Node, single-executable Windows audio console (`src-native/`) running **100% natively in Rust** with:

- **Signal precision (`L-6`):** 64-bit (`f64`) internal Cytomic TPT-SVF filters, dynamics, accumulators, and resampling math with 32-bit (`f32`) inter-stage audio buffers (`0.00 ms` algorithmic DSP latency out of the box, or optional `5.0 ms` mastering lookahead limiting).
- **Mixing & Routing Architecture:** Up to `64` input strips (preamp, HPF, 3-band EQ, 12-pedal FX inserts, controllable VCA strip compressor, pan, fader), `4` VCA groups, `4` Mute Groups, `4` Stereo Mix Buses (switchable Subgroup -> Main L/R or independent Aux -> Output Rail), a true dedicated pre-fader **Cue/PFL** bus (never mutes Main PA unless explicit **SIP ARM** is engaged), N×M Crosspoint Matrix + Mix-Minus (N-1), and an independent True-Peak-limited Broadcast/OBS Stream Bus.
- **Speaker Protection:** Non-defeatable DAC safety ceiling (`0.992` / `-0.07 dBFS`), per-zone `ProtectionProfile` (mandatory minimum HPF and ceiling clamping), protection-safe snapshot recall, `3.0 ms` hard-ramp Emergency Mute, production `GraphValidator` checks, and a fault-latched panic-unwind fence requiring explicit operator Re-Arm.

## Features

| Area | Capabilities |
|---|---|
| **Pure-Native Console (`src-native/`)** | Adaptive multi-display/multi-DPI `egui` GPU console (`~12 MB` binary, scrollable `Control Room`, `Overview`, `Meters`, `Inputs`, `DSP`, `Output EQ`, `Crossover`, `Outputs`, `Routing`, `Shows`) |
| **Low-Latency Audio I/O** | `IAudioClient3` (~3 ms WaveRT) shared low-latency mode, Raw stream option, 5-stage `0x888900xx` capture recovery ladder, adaptive `4–8 ms` sync ring, WASAPI Exclusive, Steinberg ASIO, Windows process loopback |
| **Mixing, Buses & Cue** | 64 strips, 4 stereo Mix Buses (Subgroups/Aux), 4 VCAs, 4 Mute Groups, dedicated non-destructive PFL/Cue monitor bus & endpoint (`HKM-001`), opt-in guarded SIP |
| **Loudspeaker & Room DSP** | 8-band Master PEQ, 31-band GEQ, 24-notch Acoustic Feedback Suppressor (AFS), optional Clarity Kitchen (OFF by default for pure flat response), per-rail 20-band EQ, 6–48 dB/oct LR/BW/Bessel crossovers, All-Pass, linear-phase FIR, `ProtectionProfile` |
| **Broadcast & Recording** | Dedicated OBS Stream Bus + lock-free Named Shared Memory bridge (`Local\HKM_Broadcast_Audio_v1`) + native 64-bit `hkm_audio_source.dll` OBS Studio plugin (`src-obs-plugin/`), lossless 24/16-bit FLAC & WAV recorder (`recorder.rs`), OBS WebSocket v5 remote (DPAPI-encrypted password) |
| **Output Failover & Safety** | Explicit Failover Target or fail-silent + alarm (`HKM-007`), `GraphValidator` startup & apply gating (`HKM-006`), discrete 5.1/7.1 jack collision guard (`M-2`), fault-latched unwind recovery (`N-1`) |
| **Legacy Companion Stack** | Next.js 16 + Tauri 2 + Bun WebSocket relay (`src/`, `src-tauri/`, `mini-services/audio-ws/`) hardened with per-launch `HKM_DESKTOP_SECRET` |

## Architecture

```
+-------------------------------------------------------------------------+
|                 HKM Audio System v2.1 (Active: src-native/)             |
|                                                                         |
|  WASAPI / IAudioClient3 / ASIO / Process Loopback                       |
|   └─> Wait-free rtrb rings (adaptive 4–8 ms target, glitch-guarded)     |
|        └─> MMCSS Pro Audio Render Thread (EngineGraph, fault-latched)   |
|             ├─ 64 Strips -> Main L/R + 4 Mix Buses + N×M Matrix + Cue   |
|             ├─ MasterChain (DC block, AFS, Comp, 31-GEQ, Protection)    |
|             ├─ 32 OutputRails (EQ, LR/BW/BS xover, FIR, TruePeakLim)    |
|             ├─ OBS Shared Memory Bridge (Local\HKM_Broadcast_Audio_v1)  |
|             └─ Lossless FLAC / WAV Writer Thread (recorder.rs)          |
+-------------------------------------------------------------------------+

Active Cargo Builds:
- `src-native/Cargo.toml`      -> `hkm-audio-system.exe` (pure native UI + engine)
- `src-obs-plugin/Cargo.toml`  -> `hkm_audio_source.dll` (native OBS Studio C-ABI plugin)
- `src-tauri/Cargo.toml`       -> legacy Tauri shell + shared `engine/` source module
```

Output endpoints are enumerated from Windows at runtime. Jack targets require
an exact endpoint match and a Windows Device Topology jack description; HKM
does not fabricate speakers from device names or channel counts. The OS may
also enumerate virtual playback endpoints, so operators must choose the
intended installed output. See [Physical Output Routing](docs/DISCRETE-JACK-ROUTING.md)
and the [Dashboard Audio Routing Audit](docs/DASHBOARD-AUDIO-ROUTING-AUDIT.md).

Both the Next.js server and the WebSocket mini-service read/write the same JSON store (`db/hkm-state.json`), so the web API layer and the realtime layer always operate on one source of truth.

## Tech Stack

| Layer | Technology |
|---|---|
| Framework | Next.js 16 (App Router), React 19 |
| Language | TypeScript 5 (strict) |
| Styling | Tailwind CSS 4 + shadcn/ui (48 components, New York style) |
| State | Zustand (client), TanStack Query (server) |
| Data | Prisma 6 + SQLite (scaffold), JSON file store (console state) |
| Realtime | Bun WebSocket mini-service (port 3030) |
| Desktop | Tauri 2 (Rust, NSIS bundling, WebView2) |
| Charts / Motion | Recharts, Framer Motion |
| AI | z-ai-web-dev-sdk (server-side only) |
| Package manager | Bun |

## Requirements

**For web development:**
- [Bun](https://bun.sh) 1.1+ (recommended — the WS mini-service requires it)
- Or Node.js 20+ / npm (web-only; WebSocket service needs Bun)

**For Windows desktop builds (additional):**
- Windows 10 or 11 (x64)
- [Rust](https://rustup.rs) toolchain with the `x86_64-pc-windows-msvc` target
- Microsoft C++ Build Tools (linker for Rust/MSVC)
- WebView2 Runtime (installer downloads it automatically if missing)

## Quickstart (Web)

```bash
# 1. Clone
git clone https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE.git
cd HKM-MASTER-AUDIO-CONSOLE

# 2. Install dependencies
bun install

# 3. Configure environment (defaults work out of the box)
cp .env.example .env   # or edit the existing .env

# 4. Set up the database
bun run db:generate
bun run db:push

# 5. Start the app
bun run dev
# → http://localhost:3900
```

To enable **remote companion** (mobile pairing) features, also start the WebSocket service in a second terminal:

```bash
cd mini-services/audio-ws
bun run dev
# → ws://localhost:3030/ws
```

## Commands Reference

| Command | Description |
|---|---|
| `bun run dev` | Start the Next.js dev server on port 3900 |
| `bun run build` | Production build and desktop asset preparation |
| `bun run start` | Run the production standalone server with Node.js |
| `bun run lint` | ESLint over the whole project |
| `bun run db:push` | Push Prisma schema to SQLite (fast iteration) |
| `bun run db:generate` | Generate the Prisma client |
| `bun run db:migrate` | Create/apply a dev migration |
| `bun run db:reset` | Reset database and re-apply migrations |
| `bun run desktop:dev` | Run the Tauri desktop shell in dev mode |
| `bun run desktop:build` | Build the Windows installer (see below) |
| `bun run desktop:fetch-server` | Download the bundled Bun Windows runtime |
| `bun run desktop:icons` | Regenerate the full icon set from `app-icon.png` |

## Project Structure

```
HKM-MASTER-AUDIO-CONSOLE/
├─ src/
│  ├─ app/
│  │  ├─ page.tsx              # Entry — dynamic-imports the HKM console
│  │  ├─ layout.tsx            # Root layout & metadata
│  │  └─ api/                  # REST API namespaces
│  │     ├─ ai/  architecture/  audit/  automations/
│  │     ├─ hardware/  health/  keyboard-shortcuts/
│  │     ├─ midi-mappings/  network/  presets/
│  │     └─ remote/  state/  venue/  versions/  route.ts
│  ├─ hkm/                     # The console application module
│  │  ├─ App.tsx               # Root console component
│  │  ├─ audio/                # Audio engine & analysis
│  │  ├─ components/           # Console UI (panels, drawers, patchbay)
│  │  ├─ data/                 # Hardware catalog & static data
│  │  ├─ midi/                 # MIDI mapping engine
│  │  ├─ plugins/              # Plugin system
│  │  ├─ services/             # Domain services
│  │  ├─ store/                # Zustand stores
│  │  ├─ types/                # Shared TypeScript types
│  │  └─ utils/                # Helpers (naming, hardware recognition...)
│  ├─ lib/
│  │  ├─ hkm-store.ts          # JSON state store (single source of truth)
│  │  ├─ hkm-relay.ts          # Bridge to the WebSocket mini-service
│  │  ├─ hkm-hardware.ts       # Hardware endpoint detection
│  │  └─ db.ts                 # Prisma client (scaffold models)
│  └─ components/ui/           # shadcn/ui primitives (48 components)
├─ mini-services/
│  └─ audio-ws/                # Bun WebSocket service (port 3030)
├─ src-tauri/                  # Tauri 2 desktop shell
│  ├─ tauri.conf.json          # Bundle config (NSIS, resources, icons)
│  ├─ Cargo.toml               # Rust project
│  ├─ binaries/                # Bundled server runtime (hkm-server.exe)
│  └─ icons/                   # Full Windows + Android icon set
├─ scripts/
│  ├─ fetch-bun-server.mjs     # Download Bun windows-x64 runtime
│  ├─ make-icons.mjs           # Generate icon set
│  └─ prepare-desktop.mjs      # Pre-bundle checks (runs before tauri build)
├─ prisma/schema.prisma        # Data models (User/Post scaffold)
├─ db/                         # custom.db + hkm-state.json (runtime data)
└─ public/                     # Static assets
```

## API Surface

REST namespaces under `/api`:

| Namespace | Domain |
|---|---|
| `/api/state` | Console state read/persist (JSON store) |
| `/api/hardware` | Audio endpoint detection & recognition |
| `/api/presets`, `/api/venue` | Preset library and venue configuration |
| `/api/midi-mappings` | MIDI map CRUD |
| `/api/remote` | Companion pairing, kick, client list |
| `/api/ai` | AI assistance (server-side SDK) |
| `/api/automations` | Automation definitions and runs |
| `/api/audit`, `/api/versions`, `/api/health` | Audit trail, version tracking, health checks |
| `/api/keyboard-shortcuts` | Shortcut configuration |
| `/api/architecture`, `/api/network` | System architecture & network utilities |

## Remote Companion (WebSocket Service)

The FOH remote-companion realtime protocol runs in `mini-services/audio-ws` (Bun, port 3030):

- Desktop consoles connect to `/ws?role=desktop`
- Mobile companions connect to `/ws?role=mobile&token=<pairing token>`
- The Next.js server talks to the service over localhost-only internal endpoints (`/internal/broadcast`, `/internal/clients`, `/internal/kick-mobile`, ...)

Both processes share `db/hkm-state.json` — one source of truth for the whole system.

```bash
cd mini-services/audio-ws
bun run dev      # dev mode with hot reload
bun run start    # production mode
```

## Windows Desktop Deployment

The desktop app is the same Next.js production build, wrapped in a Tauri 2 shell and shipped as an NSIS installer (`currentUser` install — no admin rights required).

### One-time setup

1. Install the [Rust MSVC toolchain](https://rustup.rs) and Microsoft C++ Build Tools.
2. Confirm Tauri CLI is available (bundled as `@tauri-apps/cli` dev dependency).

### Build the installer

```bash
# 1. (Recommended) Bundle the self-contained server runtime
bun run desktop:fetch-server
#    Downloads official Bun windows-x64 → src-tauri/binaries/hkm-server.exe
#    Skip with: node scripts/prepare-desktop.mjs --skip-bun
#    (app then falls back to a system node/bun install at runtime)

# 2. Build
bun run desktop:build
#    Runs: next build → prepare-desktop.mjs → tauri build

# 3. Installer location
#    src-tauri/target/release/bundle/nsis/HKM Audio System_0.2.1_x64-setup.exe
```

### What the installer includes

- The Tauri shell with full icon set and WebView2 bootstrapper (auto-downloads WebView2 if missing)
- The Next.js standalone server (`.next/standalone` → `next-server` resource)
- The bundled Bun runtime (`hkm-server.exe`) so the app runs with **zero external dependencies**

### Development mode

```bash
bun run desktop:dev   # launches the Tauri shell against the dev server
```

## Environment Variables

| Variable | Default | Purpose |
|---|---|---|
| `DATABASE_URL` | `file:../db/custom.db` | SQLite file for Prisma (resolved relative to `prisma/schema.prisma`) |
| `HKM_DATA_DIR` | `<repo>/db` | Directory holding `hkm-state.json` |
| `HKM_WS_SERVICE` | `http://127.0.0.1:3030` | Origin of the WebSocket mini-service |

See [`.env.example`](.env.example) for a template.

## Data & State

- **`db/hkm-state.json`** — the live console state and the single source of truth shared by the Next.js API layer and the WebSocket service.
- **`db/custom.db`** — SQLite database for the Prisma scaffold models (User/Post).

The store is cached in-process and re-read on modification time change (`src/lib/hkm-store.ts`), so both processes always see current state.

## Troubleshooting

| Symptom | Fix |
|---|---|
| `EADDRINUSE` on port 3900 | Another dev server is running — stop it or change the port |
| Remote pairing does nothing | The WebSocket service is not running — `cd mini-services/audio-ws && bun run dev` |
| `bun: command not found` in mini-service | Install Bun — the WS service requires it (Node cannot run it) |
| Desktop build: `link.exe not found` | Install Microsoft C++ Build Tools and reopen the terminal |
| Desktop build: WebView2 errors | Let the NSIS bootstrapper install it, or install the WebView2 Runtime manually |
| Prisma `did not initialize yet` | Run `bun run db:generate` then `bun run db:push` |
| State looks stale | `hkm-state.json` is shared state — restart both the app and the WS service |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for development setup, code style, and the pull request process.

## Security

Report vulnerabilities privately — see [SECURITY.md](SECURITY.md).

## License

Released under the [MIT License](LICENSE).
