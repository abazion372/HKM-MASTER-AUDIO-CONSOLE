# External Audit vs. Real System State — Verdict & Remediation Record

**External plan audited:** `HKM_REMEDIATION_PLAN (2).md`, based on the v2.1.5 snapshot.
**Real state audited against:** this repository at v2.2.0 (commit `41c40d1`) — *not* v2.1.5 — because the v2.2.0 full signal-path remediation (PA punch, EQ/crossover real controls, cushion decay, pumping elimination) landed between the two snapshots.
**Verification method:** every finding re-checked in the current code with file:line evidence before any fix; findings already closed by v2.2.0 are marked as such, not re-credited as new work.
**Result:** 3 findings were stale (already fixed), 8 were genuine, all 8 are now fixed in v2.3.0 (commit `2234aad`) — see the verdict table.

---

## Verdict table

| ID | External-audit claim (vs v2.1.5) | Real state at v2.2.0 | Verdict | Action in v2.3.0 |
|---|---|---|---|---|
| D-1 | Limiter + protection off by default; engine/console defaults disagree; no commissioning | Still true: `state.rs` zone+master `limiter_enabled: false`, `ProtectionProfile::default().enabled: false`, `audio_profile_rev` migration actively **disabled** limiters | **GENUINE** | Fixed: defaults ON (−0.3 dBFS), protection profile ON, rev-3 migration re-arms limiters, clean-reset keeps them, agreement tests added |
| D-1 (commissioning flow) | Driver-class commissioning before leaving Standby | `commissioning_override` existed only as a schema escape hatch; STBY had no gate; the PROTECT button was the only flow | **PARTIAL** | Defaults now make every fresh zone protected (mandatory rail); full wizard-style commissioning remains open P2 work, tracked below |
| Q-1a | Memoryless tanh soft clip above 0.96, no oversampling | Still true for the limiter-OFF guard path; the limiter-ON path is a 4× oversampled true-peak limiter with mode-aware hold | **PARTIAL (by design)** | With D-1 fixed the default path now runs the oversampled limiter; the tanh ceiling remains only as the final documented guard when an operator explicitly disables a limiter (commissioning override) |
| Q-1b | Console boots the coloured "CLEAN PUNCH" preset (focus 38%, air 22%, bass 32%) | Still true on the native console: `ClarityModel::default() = preset("clean-punch")`; auto-loudness + mono-bass fold had already been removed by v2.2.0 | **GENUINE** | Fixed: default is now `reference-pure` (bit-transparent); CLEAN PUNCH stays a 1-click preset |
| Q-1c/Q-1d | Windows mixer in path; underrun fade dips | By-design trade-offs (process-loopback requires shared mode; fades prevent clicks); documented honestly | **NOT A DEFECT** | Documented in README/AUDIO-LATENCY (Reference profile = ASIO/exclusive for live use) |
| N-2 | Zero-lookahead limiter true-peak unproven | v2.2.0 already forced **all PA rails to the 5 ms lookahead mastering curve** and added `audit_n2_zero_latency_and_lookahead_true_peak_4x_compliance` at 44.1/48/96 kHz | **ALREADY FIXED (stale)** | None — verified, not re-fixed |
| LAT-1 | Default input is system loopback, no honest label | Still true: `source_mode: "desktop-audio"` default, no loopback-latency disclosure | **GENUINE (label)** | Fixed label side: DSP panel + IN LAT readouts disclose the ~1 OS-period loopback cost and the alignment procedure. The default itself stays — process-loopback **is the product's core feature** (church media capture); changing it would break the primary use case |
| LAT-2 | Capture ring cushion 8/14 ms | Cushion is adaptive since v2.2.0 (grows on underrun) | **STALE** | Base cushion sizes are device-class constants, now covered by the honest IN LAT readout |
| LAT-3 | Cushion only grows, never decays | **Already fixed in v2.2.0** (decay after 10 s clean pulls, reset on stream rebuild) but the logic was inline and untested | **STALE + NEW GAP** | Extracted to pure `cushion_after_underrun`/`cushion_after_clean_pull` + unit test (`audit_lat3_cushion_ratchets_up_on_underrun_and_decays_after_stability`) |
| LAT-4 | Achieved period not surfaced | `period_frames`/`render_mode` computed but never shown in the native console | **GENUINE** | Render mode already surfaced in DSP panel; engine-reported latency (which includes the actual period) now shown in header OLED, Overview tile and DSP panel |
| LAT-5 | Fallback ladder can land on 20 ms buffers, stage not surfaced | v2.2.0 already made process-loopback request device-minimum first; ladder still exists as resilience; render stage surfaced via `render_mode` | **PARTIAL** | Accepted: the ladder is the documented failover (stage surfaced); 20 ms is the last-resort stage, not the first |
| LAT-6 | `reportedLatencyMs` understates reality; console shows "0.0 ms" | **Worse than the audit knew**: the console *guessed* 0.0 ms from UI flags while the engine always ran 5 ms rail lookahead; `reported_latency_ms` and `channel_latency_ms` were dead telemetry (computed, never rendered) | **GENUINE (biggest honesty gap)** | Fixed: all latency readouts now render the engine-reported number; per-strip IN LAT on every channel OLED + Path Processing; ZL toggle relabeled "Stream ZL (PA rails stay 5 ms LA)" |
| S-1 | No Convenience vs Reference profiles | True — only individual toggles exist | **PARTIAL (design note, P2)** | Labels made honest (exclusive ~2.7 ms, ASIO implicit); a first-run profile wizard remains open P2 work |
| F-1 | 4 mix buses unverified | Verified real: `MAX_BUSES=4` with allocated `MixBusNode`s, per-strip sends, bus→rail sourcing, UI routing + test `audit_hkm002_...` | **VERIFIED FIXED** | None |
| F-2 | Scene recall protection + undo unverified | Verified real: protection-safe recall (`RecallScope::protection_safe` default true, min-HPF clamp), single-step undo memory | **VERIFIED FIXED** | None |
| H-5 residuals | No `cargo audit`/`cargo-deny` in CI | True | **GENUINE** | CI now runs `cargo-deny` (advisories/bans/licenses/sources) + `cargo-audit` on both shipped lockfiles, plus a Linux engine-portability check |
| M-5/V-1 | Unmeasured latency/quality on hardware | Still true — no Windows audio hardware or measurement rig in the sandbox | **OPEN (honest)** | All latency numbers in docs remain code-derived estimates; the V-1 hardware evidence run (loopback impulse per mode, THD+N, true-peak overshoot) is still required before BETA-READY claims |

