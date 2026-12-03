'use client';

import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  ArrowRight,
  Cable,
  Disc,
  Guitar,
  Mic,
  MoreHorizontal,
  Plus,
  Power,
  RefreshCw,
  Sliders,
  Trash2,
  Volume2,
} from 'lucide-react';
import type {
  AudioSourceSimulation,
  ChannelFxRackState,
  ChannelInputMode,
  DcaGroupName,
  InputChannel,
  InputSourceCategory,
  SignalTelemetry,
} from '../types/audio.ts';
import { countEngagedFx } from '../audio/fx/fxDefinition.ts';
import { liveAudioEngine, type FastMeterSnapshot } from '../audio/liveAudioEngine.ts';
import { ChannelFxRackPanel } from './ChannelFxRack.tsx';
import { RotaryKnob, SegmentedLedMeter } from './StudioControls.tsx';

export interface StageMixingConsoleProps {
  channels: InputChannel[];
  inputDevices: MediaDeviceInfo[];
  audioSource: AudioSourceSimulation;
  selectedChannelId: string;
  onSelectChannel: (id: string) => void;
  onChangeAudioSource: (source: AudioSourceSimulation) => void;
  onToggleEngine?: () => void;
  onEnsureEngineStarted?: (overrideChannels?: InputChannel[]) => void;
  monitorAudible?: boolean;
  onToggleMonitor?: () => void;
  activeOutputLabel?: string;
  onUpdateChannel: (id: string, patch: Partial<InputChannel>) => void;
  onUpdateChannelFx: (
    channelId: string,
    updater: (rack: ChannelFxRackState) => ChannelFxRackState
  ) => void;
  onAddChannel: (name?: string, role?: string) => void;
  onRemoveChannel: (id: string) => void;
  onScanAudioDevices: () => void;
  onClearSolos: () => void;
  telemetry: SignalTelemetry;
  engineRunning: boolean;
  locked: boolean;
  onNextStage: () => void;
}

const DCA_CYCLE: DcaGroupName[] = [
  'None',
  'DCA 1 · Vox',
  'DCA 2 · Band',
  'DCA 3 · Choir',
  'DCA 4 · Speech',
];

const CATEGORY_CYCLE: InputSourceCategory[] = ['mic', 'instrument', 'media', 'line', 'additional'];

const CATEGORY_META: Record<
  InputSourceCategory,
  { short: string; label: string; icon: React.FC<{ className?: string }> }
> = {
  mic: { short: 'VOX', label: 'Microphone', icon: Mic },
  instrument: { short: 'INST', label: 'Instrument', icon: Guitar },
  media: { short: 'MEDIA', label: 'Media / PC', icon: Disc },
  line: { short: 'LINE', label: 'Line In', icon: Cable },
  additional: { short: 'AUX', label: 'Additional', icon: MoreHorizontal },
};

const PRECISION_FADER_MARKS = [
  { label: '+10', pct: 97 },
  { label: '+5', pct: 89 },
  { label: '0', pct: 81 },
  { label: '-6', pct: 67 },
  { label: '-12', pct: 55 },
  { label: '-20', pct: 40 },
  { label: '-36', pct: 18 },
  { label: '-48', pct: 4 },
];

function inferCategory(ch: InputChannel): InputSourceCategory {
  if (ch.inputCategory) return ch.inputCategory;
  if (ch.inputMode === 'inst') return 'instrument';
  const text = `${ch.role} ${ch.name}`.toLowerCase();
  if (
    text.includes('vocal') ||
    text.includes('mic') ||
    text.includes('pastor') ||
    text.includes('speech') ||
    text.includes('choir')
  ) {
    return 'mic';
  }
  if (
    text.includes('guitar') ||
    text.includes('bass') ||
    text.includes('key') ||
    text.includes('piano') ||
    text.includes('drum')
  ) {
    return 'instrument';
  }
  if (
    text.includes('media') ||
    text.includes('usb') ||
    text.includes('bluetooth') ||
    text.includes('playback') ||
    text.includes('desktop')
  ) {
    return 'media';
  }
  if (ch.inputMode === 'line' || text.includes('line')) return 'line';
  return 'additional';
}

interface TactileSiliconeKeyProps {
  label: string;
  active: boolean;
  tone: 'slate' | 'amber' | 'violet' | 'red' | 'emerald' | 'sky';
  disabled?: boolean;
  onClick: () => void;
  title?: string;
  compact?: boolean;
}

const TactileSiliconeKey: React.FC<TactileSiliconeKeyProps> = ({
  label,
  active,
  tone,
  disabled,
  onClick,
  title,
  compact = false,
}) => {
  const activeStyles: Record<TactileSiliconeKeyProps['tone'], string> = {
    slate:
      'bg-gradient-to-b from-[#3B4A5E] to-[#263140] border-slate-400/70 text-white shadow-[0_0_8px_rgba(148,163,184,0.35),inset_0_1px_0_rgba(255,255,255,0.22)]',
    amber:
      'bg-gradient-to-b from-[#D97706] to-[#92400E] border-amber-300/80 text-white shadow-[0_0_10px_rgba(245,158,11,0.45),inset_0_1px_0_rgba(255,255,255,0.3)]',
    violet:
      'bg-gradient-to-b from-[#7C3AED] to-[#5B21B6] border-violet-300/80 text-white shadow-[0_0_10px_rgba(139,92,246,0.45),inset_0_1px_0_rgba(255,255,255,0.28)]',
    red:
      'bg-gradient-to-b from-[#DC2626] to-[#991B1B] border-rose-300/80 text-white shadow-[0_0_12px_rgba(239,68,68,0.5),inset_0_1px_0_rgba(255,255,255,0.28)]',
    emerald:
      'bg-gradient-to-b from-[#10B981] to-[#047857] border-emerald-300/90 text-slate-950 shadow-[0_0_12px_rgba(16,185,129,0.5),inset_0_1px_0_rgba(255,255,255,0.38)]',
    sky:
      'bg-gradient-to-b from-[#0D9488] to-[#115E59] border-teal-300/80 text-teal-50 shadow-[0_0_10px_rgba(45,212,191,0.4),inset_0_1px_0_rgba(255,255,255,0.28)]',
  };

  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      title={title}
      className={`${compact ? 'h-6 text-[9px]' : 'h-7 text-[9.5px]'} rounded-md border font-mono font-bold tracking-wider flex items-center justify-center transition-all cursor-pointer active:translate-y-px disabled:opacity-35 ${
        active
          ? activeStyles[tone]
          : 'bg-gradient-to-b from-[#1E2733] to-[#131922] border-[#2E3B4D] text-slate-300 hover:border-teal-400/50 hover:text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.08),0_2px_4px_rgba(0,0,0,0.45)]'
      }`}
    >
      {label}
    </button>
  );
};

