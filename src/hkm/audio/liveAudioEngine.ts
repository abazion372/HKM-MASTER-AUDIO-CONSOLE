/**
 * HKM native audio engine — webview control-plane adapter.
 *
 * v1.5: ALL audio processing runs in Rust (`src-tauri/src/engine/`). This
 * module keeps the exact public API the console UI always consumed, but it
 * no longer owns any WebAudio graph, AudioWorklet, MediaStream or IPC audio
 * byte. It forwards parameters (channels / DSP / zones / monitor) to the
 * Rust engine over `engine_apply_config` and polls meter/telemetry
 * snapshots back. The webview is a pure control surface.
 *
 * Browser (non-Tauri) preview: the adapter degrades to inert defaults so
 * the console still renders; starting the engine surfaces a clear error.
 */

import type {
  AudioSourceSimulation,
  DspConfig,
  InputChannel,
  OutputRailTelemetry,
  SignalTelemetry,
  SpeakerZone,
} from '../types/audio.ts';
import {
  INITIAL_DESKTOP_BRIDGE_STATE,
  type SystemAudioBridgeState,
  type SystemAudioCaptureMethod,
} from './systemAudioBridge.ts';
import {
  getTauriCore,
  listEngineDevices,
  type EngineStatus,
} from '../utils/nativeDesktopAudio.ts';
import { isDesktopApp } from '../utils/appApi.ts';
import type { AudioOutputDevice } from '../types/audio.ts';

export type {
  SpecializedDesktopInterface,
  SystemAudioBridgeState,
  SystemAudioCaptureMethod,
  DesktopBridgeLoopbackRisk,
} from './systemAudioBridge.ts';
export { INITIAL_DESKTOP_BRIDGE_STATE } from './systemAudioBridge.ts';

/** Pre/post master FFT spectrum snapshot (2048 bins, dB). */
export interface SpectrumSnapshot {
  frequencies: Float32Array;
  preDb: Float32Array;
  postDb: Float32Array;
}

export interface FastMeterSnapshot {
  isRunning: boolean;
  preRmsDb: number;
  postRmsDb: number;
  postLRmsDb: number;
  postRRmsDb: number;
  postPeakDb: number;
  postLPeakDb: number;
  postRPeakDb: number;
  capturedChannels: number;
  channelRmsDb: number[];
  channelPeakDb: number[];
  channelCompGrDb: number[];
  /** Live input pipeline latency per channel (ms): ring occupancy + device estimate.
   *  0 = ASIO-direct hardware input (0 ms engine-side) or unbound strip. */
  channelLatencyMs: number[];
  masterGrDb: number;
}

export interface AudioRecoveryEvent {
  reason: string;
  recoveryCount: number;
  timestamp: number;
}

interface EngineMonitorParams {
  audible: boolean;
  levelDb: number;
  talkbackActive: boolean;
  emergencyMute: boolean;
  outputEndpointId: string | null;
  streamEndpointId: string | null;
  rawOutput: {
    enabled: boolean;
    endpointId: string | null;
    channels: number | null;
    exclusive: boolean;
  };
}

interface EngineConfigPayload {
  sourceMode: string;
  channels: InputChannel[];
  dsp: DspConfig;
  zones: SpeakerZone[];
  verifiedOutputJackIds: string[];
  monitor: EngineMonitorParams;
}

interface NativeFastMeters {
  isRunning: boolean;
  sampleRate: number;
  preRmsDb: number;
  postRmsDb: number;
  postLRmsDb: number;
  postRRmsDb: number;
  postPeakDb: number;
  postLPeakDb: number;
  postRPeakDb: number;
  capturedChannels: number;
  channelRmsDb: number[];
  channelPeakDb: number[];
  channelCompGrDb: number[];
  channelLatencyMs: number[];
  masterGrDb: number;
  limiterGrDb: number;
  railTelemetry: Record<string, OutputRailTelemetry>;
  underruns: number;
  overruns: number;
}

