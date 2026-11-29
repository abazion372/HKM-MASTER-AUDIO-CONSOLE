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
  { label: '-3', pct: 74 },
  { label: '-6', pct: 67 },
  { label: '-12', pct: 55 },
  { label: '-18', pct: 44 },
  { label: '-24', pct: 33 },
  { label: '-36', pct: 18 },
  { label: '-∞', pct: 4 },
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
      'bg-gradient-to-b from-[#6C809C] to-[#4A5C75] border-[#9BB0CC] text-white shadow-[0_0_10px_rgba(148,163,184,0.45),inset_0_1px_0_rgba(255,255,255,0.35)]',
    amber:
      'bg-gradient-to-b from-[#E8943A] to-[#B86318] border-[#FFCA80] text-slate-950 shadow-[0_0_12px_rgba(245,158,11,0.55),inset_0_1px_0_rgba(255,255,255,0.45)]',
    violet:
      'bg-gradient-to-b from-[#9B4CE8] to-[#6B21A8] border-[#D8B4FE] text-white shadow-[0_0_12px_rgba(168,85,247,0.55),inset_0_1px_0_rgba(255,255,255,0.35)]',
    red:
      'bg-gradient-to-b from-[#EF4444] to-[#B91C1C] border-[#FCA5A5] text-white shadow-[0_0_12px_rgba(239,68,68,0.6),inset_0_1px_0_rgba(255,255,255,0.35)]',
    emerald:
      'bg-gradient-to-b from-[#22C55E] to-[#15803D] border-[#86EFAC] text-slate-950 shadow-[0_0_12px_rgba(34,197,94,0.55),inset_0_1px_0_rgba(255,255,255,0.4)]',
    sky:
      'bg-gradient-to-b from-[#38BDF8] to-[#0284C7] border-[#BAE6FD] text-slate-950 shadow-[0_0_12px_rgba(56,189,248,0.55),inset_0_1px_0_rgba(255,255,255,0.4)]',
  };

  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      title={title}
      className={`${compact ? 'h-6 text-[8.5px]' : 'h-7 text-[9.5px]'} rounded-md border font-mono font-black tracking-wider flex items-center justify-center transition-all cursor-pointer active:translate-y-px disabled:opacity-35 ${
        active
          ? activeStyles[tone]
          : 'bg-gradient-to-b from-[#3B4B62] to-[#233042] border-[#4E627D]/70 text-slate-200 hover:border-sky-400/60 shadow-[inset_0_1px_0_rgba(255,255,255,0.18),0_2px_4px_rgba(0,0,0,0.45)]'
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
  activeOutputLabel = 'System Speakers',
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

  // Smooth ~16Hz live hardware meter polling (reads pre-fader input strips + master bus directly)
  useEffect(() => {
    if (!engineRunning) return;
    let active = true;
    const id = window.setInterval(() => {
      if (!active || document.hidden) return;
      setFastMeters(liveAudioEngine.sampleFastLevels());
    }, 60);
    return () => {
      active = false;
      window.clearInterval(id);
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

  return (
    <div className="h-full flex flex-col gap-2 p-2.5 bg-[#050911] overflow-hidden">
      {/* TOP BAR: Compact Stage Header + Active Input Channel Tabs Combined Cleanly */}
      <div className="shrink-0 relative flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 rounded-xl border border-[#1B355B] bg-[#071122]">
        <div className="flex flex-wrap items-center gap-1.5 flex-1 min-w-0">
          <div className="flex items-center gap-1.5 pr-2 border-r border-slate-800">
            <Sliders className="w-3.5 h-3.5 text-sky-400" />
            <span className="font-mono text-[10px] font-black uppercase tracking-wider text-sky-300">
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
                    ? 'border-[#3898FF] bg-gradient-to-b from-[#174280] to-[#0D2852] text-white shadow-[0_0_14px_rgba(56,152,255,0.45)]'
                    : 'border-[#1E3454] bg-[#0B172B] text-slate-300 hover:border-sky-400/60 hover:text-white'
                }`}
              >
                <span
                  className={`w-2 h-2 rounded-full ${
                    ch.mute
                      ? 'bg-rose-500'
                      : hasSignal
                        ? 'bg-[#39FF14] shadow-[0_0_8px_#39FF14]'
                        : 'bg-emerald-500/70'
                  }`}
                />
                <span className="text-sky-300 text-[9.5px]">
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
              className="px-2 py-1 rounded-lg border border-slate-800 bg-[#050A14] text-slate-500 hover:text-slate-300 hover:border-slate-600 font-mono text-[9.5px] cursor-pointer"
              title="Inactive input slots have no connected hardware input. Click to bind an available hardware port."
            >
              {inactiveChannels.length} Inactive
            </button>
          )}
          {!locked && (
            <button
              type="button"
              onClick={() => onAddChannel(`Input ${channels.length + 1}`, 'Vocal Mic')}
              className="flex items-center gap-0.5 px-2 py-1 rounded-lg bg-sky-600/20 hover:bg-sky-600 border border-sky-500/40 text-sky-200 hover:text-white font-mono text-[9.5px] font-bold cursor-pointer"
            >
              <Plus className="w-3 h-3" />
              ADD
            </button>
          )}
        </div>

        {/* Right Controls: Engine Start/Live, Capture Mode, Scan, Clear Solos, Stage 2 Next */}
        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[9.5px] shrink-0">
          {onToggleEngine && (
            <button
              type="button"
              onClick={onToggleEngine}
              className={`flex items-center gap-1 px-2.5 py-1 rounded-lg border font-black cursor-pointer transition-all ${
                engineRunning
                  ? 'bg-emerald-600/25 border-emerald-400 text-emerald-200 shadow-[0_0_10px_rgba(16,185,129,0.35)]'
                  : 'bg-amber-500 border-amber-300 text-slate-950 animate-pulse'
              }`}
              title={engineRunning ? 'Audio Engine Live — click to stop' : 'Click to start audio capture on all active inputs'}
            >
              <Power className="w-3 h-3" />
              {engineRunning ? 'LIVE' : 'START AUDIO'}
            </button>
          )}
          <div className="flex items-center rounded-lg border border-slate-700 bg-[#050910] p-0.5">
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
                    ? 'bg-sky-600 text-white'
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
            className="flex items-center gap-1 px-2 py-1 rounded-lg border border-slate-700 bg-[#0C1524] hover:bg-slate-800 text-cyan-300 font-bold cursor-pointer"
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
            Stage 2: DSP
            <ArrowRight className="w-3 h-3" />
          </button>
        </div>

        {/* Inactive Slots Bind Popover */}
        {showBindInactivePopover && inactiveChannels.length > 0 && (
          <div className="absolute left-6 top-full mt-1.5 z-40 w-80 rounded-xl border border-sky-500/40 bg-[#0A1528] p-3 shadow-2xl space-y-2 font-mono text-[10px]">
            <div className="flex items-center justify-between border-b border-slate-800 pb-1.5">
              <span className="font-bold text-sky-200 uppercase">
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
                  className="p-2 rounded-lg border border-slate-800 bg-[#060D1A] flex items-center justify-between gap-2"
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
                    className="max-w-[140px] bg-[#040810] border border-slate-700 rounded px-1.5 py-1 text-[9.5px] text-sky-200"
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
          FIXED UNSCROLLABLE CONSOLE DECK (4 CLEAN NON-INTERFERING HARDWARE UNITS):
          [1. SLIM LONG-FADER INPUT STRIP (216px)]
          [2. SLIM MASTER STRIP (100px)]
          [3. CHANNEL STRIP KNOBS & DYNAMICS RACK (246px)]
          [4. DEDICATED FX INSERTS PEDALBOARD BAY (flex-1)]
          ======================================================================== */}
      <div className="flex-1 min-h-0 flex gap-2.5 overflow-hidden">
        {/* 1. SLIM, FIXED, UNSCROLLABLE COBALT-BLUE HARDWARE INPUT STRIP (TRUE REAL-CONSOLE PROPORTIONS) */}
        <div className="w-[216px] shrink-0 h-full overflow-hidden rounded-2xl border-2 border-[#2D8CFF]/85 bg-gradient-to-b from-[#0E2D5E] via-[#091E40] to-[#061328] shadow-[0_0_24px_rgba(37,99,235,0.32),inset_0_1px_0_rgba(147,197,253,0.45)] p-2 flex flex-col gap-1.5">
          {/* Top Illuminated Cap ("1 VOX" + Icon + Channel Name) */}
          <div className="shrink-0 rounded-xl border border-[#3B82F6]/45 bg-gradient-to-b from-[#133A73] to-[#0B2347] px-2 py-1.5 flex flex-col items-center gap-1 shadow-[inset_0_1px_0_rgba(191,219,254,0.3)] relative">
            {channels.length > 1 && !locked && (
              <button
                type="button"
                onClick={() => onRemoveChannel(activeChannel.id)}
                title="Remove Channel"
                className="absolute right-1.5 top-1.5 p-1 rounded text-slate-400 hover:text-rose-400 cursor-pointer"
              >
                <Trash2 className="w-3 h-3" />
              </button>
            )}
            <button
              type="button"
              disabled={locked}
              onClick={cycleCategory}
              title="Click to cycle icon (VOX / INST / MEDIA / LINE / AUX)"
              className="flex items-center gap-1.5 px-2.5 py-0.5 rounded-md bg-[#091E40] border border-[#4EA1FF]/55 cursor-pointer hover:border-sky-300"
            >
              <span className="font-mono text-xs font-black text-white">{activeChannel.index}</span>
              <CatIcon className="w-3.5 h-3.5 text-sky-300" />
              <span className="font-mono text-[9px] font-bold tracking-widest text-sky-300">
                {CATEGORY_META[cat].short}
              </span>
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
                className="w-full text-center bg-[#040D1C] border border-sky-400 rounded px-1 py-0.5 font-mono text-[11px] font-black uppercase text-white focus:outline-none"
              />
            ) : (
              <button
                type="button"
                onClick={() => !locked && setEditingName(true)}
                title="Click to rename channel"
                className="w-full font-mono text-[11px] font-black uppercase tracking-wide text-white hover:text-sky-200 truncate text-center cursor-pointer"
              >
                {activeChannel.name}
              </button>
            )}
          </div>

          {/* Backlit Silicone Hardware Keys (Exact Illuminated Hardware Strip Keys!) */}
          <div className="shrink-0 grid grid-cols-3 gap-1">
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
              label="+48V"
              active={activeChannel.phantom48v}
              tone="amber"
              compact
              disabled={locked || mode === 'inst'}
              onClick={() =>
                onUpdateChannel(activeChannel.id, { phantom48v: !activeChannel.phantom48v })
              }
            />
            <TactileSiliconeKey
              label="PAD"
              active={activeChannel.padDb}
              tone="violet"
              compact
              disabled={locked}
              onClick={() => onUpdateChannel(activeChannel.id, { padDb: !activeChannel.padDb })}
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
              title="Invert Polarity"
            />
            <TactileSiliconeKey
              label="SOLO"
              active={activeChannel.solo}
              tone="emerald"
              compact
              disabled={locked}
              onClick={() => onUpdateChannel(activeChannel.id, { solo: !activeChannel.solo })}
            />
            <TactileSiliconeKey
              label="MUTE"
              active={activeChannel.mute}
              tone="red"
              compact
              disabled={locked}
              onClick={() => onUpdateChannel(activeChannel.id, { mute: !activeChannel.mute })}
            />
          </div>

          {/* Dual Pan Indicator Pill Bar (Direct Visual Echo of Reference Strip!) */}
          <div className="shrink-0 rounded-lg border border-[#1A437A]/80 bg-[#040E1D] px-2 py-1 flex items-center justify-between font-mono text-[8.5px]">
            <span className="text-sky-300/80 font-bold">
              PAN{' '}
              {Math.abs(pan) < 3
                ? 'C'
                : pan < 0
                  ? `L${Math.round(-pan)}`
                  : `R${Math.round(pan)}`}
            </span>
            <div className="flex items-center gap-1">
              <span
                className={`w-4 h-1.5 rounded-full ${
                  pan <= 15 ? 'bg-[#22c55e] shadow-[0_0_6px_#22c55e]' : 'bg-emerald-950'
                }`}
              />
              <span
                className={`w-4 h-1.5 rounded-full ${
                  pan >= -15 ? 'bg-[#22c55e] shadow-[0_0_6px_#22c55e]' : 'bg-emerald-950'
                }`}
              />
            </div>
          </div>

          {/* HERO FULL-HEIGHT PRECISION LONG-THROW FADER + PARALLEL NEON-GREEN METER WELL */}
          <div className="flex-1 min-h-0 rounded-xl border border-[#1A437A] bg-[#030C18] shadow-[inset_0_3px_10px_rgba(0,0,0,0.85)] px-2 py-2 flex gap-2 overflow-hidden">
            {/* Left Half: Recessed Neon-Green Tube Meter + Segmented LED Ladder (Pre-Fader Live Input!) */}
            <div className="w-[62px] shrink-0 h-full flex flex-col items-center justify-between gap-1 border-r border-[#122C50] pr-1.5">
              <div
                className={`font-mono text-xs font-black tabular-nums leading-none ${
                  activeChannel.mute ? 'text-amber-300' : 'text-white'
                }`}
                title={
                  activeChannel.mute
                    ? 'Live pre-fader input level (channel is currently MUTED to Master Bus)'
                    : 'Live pre-fader input level'
                }
              >
                {engineRunning ? (chRms <= -95 ? '-∞' : Math.round(chRms)) : 'OFF'}
                {engineRunning && chRms > -95 && <span className="text-[7.5px] text-slate-400">dB</span>}
              </div>

              <div className="flex-1 min-h-0 w-full flex items-stretch justify-center gap-2 py-1">
                {/* Glowing Solid Neon-Green Tube Bar (amber-tinted when muted so pre-fader input stays visible) */}
                <div className="relative h-full w-3.5 rounded-full bg-[#061C12] border border-emerald-900/80 overflow-hidden shadow-[inset_0_2px_6px_rgba(0,0,0,0.9)]">
                  <div
                    className="absolute bottom-0 left-0 right-0 rounded-full transition-all duration-75"
                    style={{
                      height: `${chMeterPct}%`,
                      background: activeChannel.mute
                        ? 'linear-gradient(to top, #b45309, #f59e0b)'
                        : chMeterPct > 88
                          ? 'linear-gradient(to top, #22c55e, #4ade80 65%, #facc15 85%, #ef4444)'
                          : 'linear-gradient(to top, #16a34a, #39ff14)',
                      boxShadow:
                        chMeterPct > 2
                          ? activeChannel.mute
                            ? '0 0 8px rgba(245, 158, 11, 0.55)'
                            : '0 0 12px rgba(57, 255, 20, 0.75)'
                          : 'none',
                    }}
                  />
                </div>
                {/* Parallel Segmented LED Ladder */}
                <div className="flex items-center">
                  <SegmentedLedMeter
                    levelDb={chRms}
                    peakDb={chPeak}
                    muted={!engineRunning}
                    height={210}
                    segments={22}
                  />
                </div>
              </div>
            </div>

            {/* Right Half: EXTRA-LONG HIGH-PRECISION CALIBRATED VERTICAL FADER */}
            <div className="flex-1 h-full relative flex items-center justify-center">
              {PRECISION_FADER_MARKS.map((m) => (
                <div
                  key={m.label}
                  className="absolute left-0 right-0 flex items-center justify-between pointer-events-none"
                  style={{ bottom: `${m.pct}%`, transform: 'translateY(50%)' }}
                >
                  <div className="flex items-center gap-1">
                    <span
                      className={`font-mono text-[8px] font-bold w-5 text-right ${
                        m.label === '0' ? 'text-sky-300' : 'text-slate-400'
                      }`}
                    >
                      {m.label}
                    </span>
                    <span
                      className={`h-px ${
                        m.label === '0' ? 'w-3 bg-sky-400' : 'w-2 bg-slate-500/70'
                      }`}
                    />
                  </div>
                  <span
                    className={`h-px ${
                      m.label === '0' ? 'w-3.5 bg-sky-400' : 'w-2.5 bg-slate-500/70'
                    }`}
                  />
                </div>
              ))}

              {/* Long Recessed Fader Slot */}
              <div className="h-[94%] w-2.5 rounded-full bg-[#010409] border border-slate-700/80 shadow-[inset_0_2px_8px_rgba(0,0,0,0.95)]" />

              {/* Sculpted 3D Hardware Fader Cap */}
              <div
                className="w-10 h-6 rounded-sm border border-sky-200/70 bg-gradient-to-b from-[#6C84A3] via-[#3E526E] to-[#1D2A3D] shadow-[0_4px_12px_rgba(0,0,0,0.85),inset_0_1px_0_rgba(255,255,255,0.45)] flex items-center justify-center pointer-events-none"
                style={{ position: 'absolute', bottom: `calc(${faderPct}% - 12px)` }}
              >
                <div className="w-7 h-0.5 bg-sky-200 rounded-full shadow-[0_0_5px_rgba(186,230,253,0.95)]" />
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

          {/* Bottom Recessed Sage-LCD Readout Chip (Exact Reference Strip Footer) */}
          <div className="shrink-0 rounded-lg border border-[#5B7D7D]/80 bg-gradient-to-b from-[#6B8C8C] to-[#4E6C6C] py-1 px-2 text-center shadow-[inset_0_2px_4px_rgba(0,0,0,0.45)]">
            <span className="font-mono text-sm font-black tracking-wider tabular-nums text-[#081717]">
              {activeChannel.mute ? 'MUTED' : `${faderDb > 0 ? '+' : ''}${faderDb.toFixed(1)} dB`}
            </span>
          </div>
        </div>

        {/* 2. MATCHING SLIM FIXED COBALT-BLUE MASTER BUS SUM STRIP (UNSCROLLABLE) */}
        <div className="w-[100px] shrink-0 h-full overflow-hidden rounded-2xl border-2 border-[#2D8CFF]/60 bg-gradient-to-b from-[#0C2650] via-[#081A38] to-[#051022] shadow-[0_0_18px_rgba(37,99,235,0.2),inset_0_1px_0_rgba(147,197,253,0.35)] p-2 flex flex-col justify-between gap-1.5">
          <div className="shrink-0 rounded-xl border border-[#3B82F6]/45 bg-[#0C2752] py-1.5 px-1 text-center">
            <div className="font-mono text-[11px] font-black text-white">MAIN</div>
            <div className="font-mono text-[8px] font-bold text-sky-300 flex items-center justify-center gap-0.5">
              <Volume2 className="w-2.5 h-2.5" />
              SUM
            </div>
          </div>

          <div className="flex-1 min-h-0 rounded-xl border border-[#1A437A] bg-[#030C18] shadow-[inset_0_3px_10px_rgba(0,0,0,0.85)] p-1.5 flex flex-col items-center justify-between gap-1.5 overflow-hidden">
            <div className="font-mono text-xs font-black tabular-nums text-white">
              {engineRunning ? Math.round(Math.max(postL, postR)) : '—'}
              <span className="text-[7.5px] text-slate-400">dB</span>
            </div>

            <div className="flex-1 min-h-0 flex items-stretch justify-center gap-2 py-1">
              <div className="relative h-full w-2.5 rounded-full bg-[#061C12] border border-emerald-900/80 overflow-hidden">
                <div
                  className="absolute bottom-0 left-0 right-0 rounded-full transition-all duration-75"
                  style={{
                    height: `${masterMeterPct}%`,
                    background: 'linear-gradient(to top, #16a34a, #39ff14)',
                    boxShadow: masterMeterPct > 2 ? '0 0 10px rgba(57,255,20,0.75)' : 'none',
                  }}
                />
              </div>
              <div className="flex items-center gap-1">
                <SegmentedLedMeter
                  levelDb={engineRunning ? postL : -96}
                  peakDb={engineRunning ? postPeakL : -96}
                  muted={!engineRunning}
                  height={190}
                  segments={20}
                />
                <SegmentedLedMeter
                  levelDb={engineRunning ? postR : -96}
                  peakDb={engineRunning ? postPeakR : -96}
                  muted={!engineRunning}
                  height={190}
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

          <div className="shrink-0 rounded-lg border border-[#5B7D7D]/80 bg-gradient-to-b from-[#6B8C8C] to-[#4E6C6C] py-1 px-1 text-center shadow-[inset_0_2px_4px_rgba(0,0,0,0.45)]">
            <div className="font-mono text-[11px] font-black text-[#081717] tabular-nums">
              {engineRunning ? `${postL.toFixed(1)}` : 'STBY'}
            </div>
            <div
              className="font-mono text-[6.5px] font-bold text-[#0F2A2A] truncate"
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
                  ? 'bg-gradient-to-b from-[#22C55E] to-[#15803D] border-[#86EFAC] text-slate-950 shadow-[0_0_10px_rgba(34,197,94,0.5)]'
                  : 'bg-gradient-to-b from-[#991B1B] to-[#7F1D1D] border-[#FCA5A5]/70 text-red-100'
              }`}
            >
              {monitorAudible ? 'PA ON' : 'PA OFF'}
            </button>
          )}
        </div>

        {/* 3. FIXED UNSCROLLABLE VERTICAL 3-COLUMN CHANNEL KNOBS & PORT RACK (264px) */}
        <div className="w-[264px] shrink-0 h-full overflow-hidden rounded-2xl border border-[#1E3B68] bg-gradient-to-b from-[#0A1A36] to-[#061022] p-2.5 flex flex-col gap-2">
          {/* Embedded Hardware Port & DCA Header */}
          <div className="shrink-0 space-y-1.5 border-b border-[#183158] pb-2">
            <div className="flex items-center justify-between font-mono text-[8.5px] font-black uppercase tracking-widest text-sky-300">
              <span>IN {activeChannel.index} · KNOBS &amp; PORT</span>
              <button
                type="button"
                disabled={locked}
                onClick={cycleDca}
                className="px-1.5 py-0.5 rounded bg-[#0D2347] border border-sky-500/40 text-sky-200 hover:border-sky-300 cursor-pointer"
                title={`Current DCA: ${activeChannel.dcaGroup} (click to cycle)`}
              >
                {activeChannel.dcaGroup === 'None'
                  ? 'DCA: NONE'
                  : activeChannel.dcaGroup.replace('DCA ', 'D').split(' · ')[0]}
              </button>
            </div>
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
              className="w-full bg-[#040D1C] border border-sky-500/35 rounded-md px-2 py-1 font-mono text-[9.5px] font-bold text-sky-200 focus:outline-none focus:border-sky-300 cursor-pointer"
            >
              <option value="" className="bg-[#071224]">
                PORT: System Default Capture
              </option>
              {inputDevices.map((d, i) => (
                <option key={`${d.deviceId}-${i}`} value={d.deviceId} className="bg-[#071224]">
                  PORT: {d.label || `Audio Input ${i + 1}`}
                </option>
              ))}
            </select>
          </div>

          {/* 3 Full-Height Vertical Hardware Knob Columns (Real Console Strip Ergonomics) */}
          <div className="flex-1 min-h-0 grid grid-cols-3 gap-1.5">
            {/* Vertical Column 1: INPUT (PREAMP -> HPF -> PAN) */}
            <div className="h-full rounded-xl border border-[#193A69] bg-gradient-to-b from-[#061327] to-[#040B17] shadow-[inset_0_2px_8px_rgba(0,0,0,0.65)] flex flex-col overflow-hidden">
              <div className="shrink-0 py-1 px-1 text-center border-b border-[#16345E] bg-[#091D3A] font-mono text-[7.5px] font-black uppercase tracking-widest text-sky-300">
                INPUT
              </div>
              <div className="flex-1 min-h-0 flex flex-col items-center justify-evenly px-1 py-1.5">
                <RotaryKnob
                  label="PREAMP"
                  value={gainDb}
                  min={0}
                  max={60}
                  step={0.5}
                  defaultValue={20}
                  unit="dB"
                  size={46}
                  accent="sky"
                  disabled={locked}
                  onChange={(next) => onUpdateChannel(activeChannel.id, { gainDb: next })}
                />
                <div className="w-10 h-px bg-[#142C4F]" />
                <RotaryKnob
                  label="HPF"
                  value={Number.isFinite(activeChannel.hpfHz) ? activeChannel.hpfHz : 80}
                  min={20}
                  max={300}
                  step={5}
                  defaultValue={80}
                  unit="Hz"
                  size={46}
                  accent="amber"
                  disabled={locked}
                  onChange={(next) => onUpdateChannel(activeChannel.id, { hpfHz: next })}
                />
                <div className="w-10 h-px bg-[#142C4F]" />
                <RotaryKnob
                  label="PAN"
                  value={pan}
                  min={-100}
                  max={100}
                  step={5}
                  defaultValue={0}
                  size={46}
                  accent="emerald"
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
              </div>
            </div>

            {/* Vertical Column 2: TONE EQ (Pro Console Top-Down: HIGH -> MID -> LOW) */}
            <div className="h-full rounded-xl border border-emerald-900/60 bg-gradient-to-b from-[#061824] to-[#040C14] shadow-[inset_0_2px_8px_rgba(0,0,0,0.65)] flex flex-col overflow-hidden">
              <div className="shrink-0 py-1 px-1 text-center border-b border-emerald-900/50 bg-[#08222B] font-mono text-[7.5px] font-black uppercase tracking-widest text-emerald-300">
                TONE EQ
              </div>
              <div className="flex-1 min-h-0 flex flex-col items-center justify-evenly px-1 py-1.5">
                <RotaryKnob
                  label="HIGH"
                  value={Number.isFinite(activeChannel.eqHighDb) ? activeChannel.eqHighDb : 0}
                  min={-12}
                  max={12}
                  step={0.5}
                  defaultValue={0}
                  unit="dB"
                  size={46}
                  accent="emerald"
                  disabled={locked}
                  onChange={(next) => onUpdateChannel(activeChannel.id, { eqHighDb: next })}
                />
                <div className="w-10 h-px bg-emerald-950/90" />
                <RotaryKnob
                  label="MID"
                  value={Number.isFinite(activeChannel.eqMidDb) ? activeChannel.eqMidDb : 0}
                  min={-12}
                  max={12}
                  step={0.5}
                  defaultValue={0}
                  unit="dB"
                  size={46}
                  accent="emerald"
                  disabled={locked}
                  onChange={(next) => onUpdateChannel(activeChannel.id, { eqMidDb: next })}
                />
                <div className="w-10 h-px bg-emerald-950/90" />
                <RotaryKnob
                  label="LOW"
                  value={Number.isFinite(activeChannel.eqLowDb) ? activeChannel.eqLowDb : 0}
                  min={-12}
                  max={12}
                  step={0.5}
                  defaultValue={0}
                  unit="dB"
                  size={46}
                  accent="emerald"
                  disabled={locked}
                  onChange={(next) => onUpdateChannel(activeChannel.id, { eqLowDb: next })}
                />
              </div>
            </div>

            {/* Vertical Column 3: DYNAMICS & SWEEP (GATE -> MID HZ aligned with MID -> COMP) */}
            <div className="h-full rounded-xl border border-violet-900/60 bg-gradient-to-b from-[#0D1128] to-[#050816] shadow-[inset_0_2px_8px_rgba(0,0,0,0.65)] flex flex-col overflow-hidden">
              <div className="shrink-0 py-1 px-1 text-center border-b border-violet-900/50 bg-[#151738] font-mono text-[7.5px] font-black uppercase tracking-widest text-violet-300">
                DYNAMICS
              </div>
              <div className="flex-1 min-h-0 flex flex-col items-center justify-evenly px-1 py-1.5">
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
                  size={46}
                  accent="sky"
                  disabled={locked}
                  onChange={(next) => onUpdateChannel(activeChannel.id, { gateThresholdDb: next })}
                />
                <div className="w-10 h-px bg-violet-950/90" />
                <RotaryKnob
                  label="MID HZ"
                  value={
                    Number.isFinite(activeChannel.eqMidFreqHz) ? activeChannel.eqMidFreqHz : 1200
                  }
                  min={200}
                  max={6000}
                  step={50}
                  defaultValue={1200}
                  size={46}
                  accent="amber"
                  disabled={locked}
                  formatValue={(v) =>
                    v >= 1000 ? `${(v / 1000).toFixed(1)}k` : `${Math.round(v)}`
                  }
                  onChange={(next) => onUpdateChannel(activeChannel.id, { eqMidFreqHz: next })}
                />
                <div className="w-10 h-px bg-violet-950/90" />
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
                  size={46}
                  accent="fuchsia"
                  disabled={locked}
                  onChange={(next) => onUpdateChannel(activeChannel.id, { compThresholdDb: next })}
                />
              </div>
            </div>
          </div>
        </div>

        {/* 4. DEDICATED NON-INTERFERING FX INSERTS PEDALBOARD BAY (flex-1) */}
        <div className="flex-1 min-w-0 h-full rounded-2xl border border-violet-500/40 bg-[#090E1C] flex flex-col overflow-hidden">
          <div className="shrink-0 flex items-center justify-between px-3.5 py-2 border-b border-slate-800 bg-[#0D1326] font-mono">
            <div className="flex items-center gap-2">
              <Guitar className="w-4 h-4 text-violet-400" />
              <div>
                <div className="text-[10px] font-black uppercase tracking-wider text-violet-200">
                  FX INSERTS BAY · IN {activeChannel.index} ({activeChannel.name})
                </div>
                <div className="text-[8.5px] text-slate-400">
                  Dedicated per-input pedalboard insert — isolated from slim channel strip
                </div>
              </div>
            </div>
            <span
              className={`px-2 py-0.5 rounded text-[9px] font-bold border ${
                engagedFxCount > 0
                  ? 'bg-violet-600/30 border-violet-400 text-violet-200'
                  : 'bg-slate-900 border-slate-700 text-slate-400'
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
