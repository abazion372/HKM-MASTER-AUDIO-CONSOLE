# OBS Studio Integration — Full Feature Map & Professional Workflow

> Research-backed reference (obs-websocket v5 protocol, `libobs` source: `obs-source.h`,
> `obs-properties.h`, `obs-source.c`, OBS docs/knowledgebase) covering **every OBS
> feature relevant to the HKM ↔ OBS bridge**, what is integrated, and how to build the
> tightest professional workflow.

## 1. What we ship today

| Piece | Mechanism | Notes |
|---|---|---|
| **Native OBS source plugin** (`hkm-audio-source.dll`) | `OBS_SOURCE_TYPE_INPUT` + `OBS_SOURCE_AUDIO` input, reads the engine's lock-free shared memory (`Local\HKM_Broadcast_Audio_v1`) | Direct float32 stereo Broadcast Bus audio into OBS — **no virtual cable, no loopback, no feedback loops, PA-mute-safe**. Compatible with OBS Studio 28–33+. Audio is delivered with sample-counted timestamps (drift-free; re-anchors on session resets). |
| **Live loudness telemetry in OBS** (v2.7.0) | SHM reserved slots carry BS.1770 LUFS M/S/I + Loudness Rider gain; shown in the source's Properties panel | The OBS properties panel displays the TRUE broadcast loudness (`S/I/M LUFS | Rider dB`) — verify your stream loudness without leaving OBS. v1-compatible: older engines simply omit the line. |
| **OBS WebSocket v5 remote control** (in-app) | Built-in obs-websocket v5 client (SHA-256 challenge/salt auth per spec) | Scene switching, streaming/recording start/stop from the console's Broadcast workspace; link the recorder to OBS recording. |
| **Optional virtual-cable sink** | Dedicated Stream endpoint (e.g. `CABLE-A Output`) | For OBS versions/setups where the plugin can't be installed; automatic spare-cable detection + loopback-risk warnings. |

## 2. Pro workflow setup (recommended)

1. **Install the plugin** from the console's Broadcast tab (one click; the console detects installed vs. bundled versions and offers updates).
2. In OBS: **Sources → Add → "HKM Audio Console (Broadcast Bus)"**. No settings needed — connection is automatic.
3. Set **OBS Settings → Audio → Sample Rate = 48 kHz** so OBS and the engine are sample-rate matched (the plugin feeds native-rate float; on a mismatch OBS resamples — a 48 kHz project gives a 1:1 sample-locked path).
4. Enable **Loudness Ride** in the console's Broadcast tab (default: ON, target −16 LUFS) for constant studio loudness to OBS (see below).
5. Optional: enable **monitoring** on the source in OBS (Source → Audio Monitoring → Monitor Only) to check the true stream feed on headphones — this monitors the exact OBS input, post-ride, post-limiter.

## 3. Loudness — making the OBS feed constant, studio-grade

The broadcast bus implements the studio-standard two-stage processor chain (EBU R 128 /
ITU-R BS.1770-5 school, FFmpeg `loudnorm` reference architecture):

```
master mix → stream trim → Loudness Rider (slow LUFS AGC) → True-Peak Limiter → OBS
```

- **Loudness Rider** (Broadcast tab, default ON): gain decisions every 100 ms from the
  3 s short-term LUFS of the *final* output (closed loop), target **−16 LUFS** (EBU R 128 s2
  streaming band / AES streaming recommendation), ±1.5 LU punch window (program dynamics
  inside the window are untouched — no "loudness sausage"), slew-limited to 2 dB/s up /
  3 dB/s down (inaudible), R128-style silence gate at −50 LUFS (never amplifies room tone),
  authority clamps +6/−12 dB (configurable).
- **True-Peak Limiter**: 4× oversampled (BS.1770), ceiling −1 dBTP default
  (−2 dBTP recommended if you know your encoder overshoots; set in the CEILING knob),
  lookahead or zero-latency mode follows the master limiter setting.
- **Telemetry**: `M/S/I LUFS + RIDER dB` readout in the console (green when on target,
  amber >4 LU off) and the same numbers inside OBS via the plugin's Properties panel.
- Recommended targets: Twitch/YouTube live **−16 LUFS**, true peak **−1 to −2 dBTP**
  (lossy AAC codecs overshoot ~1 dB on decode — EBU Tech 3344).