interface NativeSpectrum {
  frequencies: number[];
  preDb: number[];
  postDb: number[];
}

const IDLE_TELEMETRY_BASE: SignalTelemetry = {
  source: 'live-mic',
  isRunning: false,
  sampleRate: 48000,
  activeInputLabel: null,
  capturedChannels: 0,
  preRmsDb: -96,
  postRmsDb: -96,
  postLRmsDb: -96,
  postRRmsDb: -96,
  prePeakDb: -96,
  postPeakDb: -96,
  postLPeakDb: -96,
  postRPeakDb: -96,
  estimatedLufs: -70,
  gainReductionDb: 0,
  noiseFloorDb: -96,
  channelLevels: [],
  feedbackRisk: {
    detected: false,
    severity: 'clear',
    frequencyHz: null,
    heldSec: 0,
    prominenceDb: 0,
    persistenceSec: 0,
    confidence: 0,
  },
  humRisk: {
    detected: false,
    fundamentalHz: null,
    harmonic100Db: -96,
    harmonic150Db: -96,
    confidence: 0,
  },
  mudRisk: { detected: false, bandEnergyDb: -96, centerHz: 220 },
  clippingEvents: 0,
};

function idleTelemetry(source: AudioSourceSimulation, sampleRate: number): SignalTelemetry {
  return { ...IDLE_TELEMETRY_BASE, source, sampleRate };
}

const EMPTY_SPECTRUM = {
  frequencies: new Float32Array(2048),
  preDb: new Float32Array(2048).fill(-96),
  postDb: new Float32Array(2048).fill(-96),
};

class NativeEngineAdapter {
  private running = false;
  private sourceMode: AudioSourceSimulation = 'live-mic';
  private lastChannels: InputChannel[] = [];
  private lastDsp: DspConfig | null = null;
  private lastZones: SpeakerZone[] = [];
  private verifiedOutputJackIds: string[] = [];
  private monitor: EngineMonitorParams = {
    audible: false,
    levelDb: 0,
    talkbackActive: false,
    emergencyMute: false,
    outputEndpointId: null,
    streamEndpointId: null,
    rawOutput: { enabled: false, endpointId: null, channels: null, exclusive: false },
  };
  private knownDeviceChannelCounts: Record<string, number> = {};
  private desktopMethod: SystemAudioCaptureMethod = isDesktopApp() ? 'native-wasapi' : 'display-media';
  private specializedDevice: { deviceId: string | null; label?: string | null } | null = null;
  private isolationActive = false;

  private statusCache: EngineStatus | null = null;
  private metersCache: NativeFastMeters | null = null;
  private telemetryCache: SignalTelemetry = idleTelemetry('live-mic', 48000);
  private spectrumCache = EMPTY_SPECTRUM;
  private lastMetersPoll = 0;
  private lastTelemetryPoll = 0;
  private pollTimer: number | null = null;

  private recoveryCount = 0;
  private recoverySubs = new Set<(evt: AudioRecoveryEvent) => void>();
  private bridgeSubs = new Set<(state: SystemAudioBridgeState) => void>();
  private bridgeState: SystemAudioBridgeState = INITIAL_DESKTOP_BRIDGE_STATE;
  private onSourceEnded: (() => void) | null = null;
  private onInputsUnlocked: (() => void) | null = null;
  private onOutputFallback: ((staleId: string, reason: string) => void) | null = null;

  /** Single-flight coalescing config dispatcher:
   *  At most ONE `engine_apply_config` IPC is ever in flight at a time. Rapid
   *  fader/EQ/knob drags coalesce in memory so Tauri's thread pool can NEVER
   *  apply stale snapshots out of order or build up an IPC backlog. */
  private configInFlight = false;
  private pendingConfig: EngineConfigPayload | null = null;
  private pollInFlight = false;
  private autoRecoverInFlight = false;
  private spectrumDemandUntil = 0;
  private lastReportedError: string | null = null;

