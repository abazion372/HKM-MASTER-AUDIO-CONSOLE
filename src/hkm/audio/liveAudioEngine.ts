import {
  type AudioSourceSimulation,
  type DspConfig,
  type InputChannel,
  type OutputRailTelemetry,
  type SignalTelemetry,
  type SpeakerZone,
} from '../types/audio.ts';
import { deduplicateMediaDevices } from '../utils/audioNaming.ts';
import { stopRawOutput } from '../utils/nativeDesktopAudio.ts';
import { ChannelStripBank } from './channelStripBank.ts';
import { MasterDspGraph, type SignalGraphReport } from './masterDspGraph.ts';
import { OutputRouter } from './outputRouter.ts';
import { SourceCaptureManager } from './sourceCaptureManager.ts';
import {
  type SpecializedDesktopInterface,
  type SystemAudioBridgeState,
  type SystemAudioCaptureMethod,
} from './systemAudioBridge.ts';
import {
  TelemetryAnalyzer,
  type FastMeterSnapshot,
  type SpectrumSnapshot,
} from './telemetryAnalyzer.ts';

export type {
  FastMeterSnapshot,
  SignalGraphReport,
  SpecializedDesktopInterface,
  SpectrumSnapshot,
  SystemAudioBridgeState,
  SystemAudioCaptureMethod,
};

export interface AudioRecoveryEvent {
  reason: string;
  recoveryCount: number;
  timestamp: number;
}

/**
 * Clean Modular Real-Time Web Audio Engine Orchestrator:
 *
 *   [SourceCaptureManager] (live-mic 1:1 | desktop-audio bridge | pink-noise)
 *            │
 *            ▼
 *   [ChannelStripBank] (Preamp -> HPF -> 3-Band EQ -> Strip Comp -> Pan -> Fader -> Sum)
 *            │
 *            ▼
 *   [MasterDspGraph] (Trim -> PreAnalyser -> SubSonic -> HumNotch -> AGC -> Gate -> Standby ->
 *                     DeEsser -> HPF -> 8-PEQ -> LPF -> SurgicalNotches -> Comp/Lim/Delay ->
 *                     4-Leg StereoWidth -> Eq31 Insert -> LR-24 Crossover -> MasterGain -> SafetyLim -> PostAnalyser)
 *            │
 *            ├─────────────────────────┐
 *            ▼                         ▼
 *   [OutputRouter]            [TelemetryAnalyzer]
 *   (PA MON + Stream + RAW     (50ms Fast Meters +
 *    + Self-Loopback Firewall)  Adaptive DSP Protection)
 *
 * Includes a Live-Service Self-Healing Watchdog: monitors AudioContext state & hardware clock
 * progress, NaN/Infinity DSP poisoning, MediaStreamTrack disconnects, and output sink unplugs,
 * automatically recovering audio in-place without requiring an application restart.
 */
class LiveAudioEngine {
  private ctx: AudioContext | null = null;
  private sourceMode: AudioSourceSimulation = 'live-mic';
  private isRunning = false;
  private lastChannels: InputChannel[] = [];
  private lastDsp: DspConfig | null = null;
  private onSourceEndedCb: (() => void) | null = null;

  // Live-service self-healing watchdog state
  private watchdogWorker: Worker | null = null;
  private watchdogWorkerUrl: string | null = null;
  private watchdogFallbackTimer: number | null = null;
  private watchdogWorkerConfirmed = false;
  private lastCtxTime = -1;
  private stalledTicks = 0;
  private suspendedTicks = 0;
  private recovering = false;
  private lastRecoveryTs = 0;
  private recoveryCount = 0;
  private recoveryListeners = new Set<(event: AudioRecoveryEvent) => void>();
  private deviceChangeDebounceTimer: number | null = null;
  private streamFaultDebounceTimer: number | null = null;
  private boundOnVisibilityChange: (() => void) | null = null;
  private boundOnDeviceChange: (() => void) | null = null;

