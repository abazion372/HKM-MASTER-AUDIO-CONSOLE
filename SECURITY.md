# Security Policy

## Supported versions

| Version | Status |
|---------|--------|
| 2.3.x   | Active — pure-Rust console (`src-native`), no in-app listening sockets |
| 2.0.x–2.2.x | Legacy hybrid (native console + web stack) — security fixes only |
| 1.4.x   | Legacy Tauri/Next stack — security fixes only |

## Attack surface (v2.3.0)

- **v2.3.0 removed the entire web stack** (Next.js console + HTTP API, bun WebSocket companion relay, Capacitor mobile app). The console now has **zero listening sockets** — there is no HTTP, WebSocket, or RPC server inside the product.
- The only outbound network surface is the **OBS WebSocket v5 client** (`src-native/src/obs_ws.rs`, connects to OBS on the LAN, challenge-response authenticated, password encrypted at rest with Windows DPAPI) and the **auto-updater** (`src-native/src/updater.rs`, GitHub Releases over TLS, Minisign/Ed25519 signature verification before any install).
- Loudspeaker/loudness protection is enforced **engine-side** (`rail.rs` mandatory limiter + protective HPF) and cannot be bypassed by console state; the only escape hatch is an explicit `commissioning_override` in the session file, which is logged and never set by UI.
- Panic fences latch the DSP to silence until an operator re-arms.

## Reporting a vulnerability

Use the private GitHub vulnerability reporting flow on this repository. Please
include reproduction steps, affected binary version (About dialog), and whether
the OBS WebSocket client or updater is involved. Do not open public issues for
security problems.

## Scope

- Memory safety issues in the DSP/render path (including `unsafe` blocks — each must carry a `SAFETY` justification)
- Weaknesses in OBS WebSocket authentication or stored-credential handling
- Updater signature verification weaknesses
- CI/signing-key hygiene (private keys must never be committed)
- Out of scope: OBS itself, the operating system, users' OBS WebSocket passwords shared deliberately