  private invoke<T>(command: string, args?: unknown): Promise<T> | null {
    const core = getTauriCore();
    if (!core?.invoke) return null;
    return core.invoke<T>(command, args);
  }

  private buildConfig(): EngineConfigPayload {
    return {
      sourceMode: this.sourceMode,
      channels: this.lastChannels,
      dsp:
        this.lastDsp ?? {
          bypassed: false,
          inputTrimDb: 0,
          hpfEnabled: false,
          hpfHz: 20,
          lpfEnabled: false,
          lpfHz: 20000,
          eqBands: [],
          compressor: { enabled: false, thresholdDb: -18, ratio: 2.5, attackMs: 12, releaseMs: 140, makeupDb: 0 },
          limiter: { enabled: true, ceilingDb: -1, releaseMs: 80 },
          gate: { enabled: false, thresholdDb: -48, rangeDb: -24 },
          deEsser: { enabled: false, frequencyHz: 6200, thresholdDb: -22 },
          polarityInverted: false,
          stereoWidth: 1,
          masterDelayMs: 0,
          masterOutputGainDb: 0,
          clarity: {
            enabled: true,
            profile: 'studio-clarity',
            deMudPct: 45,
            focusPct: 38,
            airSilkPct: 35,
            deepBassPct: 30,
            gluePct: 35,
            spacePct: 35,
            smallSpeakerGuard: false,
            autoLoudnessMatch: true,
          },
        },
      zones: this.lastZones,
      verifiedOutputJackIds: this.verifiedOutputJackIds,
      monitor: {
        ...this.monitor,
        rawOutput: { ...this.monitor.rawOutput },
      },
    };
  }

  private handleStatusUpdate(status: EngineStatus): void {
    this.statusCache = status;
    const recoveries = status.recoveries ?? 0;
    if (recoveries > this.recoveryCount) {
      this.recoveryCount = recoveries;
      const evt: AudioRecoveryEvent = {
        reason: status.lastError ? `Native stream rebuild: ${status.lastError}` : 'Native stream auto-recovered',
        recoveryCount: recoveries,
        timestamp: Date.now(),
      };
      this.recoverySubs.forEach((cb) => cb(evt));
    }
    if (status.lastError && status.lastError !== this.lastReportedError) {
      this.lastReportedError = status.lastError;
      this.recoverySubs.forEach((cb) =>
        cb({
          reason: status.lastError ?? 'Native audio warning',
          recoveryCount: this.recoveryCount,
          timestamp: Date.now(),
        })
      );
    } else if (!status.lastError) {
      this.lastReportedError = null;
    }
  }

  /** Push the latest config snapshot using strict single-flight coalescing. */
  private pushConfig(): void {
    if (!getTauriCore()?.invoke) return;
    this.pendingConfig = this.buildConfig();
    if (this.configInFlight) return;
    void this.drainPendingConfig();
  }

  private async drainPendingConfig(): Promise<void> {
    if (this.configInFlight) return;
    this.configInFlight = true;
    try {
      while (this.pendingConfig !== null) {
        const nextCfg = this.pendingConfig;
        this.pendingConfig = null;
        if (!this.running) break;
        const call = this.invoke<EngineStatus>('engine_apply_config', { config: nextCfg });
        if (!call) break;
        try {
          const status = await call;
          if (status) {
            this.handleStatusUpdate(status);
          }
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          if (msg && msg !== this.lastReportedError) {
            this.lastReportedError = msg;
            this.recoverySubs.forEach((cb) =>
              cb({
                reason: `Config sync warning: ${msg}`,
                recoveryCount: this.recoveryCount,
                timestamp: Date.now(),
              })
            );
          }
        }
      }
    } finally {
      this.configInFlight = false;
      if (this.pendingConfig !== null && this.running) {
        void this.drainPendingConfig();
      }
    }
  }

  // -----------------------------------------------------------------
  // Lifecycle
  // -----------------------------------------------------------------

