/**
 * HKM Core Audio Engine v2 — Pure Native Rust 64-Bit Control Surface & Telemetry Client.
 *
 * ZERO WebAudio (`AudioContext`), ZERO browser `getUserMedia()`, ZERO AudioWorklets,
 * ZERO dual-engine duplication!
 *
 * Every sample of audio capture, 64-bit TPT-SVF EQ/crossover DSP, VCA compression,
 * 4× oversampled true-peak limiting, rubato sinc resampling, and WASAPI Exclusive /
 * WASAPI Shared RAW / Steinberg ASIO output executes strictly inside the compiled
 * real-time Rust MMCSS "Pro Audio" engine (`src-tauri/src/audio_engine/`).
 *
 * This module is purely the thin TypeScript control bridge feeding parameter updates
 * into Rust's lock-free `rtrb` command queue and mirroring 20–30 Hz atomic meter/FFT
 * telemetry back to the React console UI and FOH tablet companion.
 */

import type {
  AudioSourceSimulation,
  DspConfig,
  InputChannel,
  OutputRailTelemetry,
  SignalTelemetry,
  SpeakerZone,
} from '../types/audio.ts';
import { deduplicateMediaDevices } from '../utils/audioNaming.ts';
import {
  hasNativeAudioEngine,
  nativeEngineListDevices,
  nativeEngineSetOutputDevice,
  nativeEngineStart,
  nativeEngineStatus,
  nativeEngineStop,
  nativeEngineTelemetry,
  nativeEngineUpdateChannels,
  nativeEngineUpdateDsp,
  nativeEngineUpdateMonitor,
  nativeEngineUpdateZones,
  type NativeAudioDeviceInfo,
  type NativeDriverPreference,
  type NativeEngineStatus,
  type NativeMonitorState,
  type NativeTelemetrySnapshot,
} from '../utils/nativeDesktopAudio.ts';
import { computeFrequencyAxis } from './audioUtils.ts';
import {
  INITIAL_DESKTOP_BRIDGE_STATE,
  type SpecializedDesktopInterface,
  type SystemAudioBridgeState,
  type SystemAudioCaptureMethod,
} from './systemAudioBridge.ts';

export type {
  NativeAudioDeviceInfo,
  NativeDriverPreference,
  NativeEngineStatus,
  SpecializedDesktopInterface,
  SystemAudioBridgeState,
  SystemAudioCaptureMethod,
};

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
  masterGrDb: number;
}

export interface SignalGraphReport {
  isContiguous: boolean;
  bypassed: boolean;
  nodes: string[];
  sampleRate: number;
  backend: string;
  exclusiveMode: boolean;
}

export interface AudioRecoveryEvent {
  reason: string;
  recoveryCount: number;
  timestamp: number;
}

const FFT_BINS = 2048;
const FFT_SIZE = 4096;

class LiveAudioEngine {
  private isRunning = false;
  private sourceMode: AudioSourceSimulation = 'live-mic';
  private sampleRate = 48_000;
  private driverPreference: NativeDriverPreference = 'auto';

  private lastChannels: InputChannel[] = [];
  private lastDsp: DspConfig | null = null;
  private lastZones: SpeakerZone[] = [];

  private preferredOutputDeviceId = '';
  private preferredOutputDeviceLabel = '';
  private preferredStreamOutputDeviceId = '';
  private outputDeviceMetaCache: MediaDeviceInfo[] = [];
  private knownDeviceChannels = new Map<string, number>();

  private monitorState: NativeMonitorState = {
    monitorAudible: true,
    monitorLevelDb: 0,
    talkbackActive: false,
    emergencyMuted: false,
  };

  private latestStatus: NativeEngineStatus | null = null;
  private latestNativeTelemetry: NativeTelemetrySnapshot | null = null;
  private spectrumDemandUntilMs = 0;
  private pollTimer: number | null = null;
  private pollInFlight = false;