  private readonly stripBank = new ChannelStripBank();
  private readonly dspGraph = new MasterDspGraph();
  private readonly sourceCapture = new SourceCaptureManager();
  private readonly outputRouter = new OutputRouter();
  private readonly analyzer = new TelemetryAnalyzer();

  constructor() {
    this.sourceCapture.setOnSourceEnded(() => {
      this.stop();
      this.onSourceEndedCb?.();
    });
    this.sourceCapture.setOnStreamFault((reason) => {
      if (!this.isRunning) return;
      if (this.streamFaultDebounceTimer !== null) {
        window.clearTimeout(this.streamFaultDebounceTimer);
      }
      // Small debounce so Windows USB/WASAPI reset settles before re-acquiring the live track
      this.streamFaultDebounceTimer = window.setTimeout(() => {
        this.streamFaultDebounceTimer = null;
        void this.handleStreamFault(reason);
      }, 350);
    });
    this.outputRouter.setOnRawTapFault((reason) => {
      this.syncOutputsAndSafety();
      this.emitRecovery(reason);
    });
  }

  public subscribeRecovery(cb: (event: AudioRecoveryEvent) => void): () => void {
    this.recoveryListeners.add(cb);
    return () => {
      this.recoveryListeners.delete(cb);
    };
  }

  public getRecoveryCount(): number {
    return this.recoveryCount;
  }

