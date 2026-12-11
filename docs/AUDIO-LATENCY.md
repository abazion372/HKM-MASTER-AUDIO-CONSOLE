# Audio Latency in HKM

## Current audio path

The Windows desktop application runs capture, DSP, and output in the Rust
engine under `src-native/src/engine/`. Windows endpoint I/O is WASAPI. The
WebView sends control parameters and receives meters; audio samples do not
travel through a Web Audio worklet or a JavaScript output graph. The browser
build is a control-surface preview and does not run the native real-time
engine.

Latency depends on the selected endpoint, its driver, the WASAPI mode and
period, source type, and any configured zone delay. There is no fixed "HKM
latency" figure that applies to every computer or installation.

## The honest latency budget (per source type, engine-side, @48 kHz)

| Source | Device side | Ring/PLL | SRC | Total vs mix point |
|---|---|---|---|---|
| Mic/line, IAudioClient3 shared-ll | ~3 ms | 8 ms target | 0 (matched) | ~11 ms |
| Mic/line, exclusive | ~buffer/2 | 4 ms | 0 | ~5-8 ms |
| Mic/line, legacy shared | ~10 ms | 14 ms | 0 | ~24 ms |
| Desktop audio / per-app process loopback | device min + Windows engine (~10 ms) + source app buffer | 8-14 ms | 0 | ~25-45 ms |
| Virtual cable capture | cable driver (7-10 ms+) | 8-14 ms | 0 | ~20-30 ms |
| 44.1 kHz device (any of the above) | + resampler staging ~0.7 ms + sinc group delay ~0.7 ms | as above | +1.4 ms | +1.4 ms |
| ASIO hardware inputs (ASIO primary) | driver input latency (0-3 ms, not read back) | 0 (prebuffer-gated 8 ms for WASAPI feeds only) | 0 | ~0-3 ms |
| File playback | arrives via loopback / virtual cable | as above | — | see loopback rows |

Common output path: **+5 ms** per-zone rail limiter lookahead (always on —
punch-preserving; irrelevant on a PA feed), plus any intentional zone
alignment delay (0-2000 ms). Per-zone linear-phase FIR convolution adds
**exactly 0.00 ms** on every machine since v2.6.0 (Gardner hybrid — the wet
path emits its first sample with the input sample that produced it, at any
host period size; before v2.6.0 it carried a machine-dependent 0-2.67 ms
staging delay). The stream/cue buses stay 0.00 ms in zero-latency mode.

Key engineering truths:

- **Equal ≠ minimal.** Windows loopback sources structurally carry ~15-35 ms
  more latency than ASIO-direct or IAudioClient3 mic inputs. The engine
  minimizes the slow paths (process-loopback now requests the device-minimum
  buffer first) and the rest is physics.
- **Automatic input alignment is the engine's fix for the remainder.** Since
  v2.6.0 the console defaults to `ALIGN AUTO` (automatic delay compensation,
  the same doctrine as Pro Tools ADC / Cubase-Logic PDC / digital consoles):
  the engine EMA-tracks every bound input's live latency (~1.5 s smoothing),
  anchors on the slowest one, and delays every faster input by (anchor − own)
  so **all inputs land on one shared timeline with no manual work**. The
  per-channel `inputDelayMs` knob (0-250 ms, dual-tap crossfaded) remains
  available and stays additive on top. Toggle `ALIGN AUTO` in the master top
  bar to return to fully manual alignment; with a single input (or uniform
  inputs) auto alignment applies exactly 0 ms — nothing changes.
- **The glitch-guard cushion decays.** After any underrun, a feed's
  prebuffer gate grows +4 ms (max 16 ms). It now also shrinks back
  (-4 ms per 10 s of clean pulls), so one OS stall can no longer
  permanently raise one input's latency (inputs used to drift apart
  over a session).
- **ASIO-primary WASAPI feeds are prebuffer-paced.** Feeds wait for a full
  8 ms group before draining (no more 0-10 ms occupancy sawtooth jitter),
  and the capture-side occupancy PLL, the prebuffer gate, and the overrun
  trim now share one agreed 8 ms target in ASIO mode.

## Read the live engine status

When the engine is running, the native status reports:

- `sampleRate` — the active render rate.
- `periodFrames` — frames in the active render period.
- `renderMode` — shared or exclusive mode for the active stream.
- `renderChannels` and `renderEndpoint` — current output layout and endpoint.
- `underruns`, `overruns`, and callback timing statistics — indicators of
  whether the selected period is stable on this machine.