  // Reusable typed arrays for zero-GC spectrum commits
  private freqAxis = computeFrequencyAxis(FFT_BINS, 48_000, FFT_SIZE);
  private preSpecBuf = new Float32Array(FFT_BINS).fill(-96);
  private postSpecBuf = new Float32Array(FFT_BINS).fill(-96);
  private cachedFreqRate = 48_000;

  private bridgeState: SystemAudioBridgeState = { ...INITIAL_DESKTOP_BRIDGE_STATE };
  private bridgeListeners = new Set<(state: SystemAudioBridgeState) => void>();
  private recoveryListeners = new Set<(event: AudioRecoveryEvent) => void>();
  private recoveryCount = 0;

  private onSourceEndedCb: (() => void) | null = null;
  private onInputsUnlockedCb: (() => void) | null = null;
  private onOutputFallbackCb: ((staleDeviceId: string, reason: string) => void) | null = null;

  // -------------------------------------------------------------------------
  // Subscriptions & Native Status Accessors
  // -------------------------------------------------------------------------

  public subscribeRecovery(cb: (event: AudioRecoveryEvent) => void): () => void {
    this.recoveryListeners.add(cb);
    return () => {
      this.recoveryListeners.delete(cb);
    };
  }

  public getRecoveryCount(): number {
    return this.recoveryCount;
  }

  public getNativeStatus(): NativeEngineStatus | null {
    return this.latestStatus;
  }

  public getDriverPreference(): NativeDriverPreference {
    return this.driverPreference;
  }

  public async setDriverPreference(pref: NativeDriverPreference): Promise<void> {
    this.driverPreference = pref;
    if (this.isRunning) {
      const st = await nativeEngineSetOutputDevice(
        this.preferredOutputDeviceId || null,
        this.preferredOutputDeviceLabel || null,
        pref
      );
      if (st) {
        this.latestStatus = st;
        this.sampleRate = st.sampleRate || 48_000;
      }
    }
  }

  public setOnSourceEnded(cb: (() => void) | null): void {
    this.onSourceEndedCb = cb;
  }

  public setOnInputsUnlocked(cb: (() => void) | null): void {
    this.onInputsUnlockedCb = cb;
  }

  public setOnOutputFallback(cb: ((staleDeviceId: string, reason: string) => void) | null): void {
    this.onOutputFallbackCb = cb;
  }

  public getDesktopBridgeState(): SystemAudioBridgeState {
    return this.bridgeState;
  }

  public subscribeDesktopBridge(cb: (state: SystemAudioBridgeState) => void): () => void {
    this.bridgeListeners.add(cb);
    cb(this.bridgeState);
    return () => {
      this.bridgeListeners.delete(cb);
    };
  }

  private publishBridgeState(): void {
    const active = this.isRunning && this.sourceMode === 'desktop-audio';
    const next: SystemAudioBridgeState = {
      active,
      method: 'native-wasapi',
      displaySurface: active ? 'Windows Native Process-Exclusion Loopback' : null,
      inputLabel: this.latestStatus?.activeInputLabel ?? null,
      specializedDeviceId: active ? 'native-desktop-audio' : null,
      loopbackRisk: active ? 'safe-process-excluded' : 'idle',
      selfLoopbackBlocked: false,
      streamLoopbackBlocked: false,
      safetyReason: active
        ? 'Native Rust WASAPI Process-Exclusion captures all apps except HKM itself (zero self-loopback).'
        : null,
      sampleRate: this.sampleRate,
    };
    this.bridgeState = next;
    for (const cb of this.bridgeListeners) {
      try {
        cb(next);
      } catch {
        // ignore listener error
      }
    }
  }

  // -------------------------------------------------------------------------
  // Zero-Heatup Adaptive Telemetry Polling:
  //   - Visible + live audio: 100 ms
  //   - Visible + silent:     250 ms (60% less IPC while idle/prayer)
  //   - Hidden / minimized:  2000 ms (no spectrum transfer; instant refresh on show!)
  // -------------------------------------------------------------------------

  private visibilityHandler: (() => void) | null = null;