  private emitRecovery(reason: string): void {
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
        // ignore listener errors
      }
    }
  }

  private createAndAttachAudioContext(): AudioContext {
    const AudioCtx =
      window.AudioContext ||
      (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
    let ctx: AudioContext;
    try {
      // 'interactive' = smallest allowed hardware buffer (~10 ms). 'balanced'
      // silently adds 20-50 ms of graph latency which audibly delays the
      // whole console against the original input.
      ctx = new AudioCtx({ latencyHint: 'interactive', sampleRate: 48000 });
    } catch {
      ctx = new AudioCtx({ latencyHint: 'interactive' });
    }

    ctx.onstatechange = () => {
      if (!this.isRunning || this.ctx !== ctx || this.recovering) return;
      const state = ctx.state as string;
      if (state === 'suspended' || state === 'interrupted') {
        console.warn(`[HKM Audio] AudioContext entered '${state}' mid-service; auto-resuming.`);
        void ctx.resume().catch(() => {
          void this.recoverAudioGraph(`AudioContext failed to resume from ${state}`);
        });
      } else if (state === 'closed') {
        void this.recoverAudioGraph('AudioContext closed unexpectedly');
      }
    };

    this.ctx = ctx;
    this.dspGraph.build(ctx);
    this.stripBank.attachContext(ctx, this.dspGraph.busMixSum);
    this.outputRouter.attachGraph(ctx, this.dspGraph.postAnalyser);
    this.analyzer.initBuffers(this.dspGraph, ctx.sampleRate);
    this.lastCtxTime = -1;
    this.stalledTicks = 0;
    this.suspendedTicks = 0;
    return ctx;
  }

  private startWatchdog(): void {
    if (typeof window === 'undefined') return;
    this.stopWatchdog();

    this.lastCtxTime = this.ctx ? this.ctx.currentTime : -1;
    this.stalledTicks = 0;
    this.suspendedTicks = 0;
    this.watchdogWorkerConfirmed = false;

    // Use a lightweight Blob Web Worker so the 1s heartbeat is NOT suspended by Chromium's
    // background tab timer throttling when the console is minimized behind ProPresenter/OBS.
    try {
      if (typeof Worker !== 'undefined' && typeof Blob !== 'undefined' && typeof URL !== 'undefined') {
        const blob = new Blob(
          ['setInterval(function(){ postMessage(1); }, 1000);'],
          { type: 'application/javascript' }
        );
        const url = URL.createObjectURL(blob);
        const worker = new Worker(url);
        worker.onmessage = () => {
          this.watchdogWorkerConfirmed = true;
          void this.runWatchdogTick();
        };
        worker.onerror = () => {
          this.ensureFallbackWatchdogTimer();
        };
        this.watchdogWorker = worker;
        this.watchdogWorkerUrl = url;
      }
    } catch {
      // CSP or environment blocked Blob Worker — fallback timer below handles it cleanly.
    }

    // Safety fallback: if the worker doesn't tick within 1.8s (e.g. blocked by CSP),
    // automatically engage window.setInterval so the watchdog always runs.
    window.setTimeout(() => {
      if (this.isRunning && !this.watchdogWorkerConfirmed && this.watchdogFallbackTimer === null) {
        this.ensureFallbackWatchdogTimer();
      }
    }, 1800);

    // Visibility listener: fail-open dynamic gates immediately when minimized/hidden,
    // and kick an instant health check + AudioContext resume when brought back to foreground.
    if (typeof document !== 'undefined' && !this.boundOnVisibilityChange) {
      this.boundOnVisibilityChange = () => {
        if (!this.isRunning) return;
        if (document.hidden) {
          this.analyzer.releaseDynamicGatesFailOpen(this.dspGraph, this.ctx);
        } else {
          if (this.ctx && this.ctx.state !== 'running') {
            void this.ctx.resume().catch(() => {});
          }
          void this.runWatchdogTick();
        }
      };
      document.addEventListener('visibilitychange', this.boundOnVisibilityChange);
    }

    // Hardware devicechange listener: auto-heal unplugged/reset USB mics & speaker sinks.
    if (
      typeof navigator !== 'undefined' &&
      navigator.mediaDevices?.addEventListener &&
      !this.boundOnDeviceChange
    ) {
      this.boundOnDeviceChange = () => {
        if (!this.isRunning) return;
        if (this.deviceChangeDebounceTimer !== null) {
          window.clearTimeout(this.deviceChangeDebounceTimer);
        }
        this.deviceChangeDebounceTimer = window.setTimeout(() => {
          this.deviceChangeDebounceTimer = null;
          void this.handleHardwareDeviceChange();
        }, 450);
      };
      navigator.mediaDevices.addEventListener('devicechange', this.boundOnDeviceChange);
    }
  }

  private ensureFallbackWatchdogTimer(): void {
    if (this.watchdogFallbackTimer !== null) return;
    this.watchdogFallbackTimer = window.setInterval(() => {
      void this.runWatchdogTick();
    }, 1000);
  }

  private stopWatchdog(): void {
    if (this.watchdogWorker) {
      try {
        this.watchdogWorker.terminate();
      } catch {
        // ignore
      }
      this.watchdogWorker = null;
    }
    if (this.watchdogWorkerUrl) {
      try {
        URL.revokeObjectURL(this.watchdogWorkerUrl);
      } catch {
        // ignore
      }
      this.watchdogWorkerUrl = null;
    }
    if (this.watchdogFallbackTimer !== null) {
      window.clearInterval(this.watchdogFallbackTimer);
      this.watchdogFallbackTimer = null;
    }
    if (this.deviceChangeDebounceTimer !== null) {
      window.clearTimeout(this.deviceChangeDebounceTimer);
      this.deviceChangeDebounceTimer = null;
    }
    if (this.streamFaultDebounceTimer !== null) {
      window.clearTimeout(this.streamFaultDebounceTimer);
      this.streamFaultDebounceTimer = null;
    }
    if (this.boundOnVisibilityChange && typeof document !== 'undefined') {
      document.removeEventListener('visibilitychange', this.boundOnVisibilityChange);
      this.boundOnVisibilityChange = null;
    }
    if (
      this.boundOnDeviceChange &&
      typeof navigator !== 'undefined' &&
      navigator.mediaDevices?.removeEventListener
    ) {
      navigator.mediaDevices.removeEventListener('devicechange', this.boundOnDeviceChange);
      this.boundOnDeviceChange = null;
    }
  }

  private async handleStreamFault(reason: string): Promise<void> {
    if (!this.isRunning || this.recovering || !this.ctx) return;
    if (this.sourceMode === 'live-mic' && !/worklet/i.test(reason)) {
      try {
        const healed = await this.sourceCapture.healDeadStreams(
          this.ctx,
          this.isRunning,
          this.sourceMode,
          this.lastChannels,
          this.stripBank
        );
        if (healed.length > 0) {
          this.stripBank.applyChannels(this.lastChannels, this.sourceMode);
          this.syncOutputsAndSafety();
          this.emitRecovery(`${reason} — stream re-acquired automatically`);
          return;
        }
      } catch {
        // escalate to full graph rebuild below
      }
    }
    await this.recoverAudioGraph(reason);
  }

  private async handleHardwareDeviceChange(): Promise<void> {
    if (!this.isRunning || this.recovering || !this.ctx) return;
    try {
      const liveOutputs = await enumerateAudioOutputs();
      if (liveOutputs.length > 0) {
        this.outputRouter.updateOutputDeviceMetadata(liveOutputs);
      }
      const failoverReason = await this.outputRouter.ensureOutputsHealthy(liveOutputs);
      const healedInputs = await this.sourceCapture.healDeadStreams(
        this.ctx,
        this.isRunning,
        this.sourceMode,
        this.lastChannels,
        this.stripBank
      );
      if (healedInputs.length > 0) {
        this.stripBank.applyChannels(this.lastChannels, this.sourceMode);
      }
      this.syncOutputsAndSafety();
      if (failoverReason) {
        this.emitRecovery(failoverReason);
      } else if (healedInputs.length > 0) {
        this.emitRecovery('Audio input device reconnected after hardware change');
      }
    } catch {
      // next watchdog tick will retry cleanly
    }
  }

  private async runWatchdogTick(): Promise<void> {
    if (!this.isRunning || this.recovering) return;

    // Keep dynamic gates fail-open whenever window is hidden/minimized
    if (typeof document !== 'undefined' && document.hidden && this.ctx) {
      this.analyzer.releaseDynamicGatesFailOpen(this.dspGraph, this.ctx);
    }

    if (!this.ctx || this.ctx.state === 'closed') {
      await this.recoverAudioGraph('AudioContext closed or unavailable');
      return;
    }

    // 1. Auto-resume suspended/interrupted AudioContext
    if (this.ctx.state !== 'running') {
      this.suspendedTicks += 1;
      try {
        await this.ctx.resume();
      } catch {
        // handled by escalation threshold below
      }
      const postState = this.ctx?.state as string | undefined;
      if (this.ctx && postState !== 'running' && this.suspendedTicks >= 3) {
        await this.recoverAudioGraph(`AudioContext remained ${postState} for 3s`);
      }
      return;
    }
    this.suspendedTicks = 0;

    // 2. Detect Chromium/WebView2 hardware audio clock freeze (ctx.state === 'running'
    //    yet ctx.currentTime stops advancing after a Windows WASAPI endpoint glitch)
    const nowCtx = this.ctx.currentTime;
    if (this.lastCtxTime >= 0 && nowCtx <= this.lastCtxTime + 0.0005) {
      this.stalledTicks += 1;
      if (this.stalledTicks >= 2) {
        await this.recoverAudioGraph('Audio hardware clock stalled — rebuilt audio engine');
        return;
      }
    } else {
      this.stalledTicks = 0;
    }
    this.lastCtxTime = nowCtx;

    // 3. Detect NaN/Infinity DSP poisoning before it can latch filters silent
    if (this.analyzer.hasPoisonedAudioBuffer(this.dspGraph)) {
      await this.recoverAudioGraph('Detected non-finite DSP sample — rebuilt clean audio graph');
      return;
    }

    // 4. Heal any silently ended live MediaStreamTracks
    try {
      const healed = await this.sourceCapture.healDeadStreams(
        this.ctx,
        this.isRunning,
        this.sourceMode,
        this.lastChannels,
        this.stripBank
      );
      if (healed.length > 0) {
        if (this.sourceMode === 'desktop-audio') {
          await this.recoverAudioGraph('Desktop audio capture interrupted — reconnecting');
          return;
        }
        this.stripBank.applyChannels(this.lastChannels, this.sourceMode);
        this.emitRecovery('Re-acquired live audio input stream after hardware glitch');
      }
    } catch {
      // retry automatically on next tick
    }

    // 5. Ensure speaker output sinks, aux HTMLAudioElements, and monitorGain stay alive
    const outFailover = await this.outputRouter.ensureOutputsHealthy();
    this.syncOutputsAndSafety();
    if (outFailover) {
      this.emitRecovery(outFailover);
    }
  }

  /**
   * Full in-place zero-restart recovery: closes a stalled/poisoned AudioContext, builds a fresh
   * AudioContext + DSP graph + channel strips + output router, re-acquires active sources, and
   * restores all gains/DSP/zone settings seamlessly while keeping the engine running.
   */
  public async recoverAudioGraph(reason = 'Manual audio path recovery'): Promise<boolean> {
    if (!this.isRunning || this.recovering) return false;
    const now = Date.now();
    if (now - this.lastRecoveryTs < 1500) return false;

    this.recovering = true;
    this.lastRecoveryTs = now;
    console.warn(`[HKM Audio] Starting zero-restart audio recovery: ${reason}`);

    const wasRawOutput = this.outputRouter.isRawOutputActive();
    const rawEndpointId = this.outputRouter.getRawOutputEndpointId();
    const rawPrevStatus = this.outputRouter.getRawOutputEngineStatus();

    try {
      // Browser getDisplayMedia cannot be re-opened without a user gesture; for a clock stall
      // on display-media we try resume() first and avoid silently destroying the tab stream.
      if (
        this.sourceMode === 'desktop-audio' &&
        this.outputRouter.getDesktopCaptureMethod() === 'display-media' &&
        this.ctx &&
        this.ctx.state !== 'closed'
      ) {
        await this.ctx.resume().catch(() => {});
        this.syncOutputsAndSafety();
        this.stalledTicks = 0;
        this.suspendedTicks = 0;
        this.emitRecovery(`${reason} (resumed active tab bridge)`);
        return true;
      }

      this.sourceCapture.teardown(this.stripBank);
      this.outputRouter.detachGraph();
      this.stripBank.dispose();
      this.dspGraph.dispose();
      void stopRawOutput();

      const oldCtx = this.ctx;
      this.ctx = null;
      if (oldCtx) {
        oldCtx.onstatechange = null;
        await oldCtx.close().catch(() => {});
      }

      const freshCtx = this.createAndAttachAudioContext();

      // Re-apply output sink with safe fallback to real physical speakers / system default
      const preferredOut = this.outputRouter.getPreferredOutputDeviceId();
      if (preferredOut) {
        await this.outputRouter.setOutputDevice(preferredOut, { allowFallbackToDefault: true });
      }
      if (freshCtx.state === 'suspended') {
        await freshCtx.resume().catch(() => {});
      }

      this.analyzer.reset();

      const { methodUsed } = await this.sourceCapture.setupSource({
        ctx: freshCtx,
        mode: this.sourceMode,
        channels: this.lastChannels,
        stripBank: this.stripBank,
        desktopCaptureMethod: this.outputRouter.getDesktopCaptureMethod(),
        specializedDesktopDeviceId: this.outputRouter.getSpecializedDesktopDevice().deviceId,
        specializedDesktopLabel: this.outputRouter.getSpecializedDesktopDevice().label,
      });

      if (methodUsed) {
        this.outputRouter.setDesktopCaptureMethod(methodUsed);
      }

      this.stripBank.applyChannels(this.lastChannels, this.sourceMode);
      if (this.lastDsp) {
        this.dspGraph.applyDsp(this.lastDsp);
        this.stripBank.setDspBypass(this.lastDsp.bypassed === true);
      }
      this.syncOutputsAndSafety();

      if (wasRawOutput) {
        await this.outputRouter.setRawOutputEnabled(true, true, rawEndpointId, {
          channels: rawPrevStatus.channels,
          exclusive: rawPrevStatus.exclusive,
        });
        this.syncOutputsAndSafety();
      }

      this.lastCtxTime = freshCtx.currentTime;
      this.stalledTicks = 0;
      this.suspendedTicks = 0;
      this.emitRecovery(reason);
      return true;
    } catch (err) {
      console.warn('[HKM Audio] Auto-recovery attempt failed; watchdog will retry:', err);
      return false;
    } finally {
      this.recovering = false;
    }
  }

  public setOnSourceEnded(cb: (() => void) | null): void {
    this.onSourceEndedCb = cb;
  }

  public setOnInputsUnlocked(cb: (() => void) | null): void {
    this.sourceCapture.setOnInputsUnlocked(cb);
  }

  public setOnOutputFallback(cb: ((staleDeviceId: string, reason: string) => void) | null): void {
    this.outputRouter.setOnOutputFallback(cb);
  }

  public getDesktopBridgeState(): SystemAudioBridgeState {
    return this.outputRouter.getDesktopBridgeState();
  }

  public subscribeDesktopBridge(cb: (state: SystemAudioBridgeState) => void): () => void {
    return this.outputRouter.subscribeDesktopBridge(cb);
  }

  public updateOutputDeviceMetadata(devices: MediaDeviceInfo[]): void {
    this.outputRouter.updateOutputDeviceMetadata(devices);
    this.syncOutputsAndSafety();
  }

  public setDesktopCaptureMethod(method: SystemAudioCaptureMethod): void {
    this.outputRouter.setDesktopCaptureMethod(method);
    this.syncOutputsAndSafety();
  }

  public setSpecializedDesktopDevice(device: {
    deviceId: string | null;
    label?: string | null;
    groupId?: string | null;
  }): void {
    this.outputRouter.setSpecializedDesktopDevice(device);
    this.syncOutputsAndSafety();
  }

  public setTauriSourceIsolationActive(active: boolean): void {
    this.outputRouter.setTauriSourceIsolationActive(active);
    this.syncOutputsAndSafety();
  }

  private syncOutputsAndSafety(): void {
    this.outputRouter.syncOutputGains({
      isRunning: this.isRunning,
      sourceMode: this.sourceMode,
      displaySurface: this.sourceCapture.getActiveDisplaySurface(),
      suppressLocalPlayback: this.sourceCapture.getActiveSuppressLocalPlayback(),
      inputLabel: this.sourceCapture.getActiveInputLabel(),
      sampleRate: this.getSampleRate(),
    });
  }

  public async start(
    source: AudioSourceSimulation,
    dsp: DspConfig,
    channels?: InputChannel[]
  ): Promise<void> {
    this.sourceMode = source;
    this.lastDsp = dsp;
    if (channels) {
      this.lastChannels = channels;
    }

    if (!this.ctx || this.ctx.state === 'closed') {
      this.createAndAttachAudioContext();
    }

    const activeCtx = this.ctx!;
    const preferredOut = this.outputRouter.getPreferredOutputDeviceId();
    if (preferredOut) {
      await this.outputRouter.setOutputDevice(preferredOut, { allowFallbackToDefault: true });
    }

    if (activeCtx.state === 'suspended') {
      await activeCtx.resume();
    }

    this.sourceCapture.teardown(this.stripBank);
    this.outputRouter.teardownRawTap();
    void stopRawOutput();

    this.analyzer.reset();
    this.isRunning = true;

    try {
      const { methodUsed } = await this.sourceCapture.setupSource({
        ctx: activeCtx,
        mode: source,
        channels: this.lastChannels,
        stripBank: this.stripBank,
        desktopCaptureMethod: this.outputRouter.getDesktopCaptureMethod(),
        specializedDesktopDeviceId: this.outputRouter.getSpecializedDesktopDevice().deviceId,
        specializedDesktopLabel: this.outputRouter.getSpecializedDesktopDevice().label,
      });

      if (methodUsed) {
        this.outputRouter.setDesktopCaptureMethod(methodUsed);
      }

      this.stripBank.applyChannels(this.lastChannels, this.sourceMode);
      this.dspGraph.applyDsp(dsp);
      this.stripBank.setDspBypass(dsp.bypassed === true);
      this.syncOutputsAndSafety();

      if (this.outputRouter.isRawOutputActive()) {
        const prev = this.outputRouter.getRawOutputEngineStatus();
        await this.outputRouter.setRawOutputEnabled(
          true,
          this.isRunning,
          this.outputRouter.getRawOutputEndpointId(),
          { channels: prev.channels, exclusive: prev.exclusive }
        );
        this.syncOutputsAndSafety();
      }

      this.startWatchdog();
    } catch (err) {
      this.stopWatchdog();
      this.sourceCapture.teardown(this.stripBank);
      this.isRunning = false;
      this.syncOutputsAndSafety();
      throw err;
    }
  }

  public stop(): void {
    this.stopWatchdog();
    this.sourceCapture.teardown(this.stripBank);
    this.outputRouter.teardownRawTap();
    void stopRawOutput();

    this.isRunning = false;
    this.analyzer.reset();
    this.syncOutputsAndSafety();

    if (this.ctx && this.ctx.state === 'running') {
      void this.ctx.suspend().catch(() => {});
    }
  }

  public async syncChannelHardwareInputs(channels: InputChannel[]): Promise<void> {
    this.lastChannels = channels;
    await this.sourceCapture.syncChannelHardwareInputs(
      this.ctx,
      this.isRunning,
      this.sourceMode,
      channels,
      this.stripBank
    );
  }

  public applyChannels(channels: InputChannel[]): void {
    this.lastChannels = channels;
    this.stripBank.applyChannels(channels, this.sourceMode);
  }

  public applyDsp(dsp: DspConfig): void {
    this.lastDsp = dsp;
    this.dspGraph.applyDsp(dsp);
    // Global DSP bypass must reach the channel strips too (true wire bypass
    // of strip HPF/EQ/FX/comp while gain, pan, fader and bus sum keep working).
    this.stripBank.setDspBypass(dsp.bypassed === true);
  }

  public applySpeakerZones(zones: SpeakerZone[]): void {
    this.outputRouter.applySpeakerZones(zones);
  }

  // ---- Discrete jack router (5.1/7.1 per-jack zone routing) ----

  public setSimulatedJackDeviceId(id: string | null): void {
    this.outputRouter.setSimulatedJackDeviceId(id);
  }

  public setKnownDeviceChannelCounts(counts: Record<string, number>): void {
    this.outputRouter.setKnownDeviceChannelCounts(counts);
  }

  public sampleJackLevels(): Array<{ slot: string; zoneId: string; rmsDb: number }> {
    return this.outputRouter.sampleJackLevels();
  }

  public sampleOutputRailTelemetry(): Record<string, OutputRailTelemetry> {
    return this.outputRouter.sampleOutputRailTelemetry();
  }

  public getJackRoutingStatus() {
    return this.outputRouter.getJackRoutingStatus();
  }

  public async setOutputDevice(deviceId?: string): Promise<boolean> {
    const ok = await this.outputRouter.setOutputDevice(deviceId, { allowFallbackToDefault: false });
    this.syncOutputsAndSafety();
    return ok;
  }

  public getPreferredOutputDeviceId(): string {
    return this.outputRouter.getPreferredOutputDeviceId();
  }

  public async setStreamOutputDevice(deviceId?: string): Promise<boolean> {
    const ok = await this.outputRouter.setStreamOutputDevice(deviceId);
    this.syncOutputsAndSafety();
    return ok;
  }

  public getPreferredStreamOutputDeviceId(): string {
    return this.outputRouter.getPreferredStreamOutputDeviceId();
  }

  public async setRawOutputEnabled(
    enabled: boolean,
    endpointId?: string,
    options?: { channels?: number; exclusive?: boolean }
  ): Promise<boolean> {
    const ok = await this.outputRouter.setRawOutputEnabled(
      enabled,
      this.isRunning,
      endpointId,
      options
    );
    this.syncOutputsAndSafety();
    return ok;
  }

  /** v2 native per-jack engine snapshot (Discrete Jack Bay UI). */
  public getRawOutputEngineStatus(): {
    active: boolean;
    exclusive: boolean;
    channels: number;
    feed: 'master' | 'jack' | null;
  } {
    return this.outputRouter.getRawOutputEngineStatus();
  }

  public setMonitorAudible(audible: boolean): void {
    this.outputRouter.setMonitorAudible(audible);
    this.syncOutputsAndSafety();
  }

  public setMonitorLevelDb(db: number): void {
    this.outputRouter.setMonitorLevelDb(db);
    this.syncOutputsAndSafety();
  }

  public setTalkbackActive(active: boolean): void {
    this.outputRouter.setTalkbackActive(active);
    this.syncOutputsAndSafety();
  }

  public setEmergencyMute(muted: boolean): void {
    this.outputRouter.setEmergencyMute(muted);
    this.syncOutputsAndSafety();
  }

  public getIsRunning(): boolean {
    return this.isRunning;
  }

  public getSampleRate(): number {
    return this.ctx?.sampleRate ?? 48000;
  }

  public getActiveInputLabel(): string | null {
    return this.sourceCapture.getActiveInputLabel();
  }

  public getLatestSpectrum(): SpectrumSnapshot {
    return this.analyzer.getLatestSpectrum(
      this.isRunning ? this.dspGraph : null,
      this.isRunning
    );
  }

  public sampleFastLevels(): FastMeterSnapshot {
    return this.analyzer.sampleFastLevels({
      isRunning: this.isRunning,
      graph: this.dspGraph,
      stripBank: this.stripBank,
      dsp: this.lastDsp,
    });
  }

  public sampleTelemetry(options?: {
    includeSpectrum?: boolean;
  }): { telemetry: SignalTelemetry; spectrum: SpectrumSnapshot } {
    return this.analyzer.sampleTelemetry({
      ctx: this.ctx,
      isRunning: this.isRunning,
      sourceMode: this.sourceMode,
      activeInputLabel: this.sourceCapture.getActiveInputLabel(),
      graph: this.dspGraph,
      stripBank: this.stripBank,
      dsp: this.lastDsp,
      includeSpectrum: options?.includeSpectrum,
    });
  }

  public getSignalGraphReport(): SignalGraphReport {
    return this.dspGraph.getReport();
  }
}