export const StageMixingConsole: React.FC<StageMixingConsoleProps> = ({
  channels,
  inputDevices,
  audioSource,
  selectedChannelId,
  onSelectChannel,
  onChangeAudioSource,
  onToggleEngine,
  onEnsureEngineStarted,
  monitorAudible = false,
  onToggleMonitor,
  activeOutputLabel = 'OS default route',
  onUpdateChannel,
  onUpdateChannelFx,
  onAddChannel,
  onRemoveChannel,
  onScanAudioDevices,
  onClearSolos,
  telemetry,
  engineRunning,
  locked,
  onNextStage,
}) => {
  const [showBindInactivePopover, setShowBindInactivePopover] = useState(false);
  const [editingName, setEditingName] = useState(false);
  const [fastMeters, setFastMeters] = useState<FastMeterSnapshot | null>(null);

  // Smooth live hardware meter polling (quantized diffing = ZERO React re-renders on silence/idle!)
  useEffect(() => {
    if (!engineRunning) {
      setFastMeters(null);
      return;
    }
    let active = true;
    let id: number | null = null;
    const q = (v: number) => (Number.isFinite(v) ? Math.round(v * 4) / 4 : -96);
    const arrEq = (a: number[], b: number[]) =>
      a.length === b.length && a.every((v, i) => q(v) === q(b[i]));

    const sample = () => {
      if (!active || document.hidden) return;
      const next = liveAudioEngine.sampleFastLevels();
      setFastMeters((prev) => {
        if (
          prev &&
          prev.isRunning === next.isRunning &&
          prev.capturedChannels === next.capturedChannels &&
          q(prev.preRmsDb) === q(next.preRmsDb) &&
          q(prev.postRmsDb) === q(next.postRmsDb) &&
          q(prev.postLRmsDb) === q(next.postLRmsDb) &&
          q(prev.postRRmsDb) === q(next.postRRmsDb) &&
          q(prev.postPeakDb) === q(next.postPeakDb) &&
          q(prev.postLPeakDb) === q(next.postLPeakDb) &&
          q(prev.postRPeakDb) === q(next.postRPeakDb) &&
          q(prev.masterGrDb) === q(next.masterGrDb) &&
          arrEq(prev.channelRmsDb, next.channelRmsDb) &&
          arrEq(prev.channelPeakDb, next.channelPeakDb) &&
          arrEq(prev.channelCompGrDb, next.channelCompGrDb) &&
          arrEq(prev.channelLatencyMs, next.channelLatencyMs)
        ) {
          return prev;
        }
        return next;
      });
    };

    const start = () => {
      if (id === null && !document.hidden) {
        sample();
        id = window.setInterval(sample, 80);
      }
    };
    const stop = () => {
      if (id !== null) {
        window.clearInterval(id);
        id = null;
      }
    };
    const onVis = () => {
      if (document.hidden) stop();
      else start();
    };

    start();
    document.addEventListener('visibilitychange', onVis);
    return () => {
      active = false;
      stop();
      document.removeEventListener('visibilitychange', onVis);
    };
  }, [engineRunning]);

  const availableDeviceIds = useMemo(
    () => new Set(inputDevices.map((d) => d.deviceId).filter(Boolean)),
    [inputDevices]
  );

  // Only available / connected input channels appear active in the top tab rail
  const { activeChannels, inactiveChannels } = useMemo(() => {
    const anyExplicitlyBound = channels.some((c) =>
      Boolean(c.hardwareInputId && availableDeviceIds.has(c.hardwareInputId))
    );
    const active: InputChannel[] = [];
    const inactive: InputChannel[] = [];

    channels.forEach((ch, idx) => {
      const boundLive = Boolean(ch.hardwareInputId && availableDeviceIds.has(ch.hardwareInputId));
      const activeBridge =
        (audioSource === 'desktop-audio' || audioSource === 'pink-noise') && idx === 0;
      const autoMatchedDevice =
        !anyExplicitlyBound && inputDevices.length > 0 && idx < inputDevices.length;
      const fallbackPrimary = inputDevices.length === 0 && idx === 0;

      if (boundLive || activeBridge || autoMatchedDevice || fallbackPrimary) {
        active.push(ch);
      } else {
        inactive.push(ch);
      }
    });

    if (active.length === 0 && channels.length > 0) {
      active.push(channels[0]);
      return { activeChannels: active, inactiveChannels: channels.slice(1) };
    }
    return { activeChannels: active, inactiveChannels: inactive };
  }, [audioSource, availableDeviceIds, channels, inputDevices.length]);

  const activeChannel = useMemo(
    () => activeChannels.find((c) => c.id === selectedChannelId) ?? activeChannels[0] ?? channels[0],
    [activeChannels, channels, selectedChannelId]
  );

  useEffect(() => {
    if (activeChannel && activeChannel.id !== selectedChannelId) {
      onSelectChannel(activeChannel.id);
    }
  }, [activeChannel, selectedChannelId, onSelectChannel]);

  const channelLevels = telemetry.channelLevels || [];
  const anySolo = channels.some((c) => c.solo);

  const handleActivateInactiveChannel = useCallback(
    (ch: InputChannel, deviceId: string) => {
      const dev = inputDevices.find((d) => d.deviceId === deviceId);
      onUpdateChannel(ch.id, {
        hardwareInputId: deviceId || undefined,
        hardwareInputLabel: dev?.label || undefined,
        mute: false,
      });
      onSelectChannel(ch.id);
      setShowBindInactivePopover(false);
    },
    [inputDevices, onSelectChannel, onUpdateChannel]
  );

  if (!activeChannel) return null;

  const activeChannelArrayIndex = channels.findIndex((c) => c.id === activeChannel.id);
  const fastRms =
    engineRunning && fastMeters && activeChannelArrayIndex >= 0
      ? fastMeters.channelRmsDb[activeChannelArrayIndex]
      : undefined;
  const fastPeak =
    engineRunning && fastMeters && activeChannelArrayIndex >= 0
      ? fastMeters.channelPeakDb[activeChannelArrayIndex]
      : undefined;
  const chLvl = activeChannelArrayIndex >= 0 ? channelLevels[activeChannelArrayIndex] : undefined;
  const chRms =
    engineRunning && typeof fastRms === 'number' && Number.isFinite(fastRms)
      ? fastRms
      : engineRunning && chLvl && Number.isFinite(chLvl.rmsDb)
        ? chLvl.rmsDb
        : -96;
  const chPeak =
    engineRunning && typeof fastPeak === 'number' && Number.isFinite(fastPeak)
      ? fastPeak
      : engineRunning && chLvl && Number.isFinite(chLvl.peakDb)
        ? chLvl.peakDb
        : -96;
  // Live input pipeline latency for the active channel (ring occupancy + device estimate).
  const chLatencyMs =
    engineRunning && fastMeters && activeChannelArrayIndex >= 0
      ? fastMeters.channelLatencyMs?.[activeChannelArrayIndex]
      : undefined;
  // Pre-fader / pre-mute live input meter — ALWAYS shows incoming audio even while channel is muted!
  const chMeterPct = engineRunning
    ? Math.max(0, Math.min(100, ((chRms + 60) / 60) * 100))
    : 0;

  const faderDb =
    typeof activeChannel.faderDb === 'number' && Number.isFinite(activeChannel.faderDb)
      ? activeChannel.faderDb
      : 0;
  const faderPct = Math.max(3, Math.min(97, ((faderDb + 48) / 58) * 100));
  const gainDb =
    typeof activeChannel.gainDb === 'number' && Number.isFinite(activeChannel.gainDb)
      ? activeChannel.gainDb
      : 0;
  const pan =
    typeof activeChannel.pan === 'number' && Number.isFinite(activeChannel.pan)
      ? activeChannel.pan
      : 0;
  const mode: ChannelInputMode = activeChannel.inputMode || 'mic';
  const cat = inferCategory(activeChannel);
  const CatIcon = CATEGORY_META[cat].icon;

  const postL =
    engineRunning && fastMeters && Number.isFinite(fastMeters.postLRmsDb)
      ? fastMeters.postLRmsDb
      : Number.isFinite(telemetry.postLRmsDb)
        ? telemetry.postLRmsDb
        : -96;
  const postR =
    engineRunning && fastMeters && Number.isFinite(fastMeters.postRRmsDb)
      ? fastMeters.postRRmsDb
      : Number.isFinite(telemetry.postRRmsDb)
        ? telemetry.postRRmsDb
        : -96;
  const postPeakL =
    engineRunning && fastMeters && Number.isFinite(fastMeters.postLPeakDb)
      ? fastMeters.postLPeakDb
      : Number.isFinite(telemetry.postLPeakDb)
        ? telemetry.postLPeakDb
        : -96;
  const postPeakR =
    engineRunning && fastMeters && Number.isFinite(fastMeters.postRPeakDb)
      ? fastMeters.postRPeakDb
      : Number.isFinite(telemetry.postRPeakDb)
        ? telemetry.postRPeakDb
        : -96;
  const masterMeterPct = engineRunning
    ? Math.max(0, Math.min(100, ((Math.max(postL, postR) + 60) / 60) * 100))
    : 0;

  const engagedFxCount = activeChannel.fxRack ? countEngagedFx(activeChannel.fxRack) : 0;

  const cycleDca = () => {
    const cur = DCA_CYCLE.indexOf(activeChannel.dcaGroup);
    const next = DCA_CYCLE[(cur + 1) % DCA_CYCLE.length];
    onUpdateChannel(activeChannel.id, { dcaGroup: next });
  };

  const cycleCategory = () => {
    const cur = CATEGORY_CYCLE.indexOf(cat);
    const next = CATEGORY_CYCLE[(cur + 1) % CATEGORY_CYCLE.length];
    onUpdateChannel(activeChannel.id, { inputCategory: next });
  };

  const cycleInputMode = () => {
    const modes: ChannelInputMode[] = ['mic', 'line', 'inst'];
    const next = modes[(modes.indexOf(mode) + 1) % modes.length];
    onUpdateChannel(activeChannel.id, {
      inputMode: next,
      phantom48v: next === 'inst' ? false : activeChannel.phantom48v,
    });
  };

  // Compute SVG arc gauge progress (250° sweep around center (42,30), r=24) for the Input Conditioning header arc
  const arcNorm = Math.max(
    0,
    Math.min(1, engineRunning ? (chRms + 60) / 60 : (gainDb / 60))
  );
  const arcTotalLen = 104.72;
  const arcDashOffset = arcTotalLen * (1 - arcNorm);

  return (
    <div className="h-full flex flex-col gap-2 p-2.5 bg-[#070A0F] overflow-hidden">
      {/* TOP BAR: Compact Stage Header + Active Input Channel Tabs (Brushed Gunmetal + Teal Active Ring) */}
      <div className="shrink-0 relative flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 rounded-xl border border-[#243040] bg-gradient-to-b from-[#131922] to-[#0C1119] shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]">
        <div className="flex flex-wrap items-center gap-1.5 flex-1 min-w-0">
          <div className="flex items-center gap-1.5 pr-2 border-r border-[#232F3F]">
            <Sliders className="w-3.5 h-3.5 text-teal-400" />
            <span className="font-mono text-[10px] font-black uppercase tracking-wider text-teal-300">
              STAGE 1 · ACTIVE INPUTS ({activeChannels.length})
            </span>
          </div>

          {activeChannels.map((ch) => {
            const isSelected = ch.id === activeChannel.id;
            const arrIdx = channels.findIndex((c) => c.id === ch.id);
            const fRms =
              engineRunning && fastMeters && arrIdx >= 0 ? fastMeters.channelRmsDb[arrIdx] : undefined;
            const lvl = arrIdx >= 0 ? channelLevels[arrIdx] : undefined;
            const liveDb =
              typeof fRms === 'number' && Number.isFinite(fRms)
                ? fRms
                : lvl && Number.isFinite(lvl.rmsDb)
                  ? lvl.rmsDb
                  : -96;
            const hasSignal = engineRunning && liveDb > -55;
            const fxCount = ch.fxRack ? countEngagedFx(ch.fxRack) : 0;
            const tabCat = CATEGORY_META[inferCategory(ch)].short;

            return (
              <button
                key={ch.id}
                type="button"
                onClick={() => {
                  setEditingName(false);
                  onSelectChannel(ch.id);
                }}
                className={`flex items-center gap-1.5 px-2.5 py-1 rounded-lg border font-mono text-[10.5px] font-bold transition-all cursor-pointer ${
                  isSelected
                    ? 'border-teal-400/90 bg-gradient-to-b from-[#132B30] to-[#0C1D22] text-white shadow-[0_0_12px_rgba(45,212,191,0.3)]'
                    : 'border-[#253141] bg-[#0D131C] text-slate-300 hover:border-teal-500/50 hover:text-white'
                }`}
              >
                <span
                  className={`w-2 h-2 rounded-full ${
                    ch.mute
                      ? 'bg-rose-500'
                      : hasSignal
                        ? 'bg-[#22C55E] shadow-[0_0_8px_#22C55E]'
                        : 'bg-teal-500/70'
                  }`}
                />
                <span className="text-teal-300 text-[9.5px]">
                  {ch.index}·{tabCat}
                </span>
                <span className="max-w-[120px] truncate">{ch.name}</span>
                {ch.mute && (
                  <span className="px-1 rounded bg-rose-950 text-rose-300 text-[8px]">M</span>
                )}
                {ch.solo && (
                  <span className="px-1 rounded bg-emerald-950 text-emerald-300 text-[8px]">S</span>
                )}
                {fxCount > 0 && (
                  <span className="px-1 rounded bg-violet-950 text-violet-300 text-[8px]">
                    FX:{fxCount}
                  </span>
                )}
              </button>
            );
          })}

          {inactiveChannels.length > 0 && (
            <button
              type="button"
              onClick={() => setShowBindInactivePopover((v) => !v)}
              className="px-2 py-1 rounded-lg border border-[#222E3D] bg-[#090D14] text-slate-500 hover:text-slate-300 hover:border-slate-600 font-mono text-[9.5px] cursor-pointer"
              title="Inactive input slots have no connected hardware input. Click to bind an available hardware port."
            >
              {inactiveChannels.length} Inactive
            </button>
          )}
          {!locked && (
            <button
              type="button"
              onClick={() => onAddChannel(`Input ${channels.length + 1}`, 'Vocal Mic')}
              className="flex items-center gap-0.5 px-2 py-1 rounded-lg bg-teal-600/20 hover:bg-teal-600 border border-teal-500/40 text-teal-200 hover:text-white font-mono text-[9.5px] font-bold cursor-pointer"
            >
              <Plus className="w-3 h-3" />
              ADD
            </button>
          )}
        </div>

        {/* Right Controls: Engine, Capture Mode, Scan, Solo Clear and DSP */}
        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[9.5px] shrink-0">
          {onToggleEngine && (
            <button
              type="button"
              onClick={onToggleEngine}
              className={`flex items-center gap-1 px-2.5 py-1 rounded-lg border font-black cursor-pointer transition-all ${
                engineRunning
                  ? 'bg-emerald-600/25 border-emerald-400 text-emerald-200 shadow-[0_0_10px_rgba(16,185,129,0.35)]'
                  : 'bg-amber-500 border-amber-300 text-slate-950 shadow-[0_0_10px_rgba(245,158,11,0.45)]'
              }`}
              title={engineRunning ? 'Audio Engine Live — click to stop' : 'Click to start audio capture on all active inputs'}
            >
              <Power className="w-3 h-3" />
              {engineRunning ? 'LIVE' : 'START AUDIO'}
            </button>
          )}
          <div className="flex items-center rounded-lg border border-[#263344] bg-[#080C12] p-0.5">
            {(
              [
                { id: 'live-mic', label: 'HW' },
                { id: 'desktop-audio', label: 'PC' },
                { id: 'pink-noise', label: 'Pink' },
              ] as const
            ).map((src) => (
              <button
                key={src.id}
                type="button"
                disabled={locked}
                onClick={() => {
                  onChangeAudioSource(src.id);
                }}
                className={`px-2 py-0.5 rounded font-bold cursor-pointer disabled:opacity-40 ${
                  audioSource === src.id
                    ? 'bg-teal-600 text-white'
                    : 'text-slate-400 hover:text-white'
                }`}
              >
                {src.label}
              </button>
            ))}
          </div>

          <button
            type="button"
            onClick={onScanAudioDevices}
            className="flex items-center gap-1 px-2 py-1 rounded-lg border border-[#263344] bg-[#0E141E] hover:bg-slate-800 text-teal-300 font-bold cursor-pointer"
          >
            <RefreshCw className="w-3 h-3" />
            {inputDevices.length}
          </button>

          {anySolo && (
            <button
              type="button"
              disabled={locked}
              onClick={onClearSolos}
              className="px-2 py-1 rounded-lg bg-amber-500/20 border border-amber-400/60 text-amber-200 font-bold cursor-pointer"
            >
              CLR SOLO
            </button>
          )}

          <button
            type="button"
            onClick={onNextStage}
            className="flex items-center gap-1 px-2.5 py-1 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white font-bold cursor-pointer"
          >
            DSP RACK
            <ArrowRight className="w-3 h-3" />
          </button>
        </div>

        {/* Inactive Slots Bind Popover */}
        {showBindInactivePopover && inactiveChannels.length > 0 && (
          <div className="absolute left-6 top-full mt-1.5 z-40 w-80 rounded-xl border border-teal-500/40 bg-[#0E141E] p-3 shadow-2xl space-y-2 font-mono text-[10px]">
            <div className="flex items-center justify-between border-b border-slate-800 pb-1.5">
              <span className="font-bold text-teal-200 uppercase">
                Inactive Input Slots ({inactiveChannels.length})
              </span>
              <button
                type="button"
                onClick={() => setShowBindInactivePopover(false)}
                className="text-slate-400 hover:text-white cursor-pointer"
              >
                Close
              </button>
            </div>
            <div className="space-y-1.5 max-h-52 overflow-y-auto">
              {inactiveChannels.map((ic) => (
                <div
                  key={ic.id}
                  className="p-2 rounded-lg border border-slate-800 bg-[#080C12] flex items-center justify-between gap-2"
                >
                  <span className="text-slate-400 font-bold truncate">
                    IN {ic.index} · {ic.name}
                  </span>
                  <select
                    aria-label={`Bind hardware input for inactive channel ${ic.index}`}
                    value=""
                    disabled={locked || inputDevices.length === 0}
                    onChange={(e) => {
                      if (e.target.value) handleActivateInactiveChannel(ic, e.target.value);
                    }}
                    className="max-w-[140px] bg-[#05080D] border border-slate-700 rounded px-1.5 py-1 text-[9.5px] text-teal-200"
                  >
                    <option value="">
                      {inputDevices.length === 0 ? 'No HW inputs' : 'Bind HW port…'}
                    </option>
                    {inputDevices.map((d, i) => (
                      <option key={`${d.deviceId}-${i}`} value={d.deviceId}>
                        {d.label || `Input ${i + 1}`}
                      </option>
                    ))}
                  </select>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>

      {/* ========================================================================
          FIXED UNSCROLLABLE GUNMETAL CONSOLE DECK (3 CLEAN HARDWARE UNITS):
          [1. WIDE UNIFIED GUNMETAL INPUT CONDITIONING PANEL (496px) — ALL KNOBS, BUTTONS, METER & LONG EMERALD FADER]
          [2. MATCHING GUNMETAL MAIN SUM STRIP (106px)]
          [3. DEDICATED FX INSERTS PEDALBOARD BAY (flex-1)]
          ======================================================================== */}
      <div className="flex-1 min-h-0 flex gap-2.5 overflow-hidden">
        {/* 1. UNIFIED WIDER GUNMETAL INPUT CONDITIONING HARDWARE PANEL (FIXED, UNSCROLLABLE) */}
        <div className="w-[496px] shrink-0 h-full overflow-hidden rounded-2xl border border-[#2B3748] bg-gradient-to-b from-[#141A24] via-[#0F151E] to-[#0A0E15] shadow-[inset_0_1px_0_rgba(255,255,255,0.08),0_10px_28px_rgba(0,0,0,0.65)] p-2.5 flex flex-col gap-2">
          {/* Engraved Hardware Module Header ("INPUT CONDITIONING" + Selected CH + Port + DCA) */}
          <div className="shrink-0 flex flex-col gap-1.5 pb-2 border-b border-[#222E3E]">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 min-w-0">
                <span className="font-mono text-[10px] font-black uppercase tracking-[0.14em] text-slate-200 shrink-0">
                  INPUT CONDITIONING
                </span>
                <span className="h-3 w-px bg-[#283648] shrink-0" />
                <button
                  type="button"
                  disabled={locked}
                  onClick={cycleCategory}
                  title="Click to cycle icon (VOX / INST / MEDIA / LINE / AUX)"
                  className="flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#0A111A] border border-teal-500/40 text-teal-300 hover:border-teal-300 font-mono text-[9px] font-bold cursor-pointer shrink-0"
                >
                  <CatIcon className="w-3 h-3" />
                  <span>CH{activeChannel.index}</span>
                </button>
                {editingName && !locked ? (
                  <input
                    autoFocus
                    type="text"
                    value={activeChannel.name}
                    onChange={(e) => onUpdateChannel(activeChannel.id, { name: e.target.value })}
                    onBlur={() => setEditingName(false)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') setEditingName(false);
                    }}
                    aria-label="Edit Channel Name"
                    className="w-36 bg-[#070B11] border border-teal-400 rounded px-1.5 py-0.5 font-mono text-[10.5px] font-bold uppercase text-white focus:outline-none"
                  />
                ) : (
                  <button
                    type="button"
                    onClick={() => !locked && setEditingName(true)}
                    title="Click to rename channel"
                    className="font-mono text-[10.5px] font-bold text-teal-200 hover:text-white truncate cursor-pointer"
                  >
                    {activeChannel.name}
                  </button>
                )}
              </div>

              <div className="flex items-center gap-1 shrink-0">
                <button
                  type="button"
                  disabled={locked}
                  onClick={cycleDca}
                  className="px-1.5 py-0.5 rounded bg-[#0C131D] border border-[#2C3A4E] text-slate-300 hover:border-teal-400/60 hover:text-teal-200 font-mono text-[8.5px] font-bold cursor-pointer"
                  title={`Current DCA: ${activeChannel.dcaGroup} (click to cycle)`}
                >
                  {activeChannel.dcaGroup === 'None'
                    ? 'DCA: NONE'
                    : activeChannel.dcaGroup.replace('DCA ', 'D').split(' · ')[0]}
                </button>
                {channels.length > 1 && !locked && (
                  <button
                    type="button"
                    onClick={() => onRemoveChannel(activeChannel.id)}
                    title="Remove Channel"
                    className="p-1 rounded text-slate-500 hover:text-rose-400 cursor-pointer"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                )}
              </div>
            </div>

            {/* Embedded Physical Input Port Selector */}
            <select
              aria-label="Physical Hardware Input Port"
              disabled={locked}
              value={activeChannel.hardwareInputId ?? ''}
              onChange={(e) => {
                const devId = e.target.value;
                const dev = inputDevices.find((d) => d.deviceId === devId);
                const patch: Partial<InputChannel> = {
                  hardwareInputId: devId || undefined,
                  hardwareInputLabel: dev?.label || (devId ? devId : undefined),
                };
                onUpdateChannel(activeChannel.id, patch);
                if (devId && !engineRunning && onEnsureEngineStarted) {
                  const nextChannels = channels.map((c) =>
                    c.id === activeChannel.id ? { ...c, ...patch } : c
                  );
                  onEnsureEngineStarted(nextChannels);
                }
              }}
              className="w-full bg-[#090D14] border border-[#263445] rounded-md px-2 py-1 font-mono text-[9.5px] font-semibold text-teal-200 focus:outline-none focus:border-teal-400 cursor-pointer"
            >
              <option value="" className="bg-[#0C1119]">
                PORT: System Default Capture
              </option>
              {inputDevices.map((d, i) => (
                <option key={`${d.deviceId}-${i}`} value={d.deviceId} className="bg-[#0C1119]">
                  PORT: {d.label || `Audio Input ${i + 1}`}
                </option>
              ))}
            </select>
          </div>

          {/* UNIFIED BODY: LEFT = VERTICAL 3-COLUMN KNOBS + HARDWARE SWITCHES | RIGHT = ARC + ACTIVE + METER + EMERALD FADER */}
          <div className="flex-1 min-h-0 flex gap-2.5 overflow-hidden">
            {/* LEFT SECTION (flex-1): Hardware Switch Bank + 3 Vertical Knob Columns + Mix Bus Assign */}
            <div className="flex-1 min-w-0 h-full flex flex-col gap-2 overflow-hidden">
              {/* Top Machined Keycap Switch Bank (MIC/LINE/INST | 48V | -20 | Ø | SOLO) */}
              <div className="shrink-0 grid grid-cols-5 gap-1">
                <TactileSiliconeKey
                  label={mode.toUpperCase()}
                  active={true}
                  tone="sky"
                  compact
                  disabled={locked}
                  onClick={cycleInputMode}
                  title="Cycle MIC / LINE / INST input mode"
                />
                <TactileSiliconeKey
                  label="48V"
                  active={activeChannel.phantom48v}
                  tone="amber"
                  compact
                  disabled={locked || mode === 'inst'}
                  onClick={() =>
                    onUpdateChannel(activeChannel.id, { phantom48v: !activeChannel.phantom48v })
                  }
                  title="Phantom Power +48V"
                />
                <TactileSiliconeKey
                  label="-20"
                  active={activeChannel.padDb}
                  tone="amber"
                  compact
                  disabled={locked}
                  onClick={() => onUpdateChannel(activeChannel.id, { padDb: !activeChannel.padDb })}
                  title="-20 dB Input Pad"
                />
                <TactileSiliconeKey
                  label="Ø"
                  active={activeChannel.polarityInverted}
                  tone="violet"
                  compact
                  disabled={locked}
                  onClick={() =>
                    onUpdateChannel(activeChannel.id, {
                      polarityInverted: !activeChannel.polarityInverted,
                    })
                  }
                  title="Invert Phase / Polarity (180°)"
                />
                <TactileSiliconeKey
                  label="SOLO"
                  active={activeChannel.solo}
                  tone="emerald"
                  compact
                  disabled={locked}
                  onClick={() => onUpdateChannel(activeChannel.id, { solo: !activeChannel.solo })}
                  title="Solo Channel (PFL)"
                />
              </div>

              {/* 3 Full-Height Vertical Hardware Knob Columns */}
              <div className="flex-1 min-h-0 grid grid-cols-3 gap-1.5">
                {/* Col 1: INPUT (PREAMP -> HPF -> PAN) */}
                <div className="h-full rounded-xl border border-[#222F40] bg-gradient-to-b from-[#0E141D] to-[#090D14] shadow-[inset_0_2px_8px_rgba(0,0,0,0.6)] flex flex-col overflow-hidden">
                  <div className="shrink-0 py-1 px-1 text-center border-b border-[#1E2A3A] bg-[#131B26] font-mono text-[7.5px] font-black uppercase tracking-widest text-teal-300">
                    INPUT
                  </div>
                  <div className="flex-1 min-h-0 flex flex-col items-center justify-evenly px-1 py-1">
                    <RotaryKnob
                      label="PREAMP"
                      value={gainDb}
                      min={0}
                      max={60}
                      step={0.5}
                      defaultValue={24}
                      unit="dB"
                      size={44}
                      accent="emerald"
                      disabled={locked}
                      onChange={(next) => onUpdateChannel(activeChannel.id, { gainDb: next })}
                    />
                    <div className="w-10 h-px bg-[#1E2A3A]" />
                    <RotaryKnob
                      label="HPF"
                      value={Number.isFinite(activeChannel.hpfHz) ? activeChannel.hpfHz : 20}
                      min={20}
                      max={300}
                      step={5}
                      defaultValue={20}
                      size={44}
                      accent="amber"
                      disabled={locked}
                      formatValue={(v) => (v <= 21 ? 'OFF' : `${Math.round(v)} Hz`)}
                      onChange={(next) => onUpdateChannel(activeChannel.id, { hpfHz: next })}
                    />
                    <div className="w-10 h-px bg-[#1E2A3A]" />
                    <RotaryKnob
                      label="PAN"
                      value={pan}
                      min={-100}
                      max={100}
                      step={5}
                      defaultValue={0}
                      size={44}
                      accent="sky"
                      disabled={locked}
                      formatValue={(v) =>
                        Math.abs(v) < 3
                          ? 'C'
                          : v < 0
                            ? `L${Math.round(-v)}`
                            : `R${Math.round(v)}`
                      }
                      onChange={(next) => onUpdateChannel(activeChannel.id, { pan: next })}
                    />
                    <div className="w-10 h-px bg-[#1E2A3A]" />
                    <RotaryKnob
                      label="IN DELAY"
                      value={
                        typeof activeChannel.inputDelayMs === 'number' &&
                        Number.isFinite(activeChannel.inputDelayMs)
                          ? activeChannel.inputDelayMs
                          : 0
                      }
                      min={0}
                      max={250}
                      step={1}
                      defaultValue={0}
                      unit="ms"
                      size={44}
                      accent="amber"
                      disabled={locked}
                      formatValue={(v) => (v < 0.5 ? 'OFF' : `${Math.round(v)} ms`)}
                      onChange={(next) => onUpdateChannel(activeChannel.id, { inputDelayMs: next })}
                    />
                    <div className="font-mono text-[7px] leading-tight text-center">
                      <span className="text-slate-500">LIVE </span>
                      <span
                        className={
                          typeof chLatencyMs === 'number' && chLatencyMs > 20
                            ? 'text-amber-300 font-bold'
                            : 'text-teal-300'
                        }
                      >
                        {typeof chLatencyMs === 'number' && Number.isFinite(chLatencyMs)
                          ? `${chLatencyMs.toFixed(1)} ms`
                          : '—'}
                      </span>
                      <br />
                      <span className="text-slate-600">IN LATENCY</span>
                    </div>
                  </div>
                </div>

                {/* Col 2: TONE EQ (Top-down Pro Desk: HIGH -> MID -> LOW) */}
                <div className="h-full rounded-xl border border-[#223638] bg-gradient-to-b from-[#0D161C] to-[#080E13] shadow-[inset_0_2px_8px_rgba(0,0,0,0.6)] flex flex-col overflow-hidden">
                  <div className="shrink-0 py-1 px-1 text-center border-b border-[#1E3235] bg-[#101E24] font-mono text-[7.5px] font-black uppercase tracking-widest text-emerald-300">
                    TONE EQ
                  </div>
                  <div className="flex-1 min-h-0 flex flex-col items-center justify-evenly px-1 py-1">
                    <RotaryKnob
                      label="HIGH"
                      value={Number.isFinite(activeChannel.eqHighDb) ? activeChannel.eqHighDb : 0}
                      min={-12}
                      max={12}
                      step={0.5}
                      defaultValue={0}
                      unit="dB"
                      size={44}
                      accent="emerald"
                      disabled={locked}
                      onChange={(next) => onUpdateChannel(activeChannel.id, { eqHighDb: next })}
                    />
                    <div className="w-10 h-px bg-[#1A2F32]" />
                    <RotaryKnob
                      label="MID"
                      value={Number.isFinite(activeChannel.eqMidDb) ? activeChannel.eqMidDb : 0}
                      min={-12}
                      max={12}
                      step={0.5}
                      defaultValue={0}
                      unit="dB"
                      size={44}
                      accent="emerald"
                      disabled={locked}
                      onChange={(next) => onUpdateChannel(activeChannel.id, { eqMidDb: next })}
                    />
                    <div className="w-10 h-px bg-[#1A2F32]" />
                    <RotaryKnob
                      label="LOW"
                      value={Number.isFinite(activeChannel.eqLowDb) ? activeChannel.eqLowDb : 0}
                      min={-12}
                      max={12}
                      step={0.5}
                      defaultValue={0}
                      unit="dB"
                      size={44}
                      accent="emerald"
                      disabled={locked}
                      onChange={(next) => onUpdateChannel(activeChannel.id, { eqLowDb: next })}
                    />
                  </div>
                </div>

                {/* Col 3: DYNAMICS (GATE -> MID HZ aligned with MID -> COMP) */}
                <div className="h-full rounded-xl border border-[#2B2842] bg-gradient-to-b from-[#111322] to-[#090B14] shadow-[inset_0_2px_8px_rgba(0,0,0,0.6)] flex flex-col overflow-hidden">
                  <div className="shrink-0 py-1 px-1 text-center border-b border-[#26243D] bg-[#16182C] font-mono text-[7.5px] font-black uppercase tracking-widest text-violet-300">
                    DYNAMICS
                  </div>
                  <div className="flex-1 min-h-0 flex flex-col items-center justify-evenly px-1 py-1">
                    <RotaryKnob
                      label="GATE"
                      value={
                        Number.isFinite(activeChannel.gateThresholdDb)
                          ? activeChannel.gateThresholdDb
                          : -60
                      }
                      min={-80}
                      max={-10}
                      step={1}
                      defaultValue={-60}
                      unit="dB"
                      size={44}
                      accent="sky"
                      disabled={locked}
                      onChange={(next) =>
                        onUpdateChannel(activeChannel.id, { gateThresholdDb: next })
                      }
                    />
                    <div className="w-10 h-px bg-[#23223A]" />
                    <RotaryKnob
                      label="MID HZ"
                      value={
                        Number.isFinite(activeChannel.eqMidFreqHz)
                          ? activeChannel.eqMidFreqHz
                          : 1200
                      }
                      min={200}
                      max={6000}
                      step={50}
                      defaultValue={1200}
                      size={44}
                      accent="amber"
                      disabled={locked}
                      formatValue={(v) =>
                        v >= 1000 ? `${(v / 1000).toFixed(1)}k` : `${Math.round(v)}`
                      }
                      onChange={(next) => onUpdateChannel(activeChannel.id, { eqMidFreqHz: next })}
                    />
                    <div className="w-10 h-px bg-[#23223A]" />
                    <div className="flex flex-col items-center gap-0.5">
                      <RotaryKnob
                        label="COMP"
                        value={
                          Number.isFinite(activeChannel.compThresholdDb)
                            ? activeChannel.compThresholdDb
                            : -18
                        }
                        min={-48}
                        max={0}
                        step={1}
                        defaultValue={-18}
                        unit="dB"
                        size={40}
                        accent="fuchsia"
                        disabled={locked || !activeChannel.compEnabled}
                        onChange={(next) =>
                          onUpdateChannel(activeChannel.id, {
                            compEnabled: true,
                            compThresholdDb: next,
                          })
                        }
                      />
                      <button
                        type="button"
                        disabled={locked}
                        onClick={() =>
                          onUpdateChannel(activeChannel.id, {
                            compEnabled: !activeChannel.compEnabled,
                          })
                        }
                        title={
                          activeChannel.compEnabled
                            ? 'Channel strip RMS+Peak compressor active (with auto-makeup). Click to bypass.'
                            : 'Channel strip compressor bypassed (clean unity). Click to engage.'
                        }
                        className={`px-1.5 py-0.5 rounded font-mono text-[7.5px] font-black uppercase tracking-wider border cursor-pointer disabled:opacity-40 transition-colors ${
                          activeChannel.compEnabled
                            ? 'bg-fuchsia-600/35 border-fuchsia-400 text-fuchsia-100 shadow-[0_0_8px_rgba(232,121,249,0.35)]'
                            : 'bg-[#090C14] border-slate-700 text-slate-400 hover:border-slate-500'
                        }`}
                      >
                        {activeChannel.compEnabled ? 'COMP ON' : 'COMP OFF'}
                      </button>
                    </div>
                  </div>
                </div>
              </div>

              {/* Bottom Mix Bus Assign Keys (MAIN PA | STREAM | SUB) */}
              <div className="shrink-0 grid grid-cols-3 gap-1">
                <TactileSiliconeKey
                  label="MAIN PA"
                  active={activeChannel.mainPaAssign !== false}
                  tone="emerald"
                  compact
                  disabled={locked}
                  onClick={() =>
                    onUpdateChannel(activeChannel.id, {
                      mainPaAssign: activeChannel.mainPaAssign === false,
                    })
                  }
                  title="Assign channel to Main PA Bus"
                />
                <TactileSiliconeKey
                  label="STREAM"
                  active={activeChannel.streamAssign !== false}
                  tone="sky"
                  compact
                  disabled={locked}
                  onClick={() =>
                    onUpdateChannel(activeChannel.id, {
                      streamAssign: activeChannel.streamAssign === false,
                    })
                  }
                  title="Assign channel to Livestream / OBS Bus"
                />
                <TactileSiliconeKey
                  label="SUB"
                  active={Boolean(activeChannel.subAssign)}
                  tone="amber"
                  compact
                  disabled={locked}
                  onClick={() =>
                    onUpdateChannel(activeChannel.id, {
                      subAssign: !activeChannel.subAssign,
                    })
                  }
                  title="Assign channel to Subwoofer Send"
                />
              </div>
            </div>

            {/* RIGHT SECTION (176px): Iconic Brushed-Gunmetal Level Arc + ACTIVE/MUTED Key + Pre-Fader Meter + Tall Emerald-Lit Fader */}
            <div className="w-[176px] shrink-0 h-full border-l border-[#222E3E] pl-2.5 flex flex-col gap-1.5 overflow-hidden">
              {/* Signature Glowing Level Arc Gauge */}
              <div className="shrink-0 flex flex-col items-center justify-center rounded-xl border border-[#1E2A38] bg-[#0A0F17] py-1 px-2">
                <div className="relative w-[84px] h-[48px] flex items-center justify-center">
                  <svg viewBox="0 0 84 50" className="w-[84px] h-[48px] overflow-visible">
                    <path
                      d="M 22.34 43.77 A 24 24 0 1 1 61.66 43.77"
                      fill="none"
                      stroke="#1B2533"
                      strokeWidth="5"
                      strokeLinecap="round"
                    />
                    <path
                      d="M 22.34 43.77 A 24 24 0 1 1 61.66 43.77"
                      fill="none"
                      stroke={activeChannel.mute ? '#F59E0B' : '#22C55E'}
                      strokeWidth="5"
                      strokeLinecap="round"
                      strokeDasharray={arcTotalLen}
                      strokeDashoffset={arcDashOffset}
                      style={{
                        filter: `drop-shadow(0 0 6px ${activeChannel.mute ? 'rgba(245,158,11,0.6)' : 'rgba(34,197,94,0.75)'})`,
                        transition: 'stroke-dashoffset 80ms linear',
                      }}
                    />
                  </svg>
                  <div
                    className={`absolute top-[22px] font-mono text-[10.5px] font-black tabular-nums ${
                      activeChannel.mute ? 'text-amber-300' : 'text-emerald-400'
                    }`}
                    title={
                      activeChannel.mute
                        ? 'Pre-fader input level (channel MUTED to bus)'
                        : 'Live pre-fader input level'
                    }
                  >
                    {engineRunning
                      ? chRms <= -95
                        ? '-∞'
                        : `${chRms.toFixed(1)}`
                      : `${faderDb >= 0 ? '+' : ''}${faderDb.toFixed(1)}`}
                  </div>
                </div>
                <div className="font-mono text-[7.5px] font-bold uppercase tracking-widest text-slate-400">
                  {engineRunning ? 'PRE-FADER IN (dB)' : 'CHANNEL GAIN (dB)'}
                </div>
              </div>

              {/* Signature Bold Glowing Green ACTIVE / Crimson MUTED Key */}
              <button
                type="button"
                disabled={locked}
                onClick={() => onUpdateChannel(activeChannel.id, { mute: !activeChannel.mute })}
                title="Toggle channel Active / Muted"
                className={`shrink-0 h-8 rounded-lg border font-mono text-[11px] font-black uppercase tracking-[0.16em] transition-all cursor-pointer active:translate-y-px disabled:opacity-40 ${
                  activeChannel.mute
                    ? 'bg-gradient-to-b from-[#EF4444] to-[#B91C1C] border-rose-300/90 text-white shadow-[0_0_16px_rgba(239,68,68,0.55),inset_0_1px_0_rgba(255,255,255,0.3)]'
                    : 'bg-gradient-to-b from-[#22C55E] to-[#15803D] border-emerald-300/90 text-white shadow-[0_0_16px_rgba(34,197,94,0.55),inset_0_1px_0_rgba(255,255,255,0.38)]'
                }`}
              >
                {activeChannel.mute ? 'MUTED' : 'ACTIVE'}
              </button>

              {/* Full-Height Pre-Fader Meter + Tall Glowing Emerald Precision Fader */}
              <div className="flex-1 min-h-0 rounded-xl border border-[#1E2A38] bg-[#080C13] shadow-[inset_0_3px_10px_rgba(0,0,0,0.85)] px-2 py-2 flex gap-2 overflow-hidden">
                {/* Left: Crisp Pre-Fader LED Ladder + Neon Tube */}
                <div className="w-[46px] shrink-0 h-full flex flex-col items-center justify-between border-r border-[#182330] pr-1.5">
                  <div className="flex-1 min-h-0 w-full flex items-stretch justify-center gap-1.5 py-0.5">
                    <div className="relative h-full w-2 rounded-full bg-[#071912] border border-emerald-950 overflow-hidden">
                      <div
                        className="absolute bottom-0 left-0 right-0 rounded-full transition-all duration-75"
                        style={{
                          height: `${chMeterPct}%`,
                          background: activeChannel.mute
                            ? 'linear-gradient(to top, #b45309, #f59e0b)'
                            : chMeterPct > 88
                              ? 'linear-gradient(to top, #16a34a, #22c55e 65%, #facc15 85%, #ef4444)'
                              : 'linear-gradient(to top, #15803d, #22c55e)',
                          boxShadow:
                            chMeterPct > 2
                              ? activeChannel.mute
                                ? '0 0 6px rgba(245, 158, 11, 0.5)'
                                : '0 0 8px rgba(34, 197, 94, 0.7)'
                              : 'none',
                        }}
                      />
                    </div>
                    <div className="flex items-center">
                      <SegmentedLedMeter
                        levelDb={chRms}
                        peakDb={chPeak}
                        muted={!engineRunning}
                        height={215}
                        segments={22}
                      />
                    </div>
                  </div>
                </div>

                {/* Right: Iconic Tall Emerald-Lit Precision Fader (+10 down to -48) */}
                <div className="flex-1 h-full relative flex items-center justify-center">
                  {PRECISION_FADER_MARKS.map((m) => (
                    <div
                      key={m.label}
                      className="absolute left-0 right-0 flex items-center justify-between pointer-events-none"
                      style={{ bottom: `${m.pct}%`, transform: 'translateY(50%)' }}
                    >
                      <span
                        className={`font-mono text-[7.5px] font-bold w-5 text-right ${
                          m.label === '0' ? 'text-emerald-300' : 'text-slate-500'
                        }`}
                      >
                        {m.label}
                      </span>
                      <span
                        className={`h-px ${
                          m.label === '0' ? 'w-3 bg-emerald-400/80' : 'w-2 bg-slate-600/70'
                        }`}
                      />
                    </div>
                  ))}

                  {/* Milled Recessed Fader Slot with Glowing Emerald Fill Below Cap */}
                  <div className="relative h-[94%] w-2 rounded-full bg-[#04070C] border border-[#1E2B3B] shadow-[inset_0_2px_6px_rgba(0,0,0,0.95)] overflow-hidden">
                    <div
                      className="absolute bottom-0 left-0 right-0 rounded-full transition-all duration-75"
                      style={{
                        height: `${faderPct}%`,
                        background: activeChannel.mute
                          ? 'linear-gradient(to top, #475569, #64748b)'
                          : 'linear-gradient(to top, #15803d, #22c55e, #4ade80)',
                        boxShadow: activeChannel.mute ? 'none' : '0 0 10px rgba(34,197,94,0.8)',
                      }}
                    />
                  </div>

                  {/* Machined Dark 3D Fader Cap with Glowing Emerald Center Line (Matches Reference!) */}
                  <div
                    className="w-10 h-5 rounded-sm border border-[#475569] bg-gradient-to-b from-[#334155] via-[#1E293B] to-[#0F172A] shadow-[0_4px_12px_rgba(0,0,0,0.9),inset_0_1px_0_rgba(255,255,255,0.28)] flex items-center justify-center pointer-events-none"
                    style={{ position: 'absolute', bottom: `calc(${faderPct}% - 10px)` }}
                  >
                    <div
                      className={`w-7 h-[2.5px] rounded-full ${
                        activeChannel.mute
                          ? 'bg-rose-400 shadow-[0_0_5px_rgba(248,113,113,0.9)]'
                          : 'bg-[#4ADE80] shadow-[0_0_6px_rgba(74,222,128,0.95)]'
                      }`}
                    />
                  </div>

                  <input
                    type="range"
                    aria-label={`Channel ${activeChannel.index} precision fader`}
                    min={-48}
                    max={10}
                    step={0.25}
                    disabled={locked}
                    value={faderDb}
                    onChange={(e) =>
                      onUpdateChannel(activeChannel.id, { faderDb: Number(e.target.value) })
                    }
                    className="absolute inset-0 w-full h-full opacity-0 cursor-ns-resize"
                    style={{ writingMode: 'vertical-lr', direction: 'rtl' }}
                  />
                </div>
              </div>

              {/* Bottom Recessed Dark LCD Fader Readout */}
              <div className="shrink-0 rounded-lg border border-[#243242] bg-[#080D14] py-1 px-2 text-center shadow-[inset_0_2px_6px_rgba(0,0,0,0.8)]">
                <span
                  className={`font-mono text-xs font-black tracking-wider tabular-nums ${
                    activeChannel.mute ? 'text-rose-400' : 'text-emerald-300'
                  }`}
                >
                  {activeChannel.mute ? 'MUTED' : `${faderDb > 0 ? '+' : ''}${faderDb.toFixed(1)} dB`}
                </span>
              </div>
            </div>
          </div>
        </div>

        {/* 2. MATCHING SLIM FIXED BRUSHED-GUNMETAL MASTER BUS SUM STRIP (UNSCROLLABLE) */}
        <div className="w-[106px] shrink-0 h-full overflow-hidden rounded-2xl border border-[#2B3748] bg-gradient-to-b from-[#141A24] via-[#0F151E] to-[#0A0E15] shadow-[inset_0_1px_0_rgba(255,255,255,0.08),0_10px_24px_rgba(0,0,0,0.6)] p-2 flex flex-col justify-between gap-1.5">
          <div className="shrink-0 rounded-xl border border-[#253344] bg-[#0D131C] py-1.5 px-1 text-center">
            <div className="font-mono text-[10.5px] font-black tracking-wider text-slate-100">MAIN</div>
            <div className="font-mono text-[8px] font-bold text-teal-300 flex items-center justify-center gap-0.5">
              <Volume2 className="w-2.5 h-2.5" />
              SUM
            </div>
          </div>

          <div className="flex-1 min-h-0 rounded-xl border border-[#1E2A38] bg-[#080C13] shadow-[inset_0_3px_10px_rgba(0,0,0,0.85)] p-1.5 flex flex-col items-center justify-between gap-1.5 overflow-hidden">
            <div className="font-mono text-xs font-black tabular-nums text-emerald-300">
              {engineRunning ? Math.round(Math.max(postL, postR)) : '—'}
              <span className="text-[7.5px] text-slate-400">dB</span>
            </div>

            <div className="flex-1 min-h-0 flex items-stretch justify-center gap-2 py-1">
              <div className="relative h-full w-2 rounded-full bg-[#071912] border border-emerald-950 overflow-hidden">
                <div
                  className="absolute bottom-0 left-0 right-0 rounded-full transition-all duration-75"
                  style={{
                    height: `${masterMeterPct}%`,
                    background: 'linear-gradient(to top, #15803d, #22c55e, #4ade80)',
                    boxShadow: masterMeterPct > 2 ? '0 0 8px rgba(34,197,94,0.75)' : 'none',
                  }}
                />
              </div>
              <div className="flex items-center gap-1">
                <SegmentedLedMeter
                  levelDb={engineRunning ? postL : -96}
                  peakDb={engineRunning ? postPeakL : -96}
                  muted={!engineRunning}
                  height={195}
                  segments={20}
                />
                <SegmentedLedMeter
                  levelDb={engineRunning ? postR : -96}
                  peakDb={engineRunning ? postPeakR : -96}
                  muted={!engineRunning}
                  height={195}
                  segments={20}
                />
              </div>
            </div>

            <div className="font-mono text-[7.5px] font-bold tracking-wider">
              <span className={telemetry.clippingEvents > 0 ? 'text-rose-400' : 'text-emerald-400'}>
                {telemetry.clippingEvents > 0 ? `${telemetry.clippingEvents} CLIP` : 'CLIP FREE'}
              </span>
            </div>
          </div>

          <div className="shrink-0 rounded-lg border border-[#243242] bg-[#080D14] py-1 px-1 text-center shadow-[inset_0_2px_6px_rgba(0,0,0,0.8)]">
            <div className="font-mono text-[11px] font-black text-emerald-300 tabular-nums">
              {engineRunning ? `${postL.toFixed(1)}` : 'STBY'}
            </div>
            <div
              className="font-mono text-[6.5px] font-bold text-slate-400 truncate"
              title={`Master PA Speaker Output: ${activeOutputLabel}`}
            >
              {activeOutputLabel}
            </div>
          </div>

          {onToggleMonitor && (
            <button
              type="button"
              onClick={onToggleMonitor}
              title={`Toggle Master PA Speaker Output (${activeOutputLabel})`}
              className={`shrink-0 h-7 rounded-md border font-mono text-[8.5px] font-black tracking-wider cursor-pointer transition-all ${
                monitorAudible && engineRunning
                  ? 'bg-gradient-to-b from-[#22C55E] to-[#15803D] border-emerald-300/90 text-slate-950 shadow-[0_0_10px_rgba(34,197,94,0.5)]'
                  : 'bg-gradient-to-b from-[#991B1B] to-[#7F1D1D] border-rose-400/70 text-red-100'
              }`}
            >
              {monitorAudible ? 'PA ON' : 'PA OFF'}
            </button>
          )}
        </div>

        {/* 3. DEDICATED NON-INTERFERING GUNMETAL FX INSERTS PEDALBOARD BAY (flex-1) */}
        <div className="flex-1 min-w-0 h-full rounded-2xl border border-[#2B3748] bg-gradient-to-b from-[#121721] to-[#0A0E15] shadow-[inset_0_1px_0_rgba(255,255,255,0.06)] flex flex-col overflow-hidden">
          <div className="shrink-0 flex items-center justify-between px-3.5 py-2 border-b border-[#202B3A] bg-[#101620] font-mono">
            <div className="flex items-center gap-2">
              <Guitar className="w-4 h-4 text-teal-400" />
              <div>
                <div className="text-[10px] font-black uppercase tracking-wider text-slate-100">
                  FX INSERTS BAY · IN {activeChannel.index} ({activeChannel.name})
                </div>
                <div className="text-[8.5px] text-slate-400">
                  Dedicated per-input pedalboard insert — isolated from Input Conditioning panel
                </div>
              </div>
            </div>
            <span
              className={`px-2 py-0.5 rounded text-[9px] font-bold border ${
                engagedFxCount > 0
                  ? 'bg-teal-600/25 border-teal-400 text-teal-200'
                  : 'bg-[#090D14] border-[#253345] text-slate-400'
              }`}
            >
              {engagedFxCount} ACTIVE
            </span>
          </div>

          <div className="flex-1 min-h-0 overflow-y-auto p-2.5">
            <ChannelFxRackPanel
              channel={activeChannel}
              engineRunning={engineRunning}
              onUpdateChannelFx={onUpdateChannelFx}
            />
          </div>
        </div>
      </div>
    </div>
  );
};