  async start(
    source: AudioSourceSimulation,
    dsp: DspConfig,
    channels: InputChannel[]
  ): Promise<void> {
    if (!isDesktopApp() || !getTauriCore()?.invoke) {
      throw new Error(
        'The native audio engine requires the HKM Windows desktop app. (Browser preview cannot process live audio.)'
      );
    }
    this.sourceMode = source;
    this.lastDsp = dsp;
    this.lastChannels = channels;
    const call = this.invoke<EngineStatus>('engine_start', { config: this.buildConfig() });
    if (!call) {
      throw new Error('Desktop audio runtime is not active.');
    }
    const status = await call;
    this.statusCache = status;
    this.running = status.running;
    this.pendingConfig = null;
    this.lastReportedError = null;
    if (this.running) {
      this.startPolling();
      this.updateBridgeState({
        active: true,
        loopbackRisk:
          this.sourceMode === 'desktop-audio' && this.desktopMethod === 'native-wasapi'
            ? 'safe-process-excluded'
            : 'idle',
        sampleRate: status.sampleRate,
        inputLabel:
          this.sourceMode === 'desktop-audio'
            ? 'Desktop Audio (All Apps)'
            : channels.find((c) => c.hardwareInputId)?.hardwareInputLabel ?? null,
      });
    } else {
      throw new Error(status.lastError ?? 'Native engine failed to start.');
    }
  }

  stop(): void {
    this.running = false;
    this.stopPolling();
    this.invoke('engine_stop');
    this.telemetryCache = idleTelemetry(this.sourceMode, this.getSampleRate());
    this.metersCache = null;
    this.updateBridgeState({ active: false, sampleRate: null });
  }

  async recoverAudioGraph(_reason?: string, force = false): Promise<boolean> {
    if (!force && !this.running) return false;
    try {
      const status = await this.invoke<EngineStatus>('engine_restart');
      if (status) {
        this.statusCache = status;
        return Boolean(status.running);
      }
    } catch {
      /* keep old state; status polling reports errors */
    }
    return false;
  }

  getIsRunning(): boolean {
    return this.running;
  }

  getSampleRate(): number {
    return this.statusCache?.sampleRate ?? 48000;
  }

  getActiveInputLabel(): string | null {
    return this.telemetryCache.activeInputLabel;
  }

  getSignalGraphReport(): Record<string, unknown> {
    const s = this.statusCache;
    return {
      built: this.running,
      sampleRate: s?.sampleRate ?? 48000,
      native: true,
      renderMode: s?.renderMode ?? null,
      renderChannels: s?.renderChannels ?? 2,
      periodFrames: s?.periodFrames ?? 0,
      underruns: s?.underruns ?? 0,
      overruns: s?.overruns ?? 0,
    };
  }

  // -----------------------------------------------------------------
  // Config setters (UI → engine)
  // -----------------------------------------------------------------

  applyChannels(channels: InputChannel[]): void {
    this.lastChannels = channels;
    if (this.running) this.pushConfig();
  }

  applyDsp(dsp: DspConfig): void {
    this.lastDsp = dsp;
    if (this.running) this.pushConfig();
  }

  applySpeakerZones(zones: SpeakerZone[]): void {
    this.lastZones = zones;
    if (this.running) this.pushConfig();
  }

  async syncChannelHardwareInputs(channels: InputChannel[]): Promise<void> {
    // Bindings are part of the engine config; the Rust side reconciles the
    // capture stream set when the binding signature changes.
    this.applyChannels(channels);
  }

  setMonitorAudible(audible: boolean): void {
    this.monitor.audible = audible;
    if (this.running) this.pushConfig();
  }

  setMonitorLevelDb(levelDb: number): void {
    this.monitor.levelDb = Math.min(6, Math.max(-48, levelDb));
    if (this.running) this.pushConfig();
  }

  setTalkbackActive(active: boolean): void {
    this.monitor.talkbackActive = active;
    if (this.running) this.pushConfig();
  }

  setEmergencyMute(muted: boolean): void {
    this.monitor.emergencyMute = muted;
    if (this.running) this.pushConfig();
  }

