# Audio Latency in HKM

## Current audio path

The Windows desktop application runs capture, DSP, and output in the Rust
engine under `src-tauri/src/engine/`. Windows endpoint I/O is WASAPI. The
WebView sends control parameters and receives meters; audio samples do not
travel through a Web Audio worklet or a JavaScript output graph. The browser
build is a control-surface preview and does not run the native real-time
engine.

Latency depends on the selected endpoint, its driver, the WASAPI mode and
period, source type, and any configured zone delay. There is no fixed “HKM
latency” figure that applies to every computer or installation.

## Read the live engine status

When the engine is running, the native status reports:

- `sampleRate` — the active render rate.
- `periodFrames` — frames in the active render period.
- `renderMode` — shared or exclusive mode for the active stream.
- `renderChannels` and `renderEndpoint` — current output layout and endpoint.
- `underruns`, `overruns`, and callback timing statistics — indicators of
  whether the selected period is stable on this machine.
- `reportedLatencyMs` — HKM's engine estimate, calculated as the render period
  duration plus 5 ms when the main DSP chain is active. The estimate omits
  capture buffering, Windows/device-internal buffering, DAC group delay, and
  acoustic propagation, so it is not an end-to-end measurement.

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

The current console's normal output route uses the engine's configured mode.
The single-speaker/APO suppression control selects a native output path but
does not expose an exclusive-mode selector. Do not describe that control as
exclusive output.

## Find the cause of audible delay

1. Check the active endpoint, render mode, sample rate, period, and underrun
   count in Hardware Diagnostics.
2. Confirm input capture is coming from the intended device or Windows process
   loopback source. Resampling and capture buffering are outside the
   `reportedLatencyMs` estimate.
3. Check each output zone's configured alignment delay. Zone delay is
   intentional DSP and is independent of the WASAPI period.
4. Measure the path with a loopback or acoustic measurement setup if you need
   end-to-end timing. The live engine estimate is not a substitute for that
   measurement.

Use conservative monitor levels during tests. For a distributed PA, verify
delay, polarity, crossover summation, and coverage at the listening positions.
