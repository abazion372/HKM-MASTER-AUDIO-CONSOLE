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
alignment delay (0-2000 ms). The stream/cue buses stay 0.00 ms in
zero-latency mode.

Key engineering truths:

- **Equal ≠ minimal.** Windows loopback sources structurally carry ~15-35 ms
  more latency than ASIO-direct or IAudioClient3 mic inputs. The engine
  minimizes the slow paths (process-loopback now requests the device-minimum
  buffer first) and the rest is physics.
- **Alignment is the fix for the remainder.** Every channel strip has an
  `inputDelayMs` delay line (0-250 ms, dual-tap crossfaded, pre-preamp).
  Read each channel's live "IN LATENCY" readout (ring occupancy + device
  estimate, published per render pull) and delay the fast sources to match
  the slowest input. All inputs then land on one timeline regardless of
  source type — the practical meaning of "zero latency across all inputs".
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
  lookahead). The estimate omits capture buffering, Windows/device-internal
  buffering, DAC group delay, and acoustic propagation, so it is not an
  end-to-end measurement.
- Per-channel fast meters include a live **input latency (ms)** column
  (`channelLatencyMs`) — the ring occupancy plus device-side estimate per
  strip. 0.0 means an ASIO-direct hardware input or an unbound strip.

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

## Find the cause of audible delay or misaligned inputs

1. Check the active endpoint, render mode, sample rate, period, and underrun
   count in Hardware Diagnostics.
2. Read the per-channel **IN LATENCY** chip in the channel editor: inputs that
   report materially different latencies are misaligned — delay the faster
   ones with the **IN DELAY** knob until all read the same total.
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