  async setOutputDevice(deviceId?: string | null): Promise<boolean> {
    const clean = deviceId && deviceId !== '' ? deviceId.split('::')[0] : null;
    const id = clean && clean !== 'default' ? clean : null;
    if (id) {
      // validate against the native endpoint list (no silent stale routing)
      const devices = await listEngineDevices();
      const exists = devices.some((d) => d.id === id && d.direction === 'render');
      if (!exists) {
        this.onOutputFallback?.(id, 'Selected output endpoint is no longer present');
        return false;
      }
    }
    // Deduplicate identical endpoint selections so we NEVER trigger a redundant
    // stream teardown/rebuild while the same output is already active!
    if (this.monitor.outputEndpointId === id && this.running && !this.statusCache?.lastError) {
      return true;
    }
    this.monitor.outputEndpointId = id;
    if (this.running) this.pushConfig();
    return true;
  }

  getPreferredOutputDeviceId(): string | null {
    return this.monitor.outputEndpointId;
  }

  setStreamOutputDevice(deviceId?: string | null): void {
    const id = deviceId && deviceId !== '' ? deviceId : null;
    this.monitor.streamEndpointId = id && id !== 'default' && id !== 'none' ? id : null;
    if (this.running) this.pushConfig();
  }

  getPreferredStreamOutputDeviceId(): string | null {
    return this.monitor.streamEndpointId;
  }

  /**
   * Single-speaker / raw native path override. In the v1.5 engine ALL output
   * is native; this arms the exclusive-mode endpoint override (bit-perfect,
   * no shared mixer / APO interference) on the chosen device. Resolves to
   * false when the desktop runtime is unavailable.
   */
  async setRawOutputEnabled(
    enabled: boolean,
    endpointId?: string | null,
    opts?: { channels?: number; exclusive?: boolean }
  ): Promise<boolean> {
    if (!isDesktopApp() || !getTauriCore()?.invoke) return false;
    this.monitor.rawOutput = {
      enabled,
      endpointId: endpointId || null,
      channels: opts?.channels ?? null,
      exclusive: opts?.exclusive === true,
    };
    if (this.running) this.pushConfig();
    return true;
  }

  isRawOutputActive(): boolean {
    return this.monitor.rawOutput.enabled;
  }

  getRawOutputEndpointId(): string | null {
    return this.monitor.rawOutput.endpointId;
  }

  getRawOutputEngineStatus(): string | null {
    const s = this.statusCache;
    if (!s?.running || !this.monitor.rawOutput.enabled) return null;
    return `${s.renderMode ?? 'shared'} ${s.renderChannels}ch @ ${s.sampleRate}Hz`;
  }

  setKnownDeviceChannelCounts(counts: Record<string, number>): void {
    this.knownDeviceChannelCounts = counts;
  }

  setVerifiedOutputJackIds(jackIds: string[]): void {
    this.verifiedOutputJackIds = [...new Set(jackIds)];
    if (this.running) this.pushConfig();
  }

  setDesktopCaptureMethod(method: SystemAudioCaptureMethod): void {
    this.desktopMethod = method;
    this.updateBridgeState({ method });
  }

  getDesktopCaptureMethod(): SystemAudioCaptureMethod {
    return this.desktopMethod;
  }

  setSpecializedDesktopDevice(
    device: { deviceId: string | null; label?: string | null } | null
  ): void {
    this.specializedDevice = device;
    this.updateBridgeState({
      specializedDeviceId: device?.deviceId ?? null,
    });
  }

  getSpecializedDesktopDevice(): { deviceId: string | null; label?: string | null } | null {
    return this.specializedDevice;
  }

  setTauriSourceIsolationActive(active: boolean): void {
    this.isolationActive = active;
    this.updateBridgeState({
      loopbackRisk: active ? 'safe-process-excluded' : this.bridgeState.loopbackRisk,
    });
  }