  private startTelemetryPolling(): void {
    this.stopTelemetryPolling();
    if (typeof window === 'undefined') return;

    const tick = async () => {
      if (!this.isRunning) return;
      const hidden = typeof document !== 'undefined' && document.hidden;
      if (!this.pollInFlight) {
        this.pollInFlight = true;
        try {
          const wantSpectrum = !hidden && Date.now() < this.spectrumDemandUntilMs;
          const snap = await nativeEngineTelemetry(wantSpectrum);
          if (snap) {
            this.latestNativeTelemetry = snap;
            if (snap.sampleRate && snap.sampleRate !== this.sampleRate) {
              this.sampleRate = snap.sampleRate;
            }
            if (this.cachedFreqRate !== this.sampleRate) {
              this.cachedFreqRate = this.sampleRate;
              this.freqAxis = computeFrequencyAxis(FFT_BINS, this.sampleRate, FFT_SIZE);
            }
            if (snap.spectrumPreDb && snap.spectrumPreDb.length === FFT_BINS) {
              for (let i = 0; i < FFT_BINS; i++) {
                this.preSpecBuf[i] = snap.spectrumPreDb[i];
              }
            }
            if (snap.spectrumPostDb && snap.spectrumPostDb.length === FFT_BINS) {
              for (let i = 0; i < FFT_BINS; i++) {
                this.postSpecBuf[i] = snap.spectrumPostDb[i];
              }
            }
          }
        } finally {
          this.pollInFlight = false;
        }
      }
      if (this.isRunning) {
        const t = this.latestNativeTelemetry;
        const isSilent = !t || (t.preRmsDb <= -90 && t.postRmsDb <= -90 && t.postPeakDb <= -90);
        const delayMs = hidden ? 2000 : isSilent ? 250 : 100;
        this.pollTimer = window.setTimeout(() => void tick(), delayMs);
      }
    };

    if (typeof document !== 'undefined') {
      this.visibilityHandler = () => {
        if (!document.hidden && this.isRunning) {
          if (this.pollTimer !== null) {
            window.clearTimeout(this.pollTimer);
            this.pollTimer = null;
          }
          this.pollTimer = window.setTimeout(() => void tick(), 0);
        }
      };
      document.addEventListener('visibilitychange', this.visibilityHandler);
    }

    void tick();
  }

