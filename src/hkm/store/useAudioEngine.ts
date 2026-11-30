import { useCallback, useEffect, useRef, useState } from 'react';
import type {
  AuditAuthority,
  AudioSourceSimulation,
  DiagnosticFinding,
  DspConfig,
  HardwareDevice,
  InputChannel,
  OutputRailTelemetry,
  SignalTelemetry,
  SpeakerZone,
} from '../types/audio.ts';
import {
  liveAudioEngine,
  type SpectrumSnapshot,
  type SystemAudioBridgeState,
  type SystemAudioCaptureMethod,
} from '../audio/liveAudioEngine.ts';
import { INITIAL_DESKTOP_BRIDGE_STATE } from '../audio/systemAudioBridge.ts';
import {
  applyDspPluginToConfig,
  type LoadedPluginRecord,
} from '../plugins/pluginManager.ts';
import { isDesktopApp } from '../utils/appApi.ts';
import { getSystemCpuPercent } from '../utils/systemMetrics.ts';
import { diagError, diagWarn } from '../utils/diagnosticsLog.ts';
import { toastBackgroundWarning } from '../utils/hkmToast.ts';

export const INITIAL_TELEMETRY: SignalTelemetry = {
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
  feedbackRisk: { detected: false, severity: 'clear', frequencyHz: null, heldSec: 0, prominenceDb: 0, persistenceSec: 0, confidence: 0 },
  humRisk: { detected: false, fundamentalHz: null, harmonic100Db: -96, harmonic150Db: -96, confidence: 0 },
  mudRisk: { detected: false, bandEnergyDb: -96, centerHz: 220 },
  clippingEvents: 0,
};

export const INITIAL_SPECTRUM: SpectrumSnapshot = {
  frequencies: new Float32Array(2048),
  preDb: new Float32Array(2048).fill(-96),
  postDb: new Float32Array(2048).fill(-96),
};

interface UseAudioEngineProps {
  dsp: DspConfig;
  channels: InputChannel[];
  zones?: SpeakerZone[];
  activeDevice: HardwareDevice;
  bufferSize: number;
  sampleRate: number;
  plugins: LoadedPluginRecord[];
  needsSpectrumState?: boolean;
  onSendWsTelemetry?: (telemetry: SignalTelemetry) => void;
  logAudit: (action: string, detail: string, authority?: AuditAuthority) => void;
  onAddFinding?: (finding: DiagnosticFinding) => void;
  onPrepareBridgeStrip?: (mode: AudioSourceSimulation) => void;
  onInputsUnlocked?: () => void;
}

function formatEngineError(err: unknown, fallback: string): string {
  if (typeof err === 'string' && err.trim().length > 0) {
    return err.trim();
  }
  if (err instanceof Error && err.message.trim().length > 0) {
    return err.message.trim();
  }
  if (err && typeof err === 'object' && 'message' in err) {
    const m = (err as { message?: unknown }).message;
    if (typeof m === 'string' && m.trim().length > 0) return m.trim();
  }
  return fallback;
}

function prepareChannelsForSource(
  currentChannels: InputChannel[],
  source: AudioSourceSimulation
): InputChannel[] {
  if (source !== 'desktop-audio' && source !== 'pink-noise') {
    return currentChannels;
  }
  return currentChannels.map((ch, idx) =>
    idx === 0 && !ch.hardwareInputId && ch.faderDb <= -47.5
      ? { ...ch, faderDb: 0, gainDb: 24, mute: false }
      : ch
  );
}