export const liveAudioEngine = new LiveAudioEngine();

export function subscribeHardwareChanges(cb: () => void): () => void {
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.addEventListener) {
    return () => {};
  }
  navigator.mediaDevices.addEventListener('devicechange', cb);
  return () => {
    navigator.mediaDevices.removeEventListener('devicechange', cb);
  };
}

async function enumerateAudioDevicesByKind(kind: MediaDeviceKind): Promise<MediaDeviceInfo[]> {
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.enumerateDevices) {
    return [];
  }
  try {
    const devices = await navigator.mediaDevices.enumerateDevices();
    if (kind === 'audioinput') {
      return deduplicateMediaDevices(devices, 'audioinput', { excludeLoopbacks: true });
    }
    if (kind === 'audiooutput') {
      return deduplicateMediaDevices(devices, 'audiooutput');
    }
    return devices.filter((d) => d.kind === kind);
  } catch (err) {
    console.warn(`enumerateAudioDevices(${kind}) failed:`, err);
    return [];
  }
}

export function enumerateAudioInputs(): Promise<MediaDeviceInfo[]> {
  return enumerateAudioDevicesByKind('audioinput');
}

export function enumerateAudioOutputs(): Promise<MediaDeviceInfo[]> {
  return enumerateAudioDevicesByKind('audiooutput');
}