- `reportedLatencyMs` — engine estimate: render period duration + 5 ms
  whenever zone rails exist (their limiters always run the punch-preserving
  lookahead) **plus the automatic input alignment anchor while `ALIGN AUTO`
  is engaged**. The estimate omits Windows/device-internal buffering, DAC
  group delay, and acoustic propagation, so it is not an end-to-end
  measurement.
- Per-channel fast meters include a live **input latency (ms)** column
  (`channelLatencyMs`) — the ring occupancy plus device-side estimate per
  strip. 0.0 means an ASIO-direct hardware input or an unbound strip.
- Per-channel fast meters also include the **automatic alignment delay
  (ms)** currently applied by `ALIGN AUTO` (`channelAlignMs`, shown as the
  `+AUTO x.xms` chip next to the live IN LAT readout) and the shared anchor
  (`alignAnchorMs`) all bound inputs are aligned to.

For the reported period duration, use:

```text
period duration (ms) = periodFrames / sampleRate × 1000
```

## Shared and exclusive mode

WASAPI shared mode allows other applications to use the endpoint and lets the
Windows audio engine mix streams. Exclusive mode requests endpoint ownership
and a format/period accepted by the driver; it may prevent other applications
from playing to that endpoint. If an exclusive request cannot be opened, HKM's
engine can recover using shared mode. Check the live `renderMode` instead of
assuming a requested mode became active.

## Capture open ladder & self-healing (v2.7.0)

Input capture opens through a five-stage ladder, tried in order until one
succeeds:

1. `IAudioClient3` WaveRT ~3 ms low-latency shared stream (raw + standard APO)
2. Events-shared with the driver's own mix format
3. Events-shared with `AUDCLNT_STREAMFLAGS_AUTOCONVERTSRC` + common fallback
   formats (rescues `0x88890008` unsupported-format APO quirks)
4. Polling-shared (rescues drivers that reject event callbacks)
5. **Exclusive-mode rescue** — last resort for legacy C-Media/ASIO-class
   capture drivers (e.g. ASUS Xonar DGX / CMI8786) whose shared-mode capture
   APO rejects *every* shared `Initialize`, including the driver's own
   `GetMixFormat()` (the classic `capture init failed ... 0x88890008` /
   `0x888900xx` failure). The stage negotiates a native format via
   `IsFormatSupported`-with-quirks (WAVEFORMATEX + channel-mask fallbacks) and
   opens event-driven or polling exclusive with the driver's default period.

**Self-healing from the first open (stability foundation):** a capture feed
whose initial open fails (device busy at startup, audio service warming up,
driver APO bug) is never dead-listed anymore — since v2.7.0 the feed keeps
retrying with backoff (150 ms → 1.2 s) exactly like lost-stream reconnects,
surfaces the decoded reason in the status line, and comes alive automatically
the moment the driver accepts a stream. Transient `AUDCLNT_E_*` classes
(device-in-use, invalidated, endpoint-not-ready, service-not-running, CPU
usage, buffer alignment, resources invalidated) are retried automatically.

## Capture Endpoint Health Supervisor (v2.8.1)

The v2.7.0 ladder + v2.8.0 arbitration assumed every open failure was
transient contention. A PERMANENTLY rejected endpoint (broken C-Media mux
path, ghost "2-" endpoint instance, endpoint disabled after a driver
reinstall) therefore re-attempted the whole ladder every backoff cycle
forever — re-setting the red banner every ~1.2 s and hammering the driver
with ~25 `Initialize` calls per attempt. v2.8.1 replaces that policy with a
health supervisor so that NO failure class can ever produce a banner loop:

- **Failure classification** (official `audiosessionerror.h` values):
  `AUDCLNT_E_DEVICE_IN_USE` → *Busy* (flat 2.5 s probing); device
  invalidated / service warming up / CPU quota → *Transient* (≤ 8 quick
  retries); everything else → *Hard* (the whole ladder — including the
  device's own mix format in plain shared polling — was rejected).
- **ONE red banner per failure episode** with the full per-stage summary:
  `all 18 open modes rejected — last AUDCLNT_E_DEVICE_IN_USE (0x8889000A)`
  + the actionable hint. During quarantine the operator sees a single amber
  `AUDIO INFO` notice ("offline — auto-recovering in the background").
- **Quarantine with exponential probing** (5 s → 160 s cap): each cycle
  fires ONE cheap shared-mode mix-format `Initialize` (never the full
  ladder). Probe success → bus claim → full open → recovery notice.
- **Immediate bus release on hard failure:** healthy siblings take the
  card's recording pin within one 2 s park poll.
- **Device-state gate:** Disabled / NotPresent / Unplugged endpoints fail
  with the exact Windows-Settings remedy instead of a cryptic code.
- **Diagnostics file:** every episode start, class change and recovery is
  appended to `%APPDATA%\HKM Audio System\capture-diagnostics.log` with the
  full per-stage HRESULT trace — full 8-digit codes + official
  `AUDCLNT_E_*` names. Attach this file to any capture report.

If an input reports `exclusive` capture mode, that endpoint is locked to HKM
while bound (expected on Xonar-class hardware); unbind the input to release
it for other apps.

## Single-card capture-bus arbitration (v2.8.0)

**The real root cause of the persistent Xonar DGX `capture init failed ...
0x8889000A / 0x888900xx` banner:** legacy HDAudio codecs (ASUS Xonar DGX /
C-Media CMI878x, onboard Realtek/Conexant) expose **multiple** capture
endpoints (Microphone, Line In, Aux, Wave, Stereo Mix, What U Hear) that are
all bridged onto the codec's **single hardware recording pin**. Windows can
hold only ONE of those endpoints open at a time. HKM's auto hardware sync
placed every enumerated endpoint on its own console strip ("ALL 13 INPUTS
LOADED") and opened ALL of them at once — the app itself was the "device in
exclusive use by another app" its error banner blamed, and the self-healing
reconnect loop re-spammed that banner every backoff cycle.

Since v2.8.0 each physical card bus is arbitrated — exactly one feed per card:

- **Grouping:** bound capture endpoints whose source name is a classic mux
  source (Microphone / Front·Rear·Internal·External Mic / Line In / Aux /
  Wave / Stereo Mix / What U Hear / Wave Out Mix) and whose parenthesized
  adapter name matches, share one `CaptureBus` slot. Two identical USB mics
  ("Microphone (2- USB …)" vs "(3- USB …)") stay separate devices (Windows'
  duplicate numbering is kept), and multi-stream drivers (VB-CABLE, NDI
  Webcam Tools, MOTU/RME-class per-channel interfaces) are never arbitrated.
- **Ranking:** within a card the PA/broadcast-preferred source claims first
  (Stereo Mix / What U Hear → Wave → Microphone → Line In → Aux; strip order
  breaks ties). Higher ranks stagger their claim so rank 0 deterministically
  wins at startup.
- **Parking, not failing:** sibling strips park with a quiet **amber**
  `AUDIO INFO` notice ("Input '…' PARKED — '…' owns this card's single
  recording bus; auto-switches when free") and their strip OLED shows
  `WASAPI · BUS PARKED`. No red banner, no retry spam, no dead-listed input.
- **Automatic takeover:** parked siblings poll the bus every 2 s and claim it
  the moment the active source unbinds, loses its stream (unplug) or exits.
  A holder whose open fails 3× in a row releases the bus and cools down 5 s
  so a healthy sibling can take over.
- **Hot-swap safety:** the bus registry rides along hot-swaps with stable
  `Arc` identity, so live feeds never lose their lease while inputs are
  re-patched.
- **Honest errors:** if `0x8889000A` still appears while HKM holds the card,
  the holder is genuinely external (e.g. OBS in exclusive mode) — the banner
  says exactly that instead of blaming Windows Exclusive Mode settings.

## Find the cause of audible delay or misaligned inputs

1. Check the active endpoint, render mode, sample rate, period, and underrun
   count in Hardware Diagnostics.
2. With `ALIGN AUTO` on (default since v2.6.0), the engine already delays
   faster inputs to the slowest bound input — check each channel's
   `+AUTO x.xms` chip next to the IN LATENCY readout to see the applied
   compensation. For fully manual alignment, toggle `ALIGN AUTO` off, read
   the per-channel **IN LATENCY** chips, and delay the faster ones with the
   **IN DELAY** knob until all read the same total.
3. Confirm input capture is coming from the intended device or Windows process
   loopback source. Mismatched-rate devices pay an extra ~1.4 ms of
   resampler latency (down from ~3.6 ms).
4. Check each output zone's configured alignment delay. Zone delay is
   intentional DSP and is independent of the WASAPI period.
5. Measure the path with a loopback or acoustic measurement setup if you need
   end-to-end timing. The live engine estimate is not a substitute for that
   measurement.

Use conservative monitor levels during tests. For a distributed PA, verify
delay, polarity, crossover summation, and coverage at the listening positions.