## 4. Per-source OBS features the plugin source supports natively

These are OBS-side controls that apply to the HKM source like any other audio source
(all in OBS: **Edit → Advanced Audio Properties**, or the source's context menu):

| OBS feature | Where | Use with HKM |
|---|---|---|
| **Sync offset (ms)** | Advanced Audio Properties | Nudge the HKM feed relative to video/cameras (positive = delay the audio). The plugin already timestamps sample-accurately, so typically 0 ms. |
| **Mono downmix** | Advanced Audio Properties | Force mono for platforms/encoders that want it. |
| **Tracks 1–6** | Advanced Audio Properties | Route HKM to a dedicated track (e.g. track 2 for a clean stream mix while recording takes all six). |
| **Volume % / mute / hide mute** | Source properties | The Broadcast bus is independent of the PA monitor mute by design; you generally never need OBS-side volume. |
| **Audio Monitoring** | Source properties (Monitor & Output) | Headphone-check the exact OBS feed. |
| **Hotkeys** | Settings → Hotkeys | Bind mute/push-to-mute on the HKM source for talk-over control entirely inside OBS. |
| **Filters** | Source → Filters | Add OBS-side filters (noise suppression, etc.) if desired — the engine already provides the full pro chain. |

## 5. obs-websocket v5 — remote control surface

The protocol (default port 4455) offers full remote control: **General** (GetStats,
hotkeys), **Config** (profiles, scene collections, persistent data), **Sources/Inputs**
(Create/Remove/SetMute/SetVolume/SetSettings/PressInputPropertiesButton), **Scenes &
Canvases** (items, transforms, visibility, order), **Filters** (create/enable/index),
**Transitions**, **Outputs**, **Stream & Record** (start/stop/pause/resume/status),
**Media Inputs**, **UI** (studio mode, notifications). Auth: SHA-256
`base64(sha256(password+salt))` → challenge response (implemented in-app since v2.1.0).
Ideas this unlocks: Stream Deck → OBS WS → also trigger the console (scene changes can
fire the engine's test tone for alignment, etc.).

## 6. Feasibility matrix for deeper integrations (researched, not yet built)

| Feature | Feasibility | Notes |
|---|---|---|
| **OBS audio FILTER plugin** (process any OBS source through the HKM engine) | Medium | `OBS_SOURCE_TYPE_FILTER` + `filter_audio` (obs_audio_data) is fully supported by libobs; would let users insert HKM EQ/limiter on ANY OBS source (mic in OBS, not in the console). Requires a second plugin registration in the same DLL. |
| **Sync offset control from the plugin** | Hard/No | `obs_source_set_sync_offset` is host-side (OBS UI/API); plugins may not set their own offset. Not exposed via obs-websocket either. |
| **OBS Plugin Marketplace listing** | Easy (packaging) | Requires the plugin manifest + install layout we already follow; would enable one-click install from OBS 30.2+. |
| **obs_source_info.version migrations / get_defaults2** | Easy | Already `version: 1`; bump + migrate when settings schema changes. |
| **activate/deactivate gated reading** | Easy (deliberately not used) | Our SHM reader is intentionally always-on so OBS-side meters stay live even when the source is not in the active scene. |
| **Composite sub-mix source (audio_render)** | Medium | `OBS_SOURCE_COMPOSITE` + `audio_render` would let a single source render the full multi-bus mix; current stereo bus covers the broadcast use case. |

## 7. Troubleshooting

- **"WAITING" in properties**: the console isn't running LIVE AUDIO (engine not
  started), or an older engine version. Start the engine; the source connects within
  ~100 ms.
- **No loudness line in properties**: engine < v2.7.0 (reserved slots empty). Update.
- **Audio drift/clicks**: ensure OBS sample rate = 48 kHz (Settings → Audio); the plugin
  re-anchors timestamps automatically after session resets.
- **Levels too hot/quiet in OBS**: leave OBS volume at 100% and use the console's
  Loudness Ride + CEILING — that's the calibrated broadcast chain.

*Sources: libobs `obs-source.h` / `obs-properties.h` / `obs-source.c` (master),
obs-websocket v5 generated protocol, OBS knowledgebase (Sync Offset, Settings, Plugin
Marketplace), EBU R 128 / R 128 s2, Tech 3343/3344, ITU-R BS.1770-5.*