  updateOutputDeviceMetadata(_devices: MediaDeviceInfo[]): void {
    /* labels are read directly from native enumeration; nothing to cache */
  }

  // -----------------------------------------------------------------
  // Telemetry / meters (engine → UI), polled on the singleton's timer
  // -----------------------------------------------------------------

  private visibilityHandler: (() => void) | null = null;

  private startPolling(): void {
    this.stopPolling();
    const tick = () => {
      if (!this.running) return;
      void this.pollOnce();
      const hidden = typeof document !== 'undefined' && document.hidden;
      const m = this.metersCache;
      const isSilent =
        !m ||
        (m.preRmsDb <= -90 &&
          m.postRmsDb <= -90 &&
          m.postPeakDb <= -90);
      // Zero-heatup adaptive cadence:
      // - Hidden window: 2000 ms (lightweight status health check only; zero meter/spectrum IPC)
      // - Visible + silent: 200 ms (60% less IPC traffic while idle/prayer)
      // - Visible + live audio: 80 ms (smooth 12.5 Hz hardware meters)
      const nextDelayMs = hidden ? 2000 : isSilent ? 200 : 80;
      this.pollTimer = window.setTimeout(tick, nextDelayMs);
    };
    if (typeof document !== 'undefined') {
      this.visibilityHandler = () => {
        if (!document.hidden && this.running) {
          if (this.pollTimer !== null) {
            window.clearTimeout(this.pollTimer);
            this.pollTimer = null;
          }
          this.pollTimer = window.setTimeout(tick, 0);
        }
      };
      document.addEventListener('visibilitychange', this.visibilityHandler);
    }
    this.pollTimer = window.setTimeout(tick, 0);
  }

  private stopPolling(): void {
    if (this.pollTimer !== null) {
      window.clearTimeout(this.pollTimer);
      this.pollTimer = null;
    }
    if (this.visibilityHandler && typeof document !== 'undefined') {
      document.removeEventListener('visibilitychange', this.visibilityHandler);
      this.visibilityHandler = null;
    }
    this.pollInFlight = false;
  }

  private async pollOnce(): Promise<void> {
    if (this.pollInFlight || !this.running) return;
    this.pollInFlight = true;
    const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
    const hidden = typeof document !== 'undefined' && document.hidden;
    try {
      // While the window is minimized/hidden behind ProPresenter/OBS, skip
      // meters, telemetry, and 2048-bin spectrum IPC completely — keep only
      // lightweight status checks every 2 s for automatic self-healing!
      if (hidden) {
        if (now - this.lastTelemetryPoll >= 1900) {
          this.lastTelemetryPoll = now;
          const status = await this.invoke<EngineStatus>('engine_get_status');
          if (status) {
            this.handleStatusUpdate(status);
            if (!status.running && this.running && !this.configInFlight && !this.autoRecoverInFlight) {
              void this.autoRecover();
            }
          }
        }
        return;
      }

      if (now - this.lastMetersPoll >= 75) {
        this.lastMetersPoll = now;
        const meters = await this.invoke<NativeFastMeters>('engine_get_meters');
        if (meters) this.metersCache = meters;
      }
      if (now - this.lastTelemetryPoll >= 200) {
        this.lastTelemetryPoll = now;
        const telemetry = await this.invoke<SignalTelemetry>('engine_get_telemetry');
        if (telemetry) this.telemetryCache = telemetry;
        // Only transfer 2048-bin spectrum JSON when an RTA/spectrum view actually requested it!
        if (now <= this.spectrumDemandUntil) {
          const spectrum = await this.invoke<NativeSpectrum>('engine_get_spectrum');
          if (spectrum && spectrum.frequencies?.length) {
            this.spectrumCache = {
              frequencies: new Float32Array(spectrum.frequencies),
              preDb: new Float32Array(spectrum.preDb),
              postDb: new Float32Array(spectrum.postDb),
            };
          }
        }
        const status = await this.invoke<EngineStatus>('engine_get_status');
        if (status) {
          this.handleStatusUpdate(status);
          // Never falsely trigger recovery while an intentional output swap
          // (`configInFlight`) is still transitioning streams!
          if (!status.running && this.running && !this.configInFlight && !this.autoRecoverInFlight) {
            void this.autoRecover();
          }
        }
      }
    } catch {
      /* transient invoke failures are non-fatal */
    } finally {
      this.pollInFlight = false;
    }
  }