## Also fixed (gaps the external audit missed — found during verification)

1. **"0.00 ms DSP" readouts contradicted the engine** (header OLED, Overview tile, DSP panel computed latency from UI flags) — replaced with engine-reported values everywhere.
2. **Dead telemetry** — `FastMeters.channel_latency_ms` and `EngineStatus.reported_latency_ms` were computed every pull but never rendered by the native console.
3. **Ceiling drift** — `reset_clean_unity` set −1.0 dBFS while boot default was −0.3 dBFS (a "clean reset" silently changed the safety ceiling); both now −0.3, and the reset no longer disarms the master limiter.
4. **IN DELAY existed only in the removed web UI** — the engine's per-strip alignment delay (dual-tap crossfaded DelayLine) had no native knob; ported to Path Processing with an IN LAT readout, so input alignment survives the web-stack removal.
5. **Cushion logic was untestable** — extracted to pure functions, now unit-tested in CI.

## Removed with the web stack (v2.3.0)

The external audit's security findings H-2/M-3/M-4 concerned the legacy web stack (WebSocket role self-assertion, local API auth, weak pairing). The pure-Rust transition resolves them **by removal**: the Next.js console + HTTP API, the bun WebSocket relay (`mini-services/audio-ws`), and the Capacitor companion app no longer exist, so the console has **zero listening sockets**. The honest consequence is documented in the README: remote companion control is gone until a pure-Rust companion server is built — it was removed rather than left broken.

## Remaining open work (not fixed in v2.3.0 — tracked honestly)

- **P2:** driver-class commissioning wizard (the safe defaults + mandatory rail already cover the D-1 acceptance: a fresh session cannot send above-ceiling signal).
- **P2:** first-run Convenience vs Reference profile selection.
- **P3:** `SAFETY` comment coverage over remaining `unsafe` blocks; lock-free event queue replacing `eprintln!` on error paths; f32/f64 inter-stage precision policy doc.
- **P0 for BETA:** V-1 hardware evidence run (loopback impulse latency per mode, THD+N, aliasing, true-peak overshoot at 44.1/48/96 kHz) — requires real Windows audio hardware; all current latency figures remain code-derived estimates.
