# Contributing to HKM Audio System

Thank you for helping build a church-audio console that behaves like real FOH hardware.

## Ground rules (from the external audit — these are binding)

1. **Test first.** Write the failing test that demonstrates the gap, then fix it, then keep it in CI.
2. **Fix the mechanism, not the symptom.** Hiding a control, loosening a clamp, or editing a comment is not a fix.
3. **Protection is not a user feature.** Anything protecting a loudspeaker, amplifier, hearing or system integrity must not be switchable by the controls that change sound.
4. **Fail safe by default.** Defaults must be safe on first run; loudness/punch is a user choice.
5. **Evidence before claims.** "Zero latency", "protected", "real-time safe" require a CI test or a recorded measurement.
6. **Tests must exercise the real code.**

## Prerequisites

- Rust stable toolchain (1.77+), `clippy` component
- Windows 10/11 x64 for audio I/O (the engine core also compiles on Linux via `engine-check/`)

## Development

```bash
cargo run --manifest-path src-native/Cargo.toml          # console (debug)
cargo test --manifest-path src-native/Cargo.toml -- --test-threads=1
cargo clippy --manifest-path src-native/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-obs-plugin/Cargo.toml      # OBS plugin
cargo check --manifest-path engine-check/Cargo.toml       # Linux portability
```

CI (`.github/workflows/ci.yml`) runs all of the above plus `cargo-deny` and
`cargo-audit` supply-chain gates on every push and pull request.

## Where things live

- **Engine**: `src-native/src/engine/` — graph, strips, rails, io (WASAPI/ASIO), clarity, AFS, analyzer, recorder. Compiled straight into the console binary; no IPC/HTTP on the audio path.
- **Console UI**: `src-native/src/ui_*.rs` (egui), `state.rs` (persisted session, `%APPDATA%\HKM Audio System\console-v2.json`).
- **OBS plugin**: `src-obs-plugin/` (independent crate; its shared-memory consumer matches `src-native/src/engine/obs_shm.rs` byte-for-byte).
- **Version bumps**: `scripts/bump-version.sh <x.y.z>` (pure shell; updates Cargo manifests, lockfile entries and the NSIS default).

## Before opening a PR

1. Ensure both test suites pass locally (dev mode is enough locally; CI also runs release mode).
2. Ensure clippy is clean with `-D warnings`.
3. If you touched the DSP path, add/adjust an engine test that proves the behavior (impulse, sweep, or overdrive assertions — see `src-native/src/engine/tests.rs` for the house style).

Use the GitHub issue templates and include reproduction steps, expected vs. actual behavior, and environment details (OS, app version from the About dialog).
