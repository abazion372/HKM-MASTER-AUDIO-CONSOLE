# Physical Output Routing

## Routing model

HKM presents the playback endpoints reported by the active audio platform. In
the Windows desktop app, the native engine enumerates render endpoints and
Windows marks the current default. In the browser build, HKM uses the browser's
audio-output enumeration; browser support and labels vary by browser and
permission state. “OS default route” means Windows or the browser selects the
destination. It is not a named or simulated speaker.

Output connectors are a separate concept from endpoints. HKM creates a jack
target only when all of these are true:

1. Windows reports the exact active endpoint ID.
2. Windows Device Topology reports a jack description and channel mapping for
   that same endpoint.
3. The reported channel range fits the endpoint's current native channel
   count.

Friendly names and channel counts do not establish that a physical connector
exists. If Windows or the driver does not publish a jack description, HKM
shows no jack target for it. This currently requires the native Windows
desktop app; browser APIs do not provide this Windows connector metadata.

The OS-reported endpoint list can contain software endpoints as well as
hardware endpoints. The app does not invent, rename, or claim that an OS
endpoint is a physical loudspeaker. The actual speaker, amplifier, cabling,
and electrical load must be confirmed at the installation.

## Discrete routing behavior

- `IKsJackDescription.ChannelMapping` supplies the Windows speaker-position
  mask; it is not a universal color-to-channel convention. The engine maps a
  physical stereo jack's reported channel ordinal to adjacent interleaved
  stream indices.
- The application can route a verified jack only when its persisted ID is in
  the current, native-verified connector list, the endpoint ID matches the
  active render endpoint, the requested channels exist, and no earlier zone
  already owns that exact jack ID.
- An unverified, stale, duplicate, or incompatible jack assignment is
  metering-only. It does not fall through to a guessed output. The default
  Main PA logical zone follows the explicitly selected playback endpoint or
  the OS default route, using the first stereo pair for its primary feed.
- Direct secondary endpoint routes use the current endpoint ID and are limited
  to one stereo zone per endpoint. HKM does not concatenate stereo blocks or
  guess channel pairs from the endpoint name.
- Role-based assignment is an optional convenience over the currently
  detected jack targets. It does not discover new hardware, change the master
  endpoint, or override existing manual assignments.
- Auto-assignment has no candidates when there are no verified jack targets.

The `front-lr`, `center-lfe`, `rear-lr`, and `side-lr` labels are shown only
when their corresponding Windows channel masks are reported. Other valid
adjacent pairs retain explicit channel labels. Color, connector type, physical
location, and plug-presence status are native Windows metadata when provided;
the color swatch preserves the reported RGB value. Missing metadata is shown
as unknown.

## Stream formats and limits

Windows `WAVEFORMATEXTENSIBLE` channel masks identify stream channel positions.
They do not prove the speaker is connected or that an amplifier is wired to
that connector. The engine requests a channel layout supported by the native
endpoint and maps samples by interleaved channel index. Shared and exclusive
WASAPI modes have different device-ownership and format-negotiation behavior;
exclusive mode can prevent other applications from using that endpoint.

Some drivers publish incomplete, stale, or vendor-specific topology data.
Some do not report physical jacks at all. HKM deliberately prefers no jack
target over an inferred one. Re-scan after changing the Windows speaker layout,
driver, interface, or physical wiring. Jack routes no longer reported by
Windows become metering-only; their saved IDs remain visible as unavailable
until the operator clears or replaces them.

## Operator workflow

1. Select the detected playback endpoint (or leave the route on OS default).
2. Scan ports in the native desktop app to refresh endpoint and connector
   metadata.
3. Wire each logical zone to one verified connector, or use role assignment
   for remaining compatible targets.
4. Confirm the selected endpoint, reported channel layout, Windows speaker
   configuration, amplifier inputs, and speaker wiring before enabling MON.
5. Use the native signal meters and an external acoustic measurement system
   to verify polarity, delay, crossover summation, level, and coverage.

The UI's electrical filter plots do not model loudspeaker acoustics. Crossover
starting points are not installation presets: use the loudspeaker and
amplifier manufacturers' specifications, then measure the installed system.