  private stopTelemetryPolling(): void {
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

  // -------------------------------------------------------------------------
  // Engine Lifecycle
  // -------------------------------------------------------------------------

  public async start(
    source: AudioSourceSimulation,
    dsp: DspConfig,
    channels?: InputChannel[]
  ): Promise<void> {
    if (!hasNativeAudioEngine()) {
      throw new Error(
        'HKM Core Audio Engine v2 (Native 64-Bit Rust) requires the HKM Desktop Application. Launch the desktop app to run live audio.'
      );
    }

    this.sourceMode = source;
    this.lastDsp = dsp;
    if (channels) {
      this.lastChannels = channels;
    }

    const status = await nativeEngineStart({
      sourceMode: source,
      outputDeviceId: this.preferredOutputDeviceId || null,
      outputDeviceLabel: this.preferredOutputDeviceLabel || null,
      driverPreference: this.driverPreference,
      sampleRate: this.sampleRate || 48_000,
      channels: this.lastChannels,
      dsp,
      zones: this.lastZones,
      monitor: this.monitorState,
    });

    this.latestStatus = status;
    this.sampleRate = status.sampleRate || 48_000;
    this.isRunning = status.running;
    this.publishBridgeState();
    this.startTelemetryPolling();
    this.onInputsUnlockedCb?.();
  }

  public stop(): void {
    this.isRunning = false;
    this.stopTelemetryPolling();
    this.latestNativeTelemetry = null;
    this.preSpecBuf.fill(-96);
    this.postSpecBuf.fill(-96);
    void nativeEngineStop();
    this.latestStatus = null;
    this.publishBridgeState();
  }

  /**
   * Zero-restart in-place re-sync: cleanly restarts the native Rust stream with
   * all current channel, DSP, zone, and output settings preserved.
   */
  public async recoverAudioGraph(reason: string): Promise<boolean> {
    if (!this.isRunning || !this.lastDsp) return false;
    try {
      await this.start(this.sourceMode, this.lastDsp, this.lastChannels);
      this.recoveryCount += 1;
      const evt: AudioRecoveryEvent = {
        reason,
        recoveryCount: this.recoveryCount,
        timestamp: Date.now(),
      };
      for (const cb of this.recoveryListeners) {
        try {
          cb(evt);
        } catch {
          // ignore
        }
      }
      return true;
    } catch {
      return false;
    }
  }

  // -------------------------------------------------------------------------
  // Real-Time Parameter Push (Lock-Free rtrb Commands into Native Rust)
  // -------------------------------------------------------------------------

  public applyChannels(channels: InputChannel[]): void {
    this.lastChannels = channels;
    if (this.isRunning) {
      void nativeEngineUpdateChannels(channels, this.sourceMode);
    }
  }

  public async syncChannelHardwareInputs(channels: InputChannel[]): Promise<void> {
    this.lastChannels = channels;
    if (this.isRunning) {
      await nativeEngineUpdateChannels(channels, this.sourceMode);
      const st = await nativeEngineStatus();
      if (st) this.latestStatus = st;
    }
  }

  public applyDsp(dsp: DspConfig): void {
    this.lastDsp = dsp;
    if (this.isRunning) {
      void nativeEngineUpdateDsp(dsp);
    }
  }

  public applySpeakerZones(zones: SpeakerZone[]): void {
    this.lastZones = zones;
    if (this.isRunning) {
      void nativeEngineUpdateZones(zones);
    }
  }

  private pushMonitorState(): void {
    if (this.isRunning) {
      void nativeEngineUpdateMonitor(this.monitorState);
    }
  }

  public setMonitorAudible(audible: boolean): void {
    this.monitorState = { ...this.monitorState, monitorAudible: audible };
    this.pushMonitorState();
  }

  public setMonitorLevelDb(db: number): void {
    this.monitorState = { ...this.monitorState, monitorLevelDb: db };
    this.pushMonitorState();
  }

  public setTalkbackActive(active: boolean): void {
    this.monitorState = { ...this.monitorState, talkbackActive: active };
    this.pushMonitorState();
  }

  public setEmergencyMute(muted: boolean): void {
    this.monitorState = { ...this.monitorState, emergencyMuted: muted };
    this.pushMonitorState();
  }

  // -------------------------------------------------------------------------
  // Hardware Output & Routing Controls
  // -------------------------------------------------------------------------

  public updateOutputDeviceMetadata(devices: MediaDeviceInfo[]): void {
    this.outputDeviceMetaCache = devices;
    if (this.preferredOutputDeviceId) {
      const match = devices.find((d) => d.deviceId === this.preferredOutputDeviceId);
      if (match?.label) {
        this.preferredOutputDeviceLabel = match.label;
      }
    }
  }

  public async setOutputDevice(deviceId?: string): Promise<boolean> {
    const cleanId = (deviceId || '').trim();
    this.preferredOutputDeviceId = cleanId;
    const meta = this.outputDeviceMetaCache.find((d) => d.deviceId === cleanId);
    this.preferredOutputDeviceLabel = meta?.label || '';

    if (cleanId.startsWith('asio:')) {
      this.driverPreference = 'asio';
    } else if (this.driverPreference === 'asio') {
      this.driverPreference = 'auto';
    }

    if (!this.isRunning) {
      return true;
    }

    try {
      const st = await nativeEngineSetOutputDevice(
        cleanId || null,
        this.preferredOutputDeviceLabel || null,
        this.driverPreference
      );
      if (st) {
        this.latestStatus = st;
        this.sampleRate = st.sampleRate || 48_000;
        this.publishBridgeState();
        return st.running;
      }
      return false;
    } catch {
      this.onOutputFallbackCb?.(cleanId, 'Failed to switch native output endpoint.');
      return false;
    }
  }

  public getPreferredOutputDeviceId(): string {
    return this.preferredOutputDeviceId;
  }

  public async setStreamOutputDevice(deviceId?: string): Promise<boolean> {
    this.preferredStreamOutputDeviceId = (deviceId || '').trim();
    return true;
  }

  public getPreferredStreamOutputDeviceId(): string {
    return this.preferredStreamOutputDeviceId;
  }

  public setDesktopCaptureMethod(_method: SystemAudioCaptureMethod): void {
    this.publishBridgeState();
  }

  public setSpecializedDesktopDevice(_device: {
    deviceId: string | null;
    label?: string | null;
    groupId?: string | null;
  }): void {
    this.publishBridgeState();
  }

  public setTauriSourceIsolationActive(_active: boolean): void {
    // Managed directly on Windows audio sessions
  }

  public setSimulatedJackDeviceId(_id: string | null): void {
    // Training-mode metadata handled by useHardwareManager
  }

  public setKnownDeviceChannelCounts(counts: Record<string, number>): void {
    this.knownDeviceChannels.clear();
    for (const [id, c] of Object.entries(counts)) {
      if (c >= 2) this.knownDeviceChannels.set(id, c);
    }
  }

  public async setRawOutputEnabled(
    enabled: boolean,
    endpointId?: string,
    options?: { channels?: number; exclusive?: boolean }
  ): Promise<boolean> {
    const pref: NativeDriverPreference =
      enabled && options?.exclusive !== false
        ? 'wasapi-exclusive'
        : enabled
          ? 'wasapi-raw'
          : 'auto';
    this.driverPreference = pref;
    if (endpointId) {
      this.preferredOutputDeviceId = endpointId;
    }
    if (this.isRunning) {
      const st = await nativeEngineSetOutputDevice(
        this.preferredOutputDeviceId || null,
        this.preferredOutputDeviceLabel || null,
        pref
      );
      if (st) {
        this.latestStatus = st;
        return st.running;
      }
      return false;
    }
    return true;
  }

  public getRawOutputEngineStatus(): {
    active: boolean;
    exclusive: boolean;
    channels: number;
    feed: 'master' | 'jack' | null;
  } {
    const st = this.latestStatus;
    if (!this.isRunning || !st) {
      return { active: false, exclusive: false, channels: 2, feed: null };
    }
    return {
      active: st.running,
      exclusive: st.exclusiveMode,
      channels: st.outputChannels || 2,
      feed: (st.outputChannels || 2) > 2 ? 'jack' : 'master',
    };
  }

  public getJackRoutingStatus() {
    const ch = this.latestStatus?.outputChannels || 2;
    return {
      active: this.isRunning && ch > 2,
      simulated: false,
      channelCount: ch,
      slotZones: {} as Record<string, string>,
    };
  }

  public sampleJackLevels(): Array<{ slot: string; zoneId: string; rmsDb: number }> {
    const snap = this.latestNativeTelemetry;
    if (!snap) return [];
    const slotNames = ['front-lr', 'center-lfe', 'rear-lr', 'side-lr'];
    return snap.zones.map((z, idx) => ({
      slot: slotNames[idx] ?? `aux-${idx + 1}`,
      zoneId: z.zoneId,
      rmsDb: z.rmsDb,
    }));
  }

  // -------------------------------------------------------------------------
  // Synchronous Telemetry Accessors (Zero-Latency Read of Latest Native Snapshot)
  // -------------------------------------------------------------------------

  public getIsRunning(): boolean {
    return this.isRunning;
  }

  public getSampleRate(): number {
    return this.sampleRate;
  }

  public getActiveInputLabel(): string | null {
    return this.latestNativeTelemetry?.activeInputLabel ?? this.latestStatus?.activeInputLabel ?? null;
  }

  public getLatestSpectrum(): SpectrumSnapshot {
    this.spectrumDemandUntilMs = Date.now() + 1500;
    return {
      frequencies: this.freqAxis,
      preDb: this.preSpecBuf,
      postDb: this.postSpecBuf,
    };
  }

  public sampleFastLevels(): FastMeterSnapshot {
    const snap = this.latestNativeTelemetry;
    if (!this.isRunning || !snap) {
      return {
        isRunning: this.isRunning,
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
        masterGrDb: 0,
      };
    }

    return {
      isRunning: snap.running,
      preRmsDb: snap.preRmsDb,
      postRmsDb: snap.postRmsDb,
      postLRmsDb: snap.postLRmsDb,
      postRRmsDb: snap.postRRmsDb,
      postPeakDb: snap.postPeakDb,
      postLPeakDb: snap.postLPeakDb,
      postRPeakDb: snap.postRPeakDb,
      capturedChannels: snap.capturedChannels,
      channelRmsDb: snap.channels.map((c) => c.rmsDb),
      channelPeakDb: snap.channels.map((c) => c.peakDb),
      channelCompGrDb: snap.channels.map((c) => c.compGrDb),
      masterGrDb: snap.gainReductionDb,
    };
  }

  public sampleOutputRailTelemetry(): Record<string, OutputRailTelemetry> {
    const snap = this.latestNativeTelemetry;
    const out: Record<string, OutputRailTelemetry> = {};
    if (!snap) return out;
    for (const z of snap.zones) {
      out[z.zoneId] = {
        zoneId: z.zoneId,
        rmsDb: z.rmsDb,
        peakDb: z.peakDb,
        limiterReductionDb: z.limiterReductionDb,
        clipping: z.clipping,
      };
    }
    return out;
  }

  public sampleTelemetry(options?: { includeSpectrum?: boolean }): {
    telemetry: SignalTelemetry;
    spectrum: SpectrumSnapshot;
  } {
    if (options?.includeSpectrum) {
      this.spectrumDemandUntilMs = Date.now() + 1500;
    }
    const snap = this.latestNativeTelemetry;
    const spectrum: SpectrumSnapshot = {
      frequencies: this.freqAxis,
      preDb: this.preSpecBuf,
      postDb: this.postSpecBuf,
    };

    if (!this.isRunning || !snap) {
      return {
        telemetry: {
          source: this.sourceMode,
          isRunning: this.isRunning,
          sampleRate: this.sampleRate,
          activeInputLabel: this.getActiveInputLabel(),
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
          mudRisk: {
            detected: false,
            bandEnergyDb: -96,
            centerHz: 220,
          },
          clippingEvents: 0,
        },
        spectrum,
      };
    }

    return {
      telemetry: {
        source: this.sourceMode,
        isRunning: snap.running,
        sampleRate: snap.sampleRate,
        activeInputLabel: snap.activeInputLabel || null,
        capturedChannels: snap.capturedChannels,
        preRmsDb: snap.preRmsDb,
        postRmsDb: snap.postRmsDb,
        postLRmsDb: snap.postLRmsDb,
        postRRmsDb: snap.postRRmsDb,
        prePeakDb: snap.prePeakDb,
        postPeakDb: snap.postPeakDb,
        postLPeakDb: snap.postLPeakDb,
        postRPeakDb: snap.postRPeakDb,
        estimatedLufs: snap.estimatedLufs,
        gainReductionDb: snap.gainReductionDb,
        noiseFloorDb: snap.noiseFloorDb,
        channelLevels: snap.channels.map((c, idx) => ({
          id: this.lastChannels[idx]?.id ?? `ch-${idx + 1}`,
          rmsDb: c.rmsDb,
          peakDb: c.peakDb,
          noiseFloorDb: snap.noiseFloorDb,
          compGrDb: c.compGrDb,
        })),
        feedbackRisk: snap.feedbackRisk ?? {
          detected: false,
          severity: 'clear',
          frequencyHz: null,
          heldSec: 0,
          prominenceDb: 0,
          persistenceSec: 0,
          confidence: 0,
        },
        humRisk: snap.humRisk ?? {
          detected: false,
          fundamentalHz: null,
          harmonic100Db: -96,
          harmonic150Db: -96,
          confidence: 0,
        },
        mudRisk: snap.mudRisk ?? {
          detected: false,
          bandEnergyDb: -96,
          centerHz: 220,
        },
        clippingEvents: snap.clippingEvents,
        qualityScorePct: snap.clippingEvents > 0 ? 88 : 100,
        qualityGateEngaged: false,
        qualityGateReason: null,
        activeSurgicalFilters: [],
      },
      spectrum,
    };
  }

  public verifySignalGraph(): SignalGraphReport {
    const st = this.latestStatus;
    const bypassed = st?.bypassed ?? this.lastDsp?.bypassed ?? false;
    return {
      isContiguous: this.isRunning,
      bypassed,
      nodes: bypassed
        ? ['Native WASAPI/ASIO Input', 'Bit-Exact 64-Bit Wire Bypass', 'Native Exclusive/RAW DAC Output']
        : [
            'Native WASAPI RAW / ASIO Input',
            'Rubato Sinc Resampler (>120 dB SNR)',
            '64-Bit Channel Strips (TPT-SVF + VCA)',
            '64-Bit Master Bus DSP',
            '64-Bit Output Zone Rails (20-PEQ + LR24/48 + AmpGain)',
            '4x Oversampled True-Peak Limiter + TPDF Dither',
            'WASAPI Exclusive / RAW / ASIO Hardware DAC',
          ],
      sampleRate: this.sampleRate,
      backend: st?.backend ?? 'Native Rust 64-Bit Engine',
      exclusiveMode: st?.exclusiveMode ?? false,
    };
  }
}

export const liveAudioEngine = new LiveAudioEngine();

// ---------------------------------------------------------------------------
// Hardware Enumeration (Native Windows WASAPI + Steinberg ASIO First!)
// ---------------------------------------------------------------------------

function toMediaDeviceInfo(dev: NativeAudioDeviceInfo): MediaDeviceInfo {
  const kind: MediaDeviceKind = dev.kind === 'input' ? 'audioinput' : 'audiooutput';
  return {
    deviceId: dev.id,
    groupId: dev.backend.toLowerCase(),
    kind,
    label: dev.name,
    toJSON: () => ({
      deviceId: dev.id,
      groupId: dev.backend.toLowerCase(),
      kind,
      label: dev.name,
    }),
  } as MediaDeviceInfo;
}

export async function enumerateAudioInputs(): Promise<MediaDeviceInfo[]> {
  if (hasNativeAudioEngine()) {
    const native = await nativeEngineListDevices();
    const inputs = native.filter((d) => d.kind === 'input').map(toMediaDeviceInfo);
    if (inputs.length > 0) {
      return deduplicateMediaDevices(inputs, 'audioinput');
    }
  }
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.enumerateDevices) return [];
  try {
    const all = await navigator.mediaDevices.enumerateDevices();
    return deduplicateMediaDevices(
      all.filter((d) => d.kind === 'audioinput'),
      'audioinput'
    );
  } catch {
    return [];
  }
}

export async function enumerateAudioOutputs(): Promise<MediaDeviceInfo[]> {
  if (hasNativeAudioEngine()) {
    const native = await nativeEngineListDevices();
    const outputs = native
      .filter((d) => d.kind === 'output' || d.kind === 'asio')
      .map(toMediaDeviceInfo);
    if (outputs.length > 0) {
      return deduplicateMediaDevices(outputs, 'audiooutput');
    }
  }
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.enumerateDevices) return [];
  try {
    const all = await navigator.mediaDevices.enumerateDevices();
    return deduplicateMediaDevices(
      all.filter((d) => d.kind === 'audiooutput'),
      'audiooutput'
    );
  } catch {
    return [];
  }
}

export function subscribeHardwareChanges(callback: () => void): () => void {
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.addEventListener) {
    return () => {};
  }
  navigator.mediaDevices.addEventListener('devicechange', callback);
  return () => {
    navigator.mediaDevices.removeEventListener('devicechange', callback);
  };
}