export function useAudioEngine({
  dsp,
  channels,
  zones,
  activeDevice,
  bufferSize,
  sampleRate,
  plugins,
  needsSpectrumState = false,
  onSendWsTelemetry,
  logAudit,
  onAddFinding,
  onPrepareBridgeStrip,
  onInputsUnlocked,
}: UseAudioEngineProps) {
  const [audioSource, setAudioSource] = useState<AudioSourceSimulation>('live-mic');
  const [engineRunning, setEngineRunning] = useState(false);
  const [monitorAudible, setMonitorAudible] = useState(false);
  const [audioError, setAudioErrorState] = useState<string | null>(null);
  const [outputRailTelemetry, setOutputRailTelemetry] = useState<
    Record<string, OutputRailTelemetry>
  >({});
  // Every engine failure that reaches the operator's error banner also lands
  // in the flight recorder, so System Info → Support Log tells the full story
  // of a mid-service incident (what failed, when, in which order).
  const setAudioError = useCallback((message: string | null) => {
    if (message) diagError('engine', message);
    setAudioErrorState(message);
  }, []);
  const [telemetry, setTelemetry] = useState<SignalTelemetry>(INITIAL_TELEMETRY);
  const [spectrum, setSpectrum] = useState<SpectrumSnapshot>(INITIAL_SPECTRUM);
  const [systemCpuPercent, setSystemCpuPercent] = useState<number | null>(null);
  const [schedulingRisk, setSchedulingRisk] = useState<'low' | 'elevated' | 'critical'>('low');
  const [desktopBridgeState, setDesktopBridgeState] = useState<SystemAudioBridgeState>(
    INITIAL_DESKTOP_BRIDGE_STATE
  );

  const lastTickTsRef = useRef<number>(performance.now());
  const lastTelemetryWsSentRef = useRef<number>(0);
  const lastSilentSigRef = useRef<string | null>(null);
  const schedulingStreakRef = useRef<{ elevated: number; critical: number }>({ elevated: 0, critical: 0 });
  const seenAutoIssuesRef = useRef<Set<string>>(new Set());
  const lastSyncedBindingsRef = useRef<string | null>(null);

  const onSendWsTelemetryRef = useRef(onSendWsTelemetry);
  onSendWsTelemetryRef.current = onSendWsTelemetry;
  const onAddFindingRef = useRef(onAddFinding);
  onAddFindingRef.current = onAddFinding;
  const logAuditRef = useRef(logAudit);
  logAuditRef.current = logAudit;
  const activeDeviceRef = useRef(activeDevice);
  activeDeviceRef.current = activeDevice;
  const channelsRef = useRef(channels);
  channelsRef.current = channels;
  const dspRef = useRef(dsp);
  dspRef.current = dsp;
  const audioSourceRef = useRef(audioSource);
  audioSourceRef.current = audioSource;
  const engineRunningRef = useRef(engineRunning);
  engineRunningRef.current = engineRunning;
  const onPrepareBridgeStripRef = useRef(onPrepareBridgeStrip);
  onPrepareBridgeStripRef.current = onPrepareBridgeStrip;
  const onInputsUnlockedRef = useRef(onInputsUnlocked);
  onInputsUnlockedRef.current = onInputsUnlocked;

  // Subscribe to Self-Healing Audio Watchdog recovery events so any mid-service hardware glitch
  // that auto-recovers is logged to the audit trail + diagnostics without interrupting service.
  useEffect(() => {
    return liveAudioEngine.subscribeRecovery((evt) => {
      diagWarn('engine', `Self-healed audio path (#${evt.recoveryCount}): ${evt.reason}`);
      logAuditRef.current(
        'Audio Path Auto-Recovered',
        `${evt.reason} (zero-restart recovery #${evt.recoveryCount})`,
        'system'
      );
      toastBackgroundWarning(
        `Audio path self-healed (${evt.reason}) — no restart needed.`,
        'engine:self-heal'
      );
    });
  }, []);

  // Keep the system/screen awake during live service while the audio engine is running
  // so Windows Modern Standby / browser sleep never suspends live church audio.
  useEffect(() => {
    if (!engineRunning || typeof navigator === 'undefined') return;
    const wakeLockApi = (navigator as unknown as {
      wakeLock?: { request: (type: 'screen') => Promise<{ release: () => Promise<void> }> };
    }).wakeLock;
    if (!wakeLockApi?.request) return;

    let cancelled = false;
    let sentinel: { release: () => Promise<void> } | null = null;

    const acquire = async () => {
      if (cancelled || document.hidden) return;
      try {
        sentinel = await wakeLockApi.request('screen');
      } catch {
        // Ignore if denied or unsupported in this window context
      }
    };

    const onVis = () => {
      if (!document.hidden && !cancelled) {
        void acquire();
      }
    };

    void acquire();
    document.addEventListener('visibilitychange', onVis);
    return () => {
      cancelled = true;
      document.removeEventListener('visibilitychange', onVis);
      void sentinel?.release().catch(() => {});
      sentinel = null;
    };
  }, [engineRunning]);

  // Subscribe to System Audio Input Bridge state & Self-Loopback Firewall
  useEffect(() => {
    return liveAudioEngine.subscribeDesktopBridge((next) => {
      setDesktopBridgeState((prev) => {
        if (
          prev.active === next.active &&
          prev.method === next.method &&
          prev.displaySurface === next.displaySurface &&
          prev.inputLabel === next.inputLabel &&
          prev.specializedDeviceId === next.specializedDeviceId &&
          prev.loopbackRisk === next.loopbackRisk &&
          prev.selfLoopbackBlocked === next.selfLoopbackBlocked &&
          prev.streamLoopbackBlocked === next.streamLoopbackBlocked &&
          prev.safetyReason === next.safetyReason &&
          prev.sampleRate === next.sampleRate
        ) {
          return prev;
        }
        return next;
      });
    });
  }, []);

  // Sample real Windows system CPU once per second, slower while hidden. This is
  // intentionally independent of engine state so standby resource use is visible.
  useEffect(() => {
    if (!isDesktopApp()) return;

    let cancelled = false;
    let timerId: number | null = null;

    const sample = async () => {
      if (document.hidden || cancelled) return;
      const value = await getSystemCpuPercent();
      if (cancelled || document.hidden) return;
      const rounded = value === null ? null : Math.round(value);
      setSystemCpuPercent((prev) => (prev === rounded ? prev : rounded));
      timerId = window.setTimeout(sample, 2000);
    };

    const onVisibilityChange = () => {
      if (timerId !== null) window.clearTimeout(timerId);
      timerId = null;
      if (!document.hidden && !cancelled) {
        timerId = window.setTimeout(sample, 0);
      }
    };

    if (!document.hidden) void sample();
    document.addEventListener('visibilitychange', onVisibilityChange);
    return () => {
      cancelled = true;
      if (timerId !== null) window.clearTimeout(timerId);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    };
  }, []);

  // Sync effective DSP into Web Audio Engine whenever DSP or active plugins update
  useEffect(() => {
    let effectiveDsp = dsp;
    plugins
      .filter((p) => p.kind === 'dsp-processor' && p.status === 'active' && !p.builtin)
      .forEach((p) => {
        effectiveDsp = applyDspPluginToConfig(effectiveDsp, p);
      });
    liveAudioEngine.applyDsp(effectiveDsp);
  }, [dsp, plugins]);

  // Sync per-channel strip fader/gain/mute and ONLY re-bind hardware streams when device bindings change in live-mic mode
  useEffect(() => {
    liveAudioEngine.applyChannels(channels);
    if (engineRunning && audioSource === 'live-mic') {
      const bindingSig = channels
        .map((c) => `${c.id}:${c.hardwareInputId ?? ''}`)
        .join('|');
      if (lastSyncedBindingsRef.current !== bindingSig) {
        lastSyncedBindingsRef.current = bindingSig;
        void liveAudioEngine.syncChannelHardwareInputs(channels).catch((err) => {
          setAudioError(err instanceof Error ? err.message : String(err));
        });
      }
    } else {
      lastSyncedBindingsRef.current = null;
    }
  }, [audioSource, channels, engineRunning]);

  // Sync speaker zone routing to multi-channel physical soundcard rear jacks
  useEffect(() => {
    if (zones && zones.length > 0) {
      liveAudioEngine.applySpeakerZones(zones);
    }
  }, [zones]);

  // Handle source stream unexpected ending (e.g., user clicked "Stop sharing" in browser)
  useEffect(() => {
    liveAudioEngine.setOnSourceEnded(() => {
      lastSyncedBindingsRef.current = null;
      setEngineRunning(false);
      setTelemetry({
        ...INITIAL_TELEMETRY,
        source: audioSourceRef.current,
        sampleRate: liveAudioEngine.getSampleRate(),
      });
      setSpectrum(INITIAL_SPECTRUM);
      logAuditRef.current(
        'Audio Capture Ended',
        'System desktop bridge or microphone capture stream was stopped.',
        'system'
      );
    });
    return () => liveAudioEngine.setOnSourceEnded(null);
  }, []);

  // Refresh hardware device list cleanly when live-mic start unlocks browser media permissions
  useEffect(() => {
    liveAudioEngine.setOnInputsUnlocked(() => {
      onInputsUnlockedRef.current?.();
    });
    return () => liveAudioEngine.setOnInputsUnlocked(null);
  }, []);

  // 5Hz visible / 2Hz hidden telemetry and FFT sampling.
  useEffect(() => {
    if (!engineRunning) {
      schedulingStreakRef.current = { elevated: 0, critical: 0 };
      lastSilentSigRef.current = null;
      setSchedulingRisk((prev) => (prev === 'low' ? prev : 'low'));
      return;
    }

    let cancelled = false;
    let timerId: number | null = null;
    lastTickTsRef.current = performance.now();

    const runTick = () => {
      if (cancelled) return;
      const tStart = performance.now();
      const intervalDelta = tStart - lastTickTsRef.current;
      lastTickTsRef.current = tStart;

      const snap = liveAudioEngine.sampleTelemetry({ includeSpectrum: needsSpectrumState });
      const execMs = performance.now() - tStart;

      const anyChannelActive = snap.telemetry.channelLevels.some(
        (c) => Number.isFinite(c.rmsDb) && c.rmsDb > -95
      );
      const isSilentNow =
        snap.telemetry.preRmsDb <= -95 &&
        snap.telemetry.postRmsDb <= -95 &&
        !anyChannelActive &&
        !snap.telemetry.feedbackRisk.detected &&
        !snap.telemetry.humRisk.detected &&
        !snap.telemetry.qualityGateEngaged;
      const silentSig = isSilentNow
        ? `${snap.telemetry.source}|${snap.telemetry.activeInputLabel ?? ''}|${snap.telemetry.capturedChannels}|${snap.telemetry.qualityScorePct ?? 100}|${snap.telemetry.clippingEvents}`
        : null;

      if (!silentSig || silentSig !== lastSilentSigRef.current) {
        lastSilentSigRef.current = silentSig;
        setTelemetry(snap.telemetry);
        setOutputRailTelemetry(liveAudioEngine.sampleOutputRailTelemetry());
        // While the input stays silent the spectrum is a flat noise floor:
        // repeatedly committing new Float32Array objects at 5Hz only burns
        // CPU/GC and re-renders spectrum consumers for zero visual change.
        if (needsSpectrumState) {
          setSpectrum(snap.spectrum);
        }
      }

      const nowTs = performance.now();
      if (nowTs - lastTelemetryWsSentRef.current >= 200) {
        lastTelemetryWsSentRef.current = nowTs;
        onSendWsTelemetryRef.current?.(snap.telemetry);
      }

      const quantumMs = (bufferSize / Math.max(8000, sampleRate)) * 1000;
      const expectedPeriod = document.hidden ? 500 : 200;

      // This flags delayed telemetry scheduling only; it is not an audio-thread
      // CPU reading or a confirmed WASAPI/Web Audio underrun.
      const isCriticalFrame =
        intervalDelta > expectedPeriod + 250 || execMs > quantumMs * 0.85;
      const isElevatedFrame =
        intervalDelta > expectedPeriod + 120 || execMs > quantumMs * 0.6;

      schedulingStreakRef.current.critical = isCriticalFrame
        ? Math.min(10, schedulingStreakRef.current.critical + 1)
        : Math.max(0, schedulingStreakRef.current.critical - 1);
      schedulingStreakRef.current.elevated = isElevatedFrame
        ? Math.min(10, schedulingStreakRef.current.elevated + 1)
        : Math.max(0, schedulingStreakRef.current.elevated - 1);

      const nextRisk: 'low' | 'elevated' | 'critical' =
        schedulingStreakRef.current.critical >= 4
          ? 'critical'
          : schedulingStreakRef.current.elevated >= 4
            ? 'elevated'
            : 'low';

      setSchedulingRisk((prev) => (prev === nextRisk ? prev : nextRisk));

      // Deterministic auto-diagnosis when feedback or hum persists
      if (
        snap.telemetry.feedbackRisk.detected &&
        snap.telemetry.feedbackRisk.frequencyHz &&
        !seenAutoIssuesRef.current.has(`fb-${snap.telemetry.feedbackRisk.frequencyHz}`)
      ) {
        const freq = snap.telemetry.feedbackRisk.frequencyHz;
        seenAutoIssuesRef.current.add(`fb-${freq}`);
        onAddFindingRef.current?.({
          id: `fb-${Date.now()}`,
          timestamp: new Date().toISOString(),
          severity: 'critical',
          category: 'feedback',
          title: `Sustained Narrow-Band Ringing Detected @ ${freq} Hz`,
          evidence: `+${snap.telemetry.feedbackRisk.prominenceDb.toFixed(1)} dB prominence for ${snap.telemetry.feedbackRisk.persistenceSec}s`,
          confidence: snap.telemetry.feedbackRisk.confidence,
          explanation: `A persistent narrow-band peak at ${freq} Hz has remained dominant above neighboring frequencies. Approve a surgical notch cut or reduce wedge/mic gain physically on ${activeDeviceRef.current.model}.`,
          physicalChecks: [
            'Verify pulpit/handheld mic is not pointed directly toward stage monitors or main PA.',
            'Reduce channel preamp gain slightly if ringing returns after notching.',
          ],
          proposedPatch: {
            description: `Notch -9.5 dB (Q=7.5) @ ${freq} Hz`,
            eqBandUpdate: {
              index: 3,
              enabled: true,
              label: 'Feedback Notch',
              frequency: freq,
              gainDb: -9.5,
              q: 7.5,
            },
          },
          status: 'pending',
          beforeSnapshot: { rmsDb: snap.telemetry.postRmsDb, peakDb: snap.telemetry.postPeakDb },
        });
      }

      if (
        snap.telemetry.humRisk.detected &&
        !seenAutoIssuesRef.current.has('hum-50')
      ) {
        seenAutoIssuesRef.current.add('hum-50');
        onAddFindingRef.current?.({
          id: `hum-${Date.now()}`,
          timestamp: new Date().toISOString(),
          severity: 'warning',
          category: 'hum',
          title: '50 Hz Electrical Mains Hum & 100/150 Hz Harmonics',
          evidence: `100 Hz @ ${snap.telemetry.humRisk.harmonic100Db} dB · 150 Hz @ ${snap.telemetry.humRisk.harmonic150Db} dB`,
          confidence: snap.telemetry.humRisk.confidence,
          explanation:
            'Detected stationary mains fundamental and harmonic buzz typical of a ground loop or faulty unbalanced instrument cable. Test a DI Ground Lift and swap the instrument TS cable before cutting bass frequencies with EQ.',
          physicalChecks: [
            'Toggle Ground Lift switch on the Bass DI box (e.g. Radial J48).',
            'Swap unbalanced instrument TS cable and verify bass amp/mixer share the same AC circuit.',
          ],
          proposedPatch: {
            description: 'Set Subsonic HPF to 42 Hz (preserves bass E1 fundamental)',
            hpfEnabled: true,
            hpfHz: 42,
          },
          status: 'pending',
          beforeSnapshot: { rmsDb: snap.telemetry.postRmsDb, peakDb: snap.telemetry.postPeakDb },
        });
      }

      if (!cancelled) {
        timerId = window.setTimeout(runTick, document.hidden ? 500 : 200);
      }
    };

    const onVis = () => {
      if (!document.hidden && !cancelled) {
        if (timerId !== null) window.clearTimeout(timerId);
        lastTickTsRef.current = performance.now();
        timerId = window.setTimeout(runTick, 50);
      }
    };

    timerId = window.setTimeout(runTick, 200);
    document.addEventListener('visibilitychange', onVis);

    return () => {
      cancelled = true;
      if (timerId !== null) window.clearTimeout(timerId);
      document.removeEventListener('visibilitychange', onVis);
    };
  }, [engineRunning, needsSpectrumState, bufferSize, sampleRate]);

  const handleToggleEngine = useCallback(async () => {
    setAudioError(null);
    if (engineRunningRef.current) {
      liveAudioEngine.stop();
      lastSyncedBindingsRef.current = null;
      setEngineRunning(false);
      const stoppedTelemetry: SignalTelemetry = {
        ...INITIAL_TELEMETRY,
        source: audioSourceRef.current,
        sampleRate: liveAudioEngine.getSampleRate(),
      };
      setTelemetry(stoppedTelemetry);
      setSpectrum(INITIAL_SPECTRUM);
      onSendWsTelemetryRef.current?.(stoppedTelemetry);
      logAuditRef.current('Stopped Audio Engine', 'Audio DSP processing placed into standby.', 'operator');
    } else {
      const currentSource = audioSourceRef.current;
      onPrepareBridgeStripRef.current?.(currentSource);
      const currentChannels = prepareChannelsForSource(channelsRef.current, currentSource);
      const currentDsp = dspRef.current;
      try {
        // Automatically enable live PA speaker monitoring when operator starts the audio engine
        // so audio flows straight to speakers on frame 0 instead of staying muted behind MON=false.
        liveAudioEngine.setMonitorAudible(true);
        await liveAudioEngine.start(currentSource, currentDsp, currentChannels);
        liveAudioEngine.applyChannels(currentChannels);
        liveAudioEngine.setMonitorAudible(true);
        setMonitorAudible(true);
        lastSyncedBindingsRef.current =
          currentSource === 'live-mic'
            ? currentChannels.map((c) => `${c.id}:${c.hardwareInputId ?? ''}`).join('|')
            : null;
        setEngineRunning(true);
        logAuditRef.current(
          'Started Audio Engine',
          `Source: ${currentSource} · Device: ${activeDeviceRef.current.model}`,
          'operator'
        );
      } catch (err) {
        lastSyncedBindingsRef.current = null;
        setEngineRunning(false);
        setAudioError(
          `Native audio engine start failed: ${formatEngineError(err, 'Unable to initialize native audio device.')}`
        );
      }
    }
  }, []);

  const handleSourceChange = useCallback(
    async (nextSrc: AudioSourceSimulation, autoStart = false) => {
      audioSourceRef.current = nextSrc;
      setAudioSource(nextSrc);
      seenAutoIssuesRef.current.clear();
      setAudioError(null);
      if (engineRunningRef.current || autoStart) {
        onPrepareBridgeStripRef.current?.(nextSrc);
        const currentChannels = prepareChannelsForSource(channelsRef.current, nextSrc);
        const currentDsp = dspRef.current;
        try {
          liveAudioEngine.setMonitorAudible(true);
          await liveAudioEngine.start(nextSrc, currentDsp, currentChannels);
          liveAudioEngine.applyChannels(currentChannels);
          liveAudioEngine.setMonitorAudible(true);
          setMonitorAudible(true);
          lastSyncedBindingsRef.current =
            nextSrc === 'live-mic'
              ? currentChannels.map((c) => `${c.id}:${c.hardwareInputId ?? ''}`).join('|')
              : null;
          setEngineRunning(true);
          logAuditRef.current('Switched Audio Source', `Input switched to ${nextSrc}`, 'operator');
        } catch (err) {
          liveAudioEngine.stop();
          lastSyncedBindingsRef.current = null;
          setEngineRunning(false);
          setTelemetry({
            ...INITIAL_TELEMETRY,
            source: nextSrc,
            sampleRate: liveAudioEngine.getSampleRate(),
          });
          setSpectrum(INITIAL_SPECTRUM);
          setAudioError(formatEngineError(err, 'Failed to switch audio source.'));
        }
      }
    },
    []
  );

  const setDesktopCaptureMethod = useCallback(
    async (method: SystemAudioCaptureMethod, autoStartOrRestart = false) => {
      liveAudioEngine.setDesktopCaptureMethod(method);
      if (autoStartOrRestart || (engineRunningRef.current && audioSourceRef.current === 'desktop-audio')) {
        setAudioSource('desktop-audio');
        setAudioError(null);
        onPrepareBridgeStripRef.current?.('desktop-audio');
        const preparedChannels = prepareChannelsForSource(channelsRef.current, 'desktop-audio');
        try {
          liveAudioEngine.setMonitorAudible(true);
          await liveAudioEngine.start('desktop-audio', dspRef.current, preparedChannels);
          liveAudioEngine.applyChannels(preparedChannels);
          liveAudioEngine.setMonitorAudible(true);
          setMonitorAudible(true);
          lastSyncedBindingsRef.current = null;
          setEngineRunning(true);
          logAuditRef.current(
            'Activated System Audio Input Bridge',
            `Method: ${method}`,
            'operator'
          );
        } catch (err) {
          liveAudioEngine.stop();
          setEngineRunning(false);
          setAudioError(
            formatEngineError(err, 'Failed to activate System Audio Input Bridge.')
          );
        }
      }
    },
    []
  );

  const setSpecializedDesktopDevice = useCallback(
    async (
      device: { deviceId: string | null; label?: string | null; groupId?: string | null },
      autoStartOrRestart = false
    ) => {
      liveAudioEngine.setSpecializedDesktopDevice(device);
      if (autoStartOrRestart || (engineRunningRef.current && audioSourceRef.current === 'desktop-audio')) {
        setAudioSource('desktop-audio');
        setAudioError(null);
        onPrepareBridgeStripRef.current?.('desktop-audio');
        const preparedChannels = prepareChannelsForSource(channelsRef.current, 'desktop-audio');
        try {
          liveAudioEngine.setMonitorAudible(true);
          await liveAudioEngine.start('desktop-audio', dspRef.current, preparedChannels);
          liveAudioEngine.applyChannels(preparedChannels);
          liveAudioEngine.setMonitorAudible(true);
          setMonitorAudible(true);
          lastSyncedBindingsRef.current = null;
          setEngineRunning(true);
          logAuditRef.current(
            'Bound Specialized Desktop Bridge',
            device.label || device.deviceId || 'Virtual Interface',
            'operator'
          );
        } catch (err) {
          liveAudioEngine.stop();
          setEngineRunning(false);
          setAudioError(
            formatEngineError(err, 'Failed to open specialized desktop audio interface.')
          );
        }
      }
    },
    []
  );

  const handleToggleMonitor = useCallback(() => {
    setMonitorAudible((prev) => {
      const next = !prev;
      liveAudioEngine.setMonitorAudible(next);
      return next;
    });
  }, []);

  const setMonitorAudibleState = useCallback((audible: boolean) => {
    setMonitorAudible(audible);
    liveAudioEngine.setMonitorAudible(audible);
  }, []);

  const ensureEngineStarted = useCallback(
    async (channelsOverride?: InputChannel[]): Promise<boolean> => {
      const targetChannels = channelsOverride ?? channelsRef.current;
      const currentSource = audioSourceRef.current;
      setAudioError(null);
      if (liveAudioEngine.getIsRunning()) {
        liveAudioEngine.applyChannels(targetChannels);
        try {
          if (currentSource === 'live-mic') {
            lastSyncedBindingsRef.current = targetChannels
              .map((c) => `${c.id}:${c.hardwareInputId ?? ''}`)
              .join('|');
            await liveAudioEngine.syncChannelHardwareInputs(targetChannels);
          }
          return true;
        } catch (err) {
          setAudioError(err instanceof Error ? err.message : String(err));
          return false;
        }
      }
      try {
        liveAudioEngine.setMonitorAudible(true);
        await liveAudioEngine.start(currentSource, dspRef.current, targetChannels);
        liveAudioEngine.applyChannels(targetChannels);
        liveAudioEngine.setMonitorAudible(true);
        setMonitorAudible(true);
        lastSyncedBindingsRef.current =
          currentSource === 'live-mic'
            ? targetChannels.map((c) => `${c.id}:${c.hardwareInputId ?? ''}`).join('|')
            : null;
        setEngineRunning(true);
        logAuditRef.current(
          'Started Audio Engine',
          `Source: ${currentSource} · Device: ${activeDeviceRef.current.model}`,
          'operator'
        );
        return true;
      } catch (err) {
        lastSyncedBindingsRef.current = null;
        setEngineRunning(false);
        setAudioError(
          `Native audio engine start failed: ${formatEngineError(err, 'Unable to initialize native audio device.')}`
        );
        return false;
      }
    },
    []
  );

  return {
    audioSource,
    setAudioSource,
    engineRunning,
    setEngineRunning,
    monitorAudible,
    audioError,
    setAudioError,
    telemetry,
    setTelemetry,
    outputRailTelemetry,
    spectrum,
    setSpectrum,
    systemCpuPercent,
    schedulingRisk,
    desktopBridgeState,
    setDesktopCaptureMethod,
    setSpecializedDesktopDevice,
    handleToggleEngine,
    handleSourceChange,
    handleToggleMonitor,
    setMonitorAudibleState,
    ensureEngineStarted,
  };
}
