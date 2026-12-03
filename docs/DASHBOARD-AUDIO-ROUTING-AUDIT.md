> Historical audit (web-console era). The Next.js/Tauri web console and its
> port-3900 surface were removed completely in v2.3.0; kept for the record.

# Dashboard and Output DSP Audit

**Scope:** Windows desktop audio endpoint discovery, discrete speaker routing,
output EQ and crossover behavior, and the console navigation shown in the
provided screenshot. The screenshot was treated as a visual reference only;
its wiring instructions were not treated as instructions to change real
hardware.

## Findings and changes

| Area | Audit finding | Change |
| --- | --- | --- |
| Endpoint discovery | Startup and “send to speakers” flows could pick the first endpoint by friendly name/order. Endpoint names do not establish which device is connected to the installed PA. | The system route remains OS default unless the operator selects an enumerated endpoint. The send-to-speakers flow no longer silently changes endpoints. |
| Synthetic hardware | A simulated card and channel-count-based jack fabrication could present unconnected connectors as real patch targets. | Removed simulated output injection and inferred jack targets. Only current Windows jack descriptors matching the exact enumerated endpoint can create desktop jack targets. |
| Stale assignments | The native graph previously accepted a saved jack ID based on its string/channel layout even after Windows stopped reporting that connector. | The live verified jack-ID set is sent to the native engine. Unverified, stale, duplicate, wrong-endpoint, or out-of-range routes are metering-only. The graph no longer falls back to stereo output when explicit routes are invalid. |
| Conflicting routes | Multiple zones could claim one connector; secondary zones could be concatenated onto one endpoint, producing an invalid output block. | UI and engine guard jack conflicts. Direct secondary endpoint assignment is limited to one stereo zone per endpoint. |
| Jack identity | Jack colors and standard 5.1/7.1 positions were previously inferred from names/channel counts and described as universal. | Position labels follow the reported speaker-channel mask. Color and connector details come from Windows metadata; unknown values remain unknown. Other detected pairs use explicit channel labels. |
| Crossovers | The old “BW18” selection did not match the engine filter implementation. An invalid HPF/LPF order could send full range to a rail. | Legacy BW18 settings migrate to LR24. UI and engine now offer the implemented LR12 and LR24 alignments; a collapsed passband raises a visible warning and mutes the rail until corrected. |
| EQ graph | The previous graph was an approximation and could disagree with the native EQ. | The displayed response is calculated from the engine's Cytomic TPT-SVF coefficient model at the selected sample rate. EQ offers peaking, shelves, HPF, LPF, notch, and all-pass filters. |
| Bass voicing | A “deep bass” control without a bounded filter and crossover context could invite unsafe boost. A digital limiter alone does not model driver excursion or thermal limits. | Sub-zone voicing is a restrained +1 dB low shelf or peaking filter and is disabled until a valid HPF/LPF passband and rail limiter are enabled. The UI warns that excursion safety still depends on the loudspeaker specification and measurement. |
| Console navigation | The six primary areas read as numbered checklist stages. | Reworked the persistent navigation into compact console module controls and renamed menu/search entries to Mixer, DSP, EQ, Crossover, Amplifiers, and Patchbay. |
| Desktop development startup | The Next.js scripts and Tauri `devUrl` use port 3900 while the native startup probe still checked port 3000. | The startup health probe now follows the configured loopback URL and the Tauri capability allowlist matches port 3900; stale port-3000 entries were removed. |

## Research basis

- Windows endpoint enumeration supplies current render devices, including
  endpoint identity and the system default. Applications should enumerate
  devices rather than assume endpoint order or a friendly name identifies a
  particular speaker system. [Microsoft: Enumerating Audio Devices](https://learn.microsoft.com/en-us/windows/win32/coreaudio/enumerating-audio-devices)
- `WAVEFORMATEXTENSIBLE` carries a channel mask that assigns stream channels
  to speaker positions. This describes stream layout, not installed speaker
  identity or connector presence. [Microsoft: WAVEFORMATEXTENSIBLE](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ksmedia/ns-ksmedia-waveformatextensible)
- Windows exposes physical endpoint speaker information separately from
  connector topology. HKM uses native `IKsJackDescription` metadata for
  routable jack targets and does not infer jacks from a channel count.
  [Microsoft: Physical Speakers Property](https://learn.microsoft.com/en-us/windows/win32/coreaudio/pkey-audioendpoint-physicalspeakers)
- WASAPI exclusive streams require format/device negotiation and can prevent
  other applications from using the endpoint. Shared versus exclusive mode is
  a device policy choice, not a speaker-safety feature.
  [Microsoft: Exclusive-Mode Streams](https://learn.microsoft.com/en-us/windows/desktop/coreaudio/exclusive-mode-streams)
- Linkwitz–Riley alignments describe electrical filter behavior and summation
  properties. They do not select a safe crossover for a particular cabinet or
  guarantee acoustic alignment in a room.
  [Linkwitz Lab: Filters](https://www.linkwitzlab.com/filters.htm),
  [Crossovers](https://www.linkwitzlab.com/crossovers.htm)
- The EQ rack supports multiple filter shapes; its implementation and
  frequency-response plot are tied to the native TPT-SVF implementation.
  The RBJ cookbook remains a useful reference for common digital EQ filter
  families and response behavior, but the rack does not claim to use RBJ
  coefficients. [Audio EQ Cookbook](https://webaudio.github.io/Audio-EQ-Cookbook/audio-eq-cookbook.html)
- EBU R128 and Tech 3343 describe loudness and programme monitoring practice.
  They do not define a complete installed-loudspeaker protection design for a
  church PA. [EBU R128](https://tech.ebu.ch/files/live/sites/tech/files/shared/r/r128v3_0.pdf),
  [EBU Tech 3343](https://tech.ebu.ch/docs/tech/tech3343.pdf)

## Remaining system limits

Windows and browser device APIs cannot prove that a speaker is physically
connected, identify the cabinet model, read its impedance or excursion limit,
or verify amplifier gain, wiring polarity, room response, and coverage. Some
drivers do not expose connector topology, so the safe available jack list may
be empty even when a multichannel interface is installed. OS-reported playback
endpoints can include virtual devices; the operator remains responsible for
choosing the intended endpoint.

The output rail limiter is a digital signal ceiling, not a substitute for
manufacturer-derived voltage/power limits, amplifier protection, thermal
protection, excursion modeling, or acoustic commissioning. The “SUPER DEEP”
button applies only a small EQ voicing; it does not generate subharmonics or
extend the loudspeaker's rated response. Confirm the manufacturer's operating
band and measure the installed system before use.

These changes address the audited application behavior and align the signal
model with documented Windows audio layouts and filter math. They do not
constitute certification against every broadcast, electrical, life-safety, or
venue-specific standard. That requires validating the actual interface,
amplifiers, loudspeakers, installation, and operational procedures.