  private async autoRecover(): Promise<void> {
    if (this.autoRecoverInFlight) return;
    this.autoRecoverInFlight = true;
    const retryDelaysMs = [200, 600, 1400];
    try {
      for (const delay of retryDelaysMs) {
        if (!this.running) return;
        const ok = await this.recoverAudioGraph('auto-recover', true);
        if (ok) {
          this.running = true;
          this.recoveryCount += 1;
          this.recoverySubs.forEach((cb) =>
            cb({
              reason: 'Native render stream self-healed automatically',
              recoveryCount: this.recoveryCount,
              timestamp: Date.now(),
            })
          );
          this.startPolling();
          return;
        }
        await new Promise((r) => window.setTimeout(r, delay));
      }
      // All retries exhausted — only now mark stopped cleanly
      this.running = false;
      this.updateBridgeState({ active: false });
      this.onSourceEnded?.();
    } catch {
      this.running = false;
      this.onSourceEnded?.();
    } finally {
      this.autoRecoverInFlight = false;
    }
  }

  sampleFastLevels(): FastMeterSnapshot {
    const m = this.metersCache;
    if (!this.running || !m) {
      return {
        isRunning: false,
        preRmsDb: -96,
        postRmsDb: -96,
        postLRmsDb: -96,
        postRRmsDb: -96,
        postPeakDb: -96,
        postLPeakDb: -96,
        postRPeakDb: -96,
        capturedChannels: 0,
        channelRmsDb: [],
        channelPeakDb: [],
        channelCompGrDb: [],
        channelLatencyMs: [],
        masterGrDb: 0,
      };
    }
    return {
      isRunning: true,
      preRmsDb: m.preRmsDb,
      postRmsDb: m.postRmsDb,
      postLRmsDb: m.postLRmsDb,
      postRRmsDb: m.postRRmsDb,
      postPeakDb: m.postPeakDb,
      postLPeakDb: m.postLPeakDb,
      postRPeakDb: m.postRPeakDb,
      capturedChannels: m.capturedChannels,
      channelRmsDb: m.channelRmsDb,
      channelPeakDb: m.channelPeakDb,
      channelCompGrDb: m.channelCompGrDb,
      channelLatencyMs: m.channelLatencyMs ?? [],
      masterGrDb: m.masterGrDb,
    };
  }

  sampleTelemetry(params?: {
    includeSpectrum?: boolean;
  }): { telemetry: SignalTelemetry; spectrum: SpectrumSnapshot } {
    if (params?.includeSpectrum) {
      const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
      this.spectrumDemandUntil = now + 1500;
    }
    const telemetry = this.running
      ? this.telemetryCache
      : idleTelemetry(this.sourceMode, this.getSampleRate());
    return {
      telemetry,
      spectrum: this.spectrumCache,
    };
  }

  getLatestSpectrum(): SpectrumSnapshot {
    return this.spectrumCache;
  }

  sampleOutputRailTelemetry(): Record<string, OutputRailTelemetry> {
    return this.metersCache?.railTelemetry ?? {};
  }

  sampleJackLevels(): Record<string, number> {
    const out: Record<string, number> = {};
    const rails = this.metersCache?.railTelemetry ?? {};
    for (const [zoneId, t] of Object.entries(rails)) {
      out[zoneId] = t.rmsDb;
    }
    return out;
  }

  getJackRoutingStatus(): Record<string, unknown> {
    const s = this.statusCache;
    return {
      active: s?.running ?? false,
      renderChannels: s?.renderChannels ?? 2,
      endpoint: s?.renderEndpoint ?? null,
    };
  }

  // -----------------------------------------------------------------
  // Subscriptions
  // -----------------------------------------------------------------

  subscribeRecovery(cb: (evt: AudioRecoveryEvent) => void): () => void {
    this.recoverySubs.add(cb);
    return () => this.recoverySubs.delete(cb);
  }

  getRecoveryCount(): number {
    return this.recoveryCount;
  }

  subscribeDesktopBridge(cb: (state: SystemAudioBridgeState) => void): () => void {
    this.bridgeSubs.add(cb);
    cb(this.bridgeState);
    return () => this.bridgeSubs.delete(cb);
  }

  getDesktopBridgeState(): SystemAudioBridgeState {
    return this.bridgeState;
  }

  setOnSourceEnded(cb: (() => void) | null): void {
    this.onSourceEnded = cb;
  }

  setOnInputsUnlocked(cb: (() => void) | null): void {
    this.onInputsUnlocked = cb;
    if (cb) cb();
  }

  setOnOutputFallback(cb: ((staleId: string, reason: string) => void) | null): void {
    this.onOutputFallback = cb;
  }

  private updateBridgeState(patch: Partial<SystemAudioBridgeState>): void {
    const next = { ...this.bridgeState, ...patch };
    let changed = false;
    for (const key of Object.keys(next) as (keyof SystemAudioBridgeState)[]) {
      if (next[key] !== this.bridgeState[key]) {
        changed = true;
        break;
      }
    }
    if (!changed) return;
    this.bridgeState = next;
    this.bridgeSubs.forEach((cb) => cb(next));
  }
}

export const liveAudioEngine = new NativeEngineAdapter();

// ---------------------------------------------------------------------------
// Device enumeration — native endpoint ids in the desktop shell
// ---------------------------------------------------------------------------

function nativeToMediaDeviceInfo(d: {
  id: string;
  label: string;
  direction: string;
  channels?: number;
  isDefault?: boolean;
}): MediaDeviceInfo | AudioOutputDevice {
  const info = {
    deviceId: d.id,
    label: d.label,
    groupId: 'hkm-native-endpoint',
    kind: d.direction === 'render' ? 'audiooutput' : 'audioinput',
    toJSON: () => ({}),
  };
  if (d.direction === 'render') {
    return {
      ...info,
      isDefault: Boolean(d.isDefault),
      channelCount: d.channels,
      nativeEndpoint: true,
    } as AudioOutputDevice;
  }
  return {
    ...info,
  } as MediaDeviceInfo;
}

export async function enumerateAudioInputs(): Promise<MediaDeviceInfo[]> {
  if (isDesktopApp()) {
    const devices = await listEngineDevices();
    return devices
      .filter((d) => d.direction === 'capture')
      .map(nativeToMediaDeviceInfo);
  }
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.enumerateDevices) return [];
  try {
    const all = await navigator.mediaDevices.enumerateDevices();
    return all.filter((d) => d.kind === 'audioinput');
  } catch {
    return [];
  }
}

export async function enumerateAudioOutputs(): Promise<AudioOutputDevice[]> {
  if (isDesktopApp()) {
    const devices = await listEngineDevices();
    return devices
      .filter((d) => d.direction === 'render')
      .map(nativeToMediaDeviceInfo) as AudioOutputDevice[];
  }
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.enumerateDevices) return [];
  try {
    const all = await navigator.mediaDevices.enumerateDevices();
    return all
      .filter((d) => d.kind === 'audiooutput')
      .map((d) => ({
        ...d,
        isDefault: d.deviceId === 'default',
        nativeEndpoint: false,
      } as AudioOutputDevice));
  } catch {
    return [];
  }
}

export function subscribeHardwareChanges(cb: () => void): () => void {
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.addEventListener) {
    return () => undefined;
  }
  const handler = () => cb();
  navigator.mediaDevices.addEventListener('devicechange', handler);
  return () => navigator.mediaDevices.removeEventListener('devicechange', handler);
}
