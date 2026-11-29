'use client';

import React, { useMemo, useState } from 'react';
import {
  ArrowRight,
  Cable,
  Disc,
  Guitar,
  Mic,
  MoreHorizontal,
  Plus,
  Radio,
  RefreshCw,
  Trash2,
} from 'lucide-react';
import type {
  AudioSourceSimulation,
  ChannelInputMode,
  InputChannel,
  InputSourceCategory,
  SignalTelemetry,
} from '../types/audio.ts';
import { ConsolePushButton, RotaryKnob, SegmentedLedMeter } from './StudioControls.tsx';

export interface StageInputRackProps {
  channels: InputChannel[];
  inputDevices: MediaDeviceInfo[];
  audioSource: AudioSourceSimulation;
  telemetry: SignalTelemetry;
  engineRunning: boolean;
  locked: boolean;
  onChangeAudioSource: (source: AudioSourceSimulation) => void;
  onUpdateChannel: (id: string, patch: Partial<InputChannel>) => void;
  onAddChannel: (name?: string, role?: string) => void;
  onRemoveChannel: (id: string) => void;
  onScanAudioDevices: () => void;
  onNextStage: () => void;
}

const INPUT_CATEGORIES: {
  id: InputSourceCategory | 'all';
  label: string;
  sub: string;
  icon: React.FC<{ className?: string }>;
  defaultMode: ChannelInputMode;
  defaultRole: string;
}[] = [
  { id: 'all', label: 'All Inputs', sub: 'Complete Stagebox', icon: Radio, defaultMode: 'mic', defaultRole: 'Vocal Mic' },
  { id: 'mic', label: 'Microphones', sub: 'Vocal / Speech', icon: Mic, defaultMode: 'mic', defaultRole: 'Vocal Mic' },
  { id: 'instrument', label: 'Instruments', sub: 'Guitar / Bass / Keys', icon: Guitar, defaultMode: 'inst', defaultRole: 'Instrument' },
  { id: 'media', label: 'Media Player', sub: 'USB / Bluetooth / PC', icon: Disc, defaultMode: 'line', defaultRole: 'Media Player' },
  { id: 'line', label: 'Line In', sub: 'Other Sources', icon: Cable, defaultMode: 'line', defaultRole: 'Line In' },
  { id: 'additional', label: 'Additional', sub: 'Extra / Aux', icon: MoreHorizontal, defaultMode: 'line', defaultRole: 'Additional' },
];

function inferCategory(ch: InputChannel): InputSourceCategory {
  if (ch.inputCategory) return ch.inputCategory;
  if (ch.inputMode === 'inst') return 'instrument';
  const text = `${ch.role} ${ch.name}`.toLowerCase();
  if (text.includes('vocal') || text.includes('mic') || text.includes('pastor') || text.includes('speech') || text.includes('choir')) {
    return 'mic';
  }
  if (text.includes('guitar') || text.includes('bass') || text.includes('key') || text.includes('piano') || text.includes('drum')) {
    return 'instrument';
  }
  if (text.includes('media') || text.includes('usb') || text.includes('bluetooth') || text.includes('playback') || text.includes('desktop')) {
    return 'media';
  }
  if (ch.inputMode === 'line' || text.includes('line')) return 'line';
  return 'additional';
}

export const StageInputRack: React.FC<StageInputRackProps> = ({
  channels,
  inputDevices,
  audioSource,
  telemetry,
  engineRunning,
  locked,
  onChangeAudioSource,
  onUpdateChannel,
  onAddChannel,
  onRemoveChannel,
  onScanAudioDevices,
  onNextStage,
}) => {
  const [selectedCategory, setSelectedCategory] = useState<InputSourceCategory | 'all'>('all');

  const visibleChannels = useMemo(() => {
    if (selectedCategory === 'all') return channels;
    return channels.filter((c) => inferCategory(c) === selectedCategory);
  }, [channels, selectedCategory]);

  const channelLevels = telemetry.channelLevels || [];

  const handleQuickAdd = (cat: InputSourceCategory) => {
    const meta = INPUT_CATEGORIES.find((c) => c.id === cat);
    const label = `${meta?.defaultRole || 'Input'} ${channels.length + 1}`;
    onAddChannel(label, meta?.defaultRole || 'Input');
  };

  return (
    <div className="h-full overflow-y-auto p-4 space-y-4 bg-[#060B14]">
      {/* Stage 1 Header */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 rounded-xl border border-sky-500/35 bg-[#091222]">
        <div>
          <div className="font-mono text-[10px] font-bold uppercase tracking-widest text-sky-400">
            STAGE 1 OF 7 · AUDIO INPUTS & PREAMP STAGEBOX
          </div>
          <h2 className="font-mono text-base font-black text-white">
            Input Sources & Hardware Preamp Patchbay
          </h2>
        </div>

        <div className="flex flex-wrap items-center gap-2 font-mono text-[10.5px]">
          {/* Capture Mode Selector */}
          <div className="flex items-center rounded-lg border border-slate-700 bg-[#050910] p-0.5">
            {(
              [
                { id: 'live-mic', label: 'Hardware Inputs' },
                { id: 'desktop-audio', label: 'Media / PC Audio' },
                { id: 'pink-noise', label: 'Pink Noise Test' },
              ] as const
            ).map((src) => (
              <button
                key={src.id}
                type="button"
                disabled={locked}
                onClick={() => onChangeAudioSource(src.id)}
                className={`px-2.5 py-1 rounded-md font-bold cursor-pointer transition-colors disabled:opacity-40 ${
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
            className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-slate-700 bg-[#0C1524] hover:bg-slate-800 text-cyan-300 font-bold cursor-pointer"
          >
            <RefreshCw className="w-3.5 h-3.5" />
            SCAN INPUTS ({inputDevices.length})
          </button>

          <button
            type="button"
            onClick={onNextStage}
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-cyan-600 hover:bg-cyan-500 text-white font-bold cursor-pointer"
          >
            Stage 2: Mixing Console
            <ArrowRight className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* Category Filter Bar (Matches the 5 Real-World Source Groups in the Reference Image) */}
      <div className="grid grid-cols-2 md:grid-cols-3 lg:grid-cols-6 gap-2">
        {INPUT_CATEGORIES.map((cat) => {
          const Icon = cat.icon;
          const count =
            cat.id === 'all'
              ? channels.length
              : channels.filter((c) => inferCategory(c) === cat.id).length;
          const active = selectedCategory === cat.id;
          return (
            <div
              key={cat.id}
              className={`rounded-lg border p-2.5 flex items-center justify-between gap-2 transition-colors ${
                active
                  ? 'border-sky-400 bg-sky-950/40'
                  : 'border-slate-800 bg-[#0A111E] hover:border-slate-600'
              }`}
            >
              <button
                type="button"
                onClick={() => setSelectedCategory(cat.id)}
                className="flex items-center gap-2 min-w-0 flex-1 text-left cursor-pointer"
              >
                <Icon className={`w-4 h-4 shrink-0 ${active ? 'text-sky-300' : 'text-slate-400'}`} />
                <div className="min-w-0">
                  <div className="font-mono text-[10.5px] font-bold text-white truncate">
                    {cat.label} ({count})
                  </div>
                  <div className="font-mono text-[9px] text-slate-400 truncate">{cat.sub}</div>
                </div>
              </button>
              {cat.id !== 'all' && !locked && (
                <button
                  type="button"
                  onClick={() => handleQuickAdd(cat.id as InputSourceCategory)}
                  title={`Add new ${cat.label} channel`}
                  className="p-1 rounded bg-sky-600/25 hover:bg-sky-600 text-sky-200 hover:text-white cursor-pointer shrink-0"
                >
                  <Plus className="w-3.5 h-3.5" />
                </button>
              )}
            </div>
          );
        })}
      </div>

      {/* Stagebox Channel Input Cards */}
      <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3">
        {visibleChannels.map((ch) => {
          const mode: ChannelInputMode = ch.inputMode || 'mic';
          const cat = inferCategory(ch);
          const lvl = channelLevels[ch.index - 1];
          const liveRms = engineRunning && lvl && Number.isFinite(lvl.rmsDb) ? lvl.rmsDb : -96;
          const livePeak = engineRunning && lvl && Number.isFinite(lvl.peakDb) ? lvl.peakDb : -96;
          const gainVal = typeof ch.gainDb === 'number' && Number.isFinite(ch.gainDb) ? ch.gainDb : 0;

          return (
            <div
              key={ch.id}
              className="rounded-xl border border-slate-800 bg-[#0A111E] p-3 flex flex-col gap-2.5"
            >
              {/* Top Row: Channel Index, Name, Category, Delete */}
              <div className="flex items-center gap-2">
                <span className="px-2 py-0.5 rounded bg-sky-950/80 border border-sky-500/40 font-mono text-[10px] font-black text-sky-300 shrink-0">
                  IN {ch.index}
                </span>
                <input
                  type="text"
                  disabled={locked}
                  value={ch.name}
                  onChange={(e) => onUpdateChannel(ch.id, { name: e.target.value })}
                  aria-label={`Input ${ch.index} name`}
                  className="flex-1 min-w-0 bg-[#060A12] border border-slate-700 rounded px-2 py-1 font-mono text-xs font-bold text-white focus:outline-none focus:border-sky-400"
                />
                <select
                  disabled={locked}
                  aria-label={`Input ${ch.index} category`}
                  value={cat}
                  onChange={(e) =>
                    onUpdateChannel(ch.id, {
                      inputCategory: e.target.value as InputSourceCategory,
                    })
                  }
                  className="bg-[#060A12] border border-slate-700 rounded px-1.5 py-1 font-mono text-[10px] text-sky-200 focus:outline-none focus:border-sky-400"
                >
                  <option value="mic">Microphone</option>
                  <option value="instrument">Instrument</option>
                  <option value="media">Media Player</option>
                  <option value="line">Line In</option>
                  <option value="additional">Additional</option>
                </select>
                {channels.length > 1 && !locked && (
                  <button
                    type="button"
                    onClick={() => onRemoveChannel(ch.id)}
                    title="Remove Input Channel"
                    className="p-1 rounded text-slate-500 hover:text-rose-400 hover:bg-rose-950/40 cursor-pointer"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                )}
              </div>

              {/* Hardware Input Device Binding */}
              <div>
                <label className="block font-mono text-[9.5px] uppercase text-slate-400 mb-1">
                  Physical Input Port / Audio Interface
                </label>
                <select
                  disabled={locked}
                  aria-label={`Input ${ch.index} hardware device`}
                  value={ch.hardwareInputId ?? ''}
                  onChange={(e) => {
                    const devId = e.target.value;
                    const dev = inputDevices.find((d) => d.deviceId === devId);
                    onUpdateChannel(ch.id, {
                      hardwareInputId: devId || undefined,
                      hardwareInputLabel: dev?.label || (devId ? devId : undefined),
                    });
                  }}
                  className="w-full bg-[#060A12] border border-slate-700 rounded px-2 py-1.5 font-mono text-[11px] text-slate-200 focus:outline-none focus:border-sky-400"
                >
                  <option value="">System Default Capture / Virtual Bus</option>
                  {inputDevices.map((d, idx) => (
                    <option key={`${d.deviceId}-${idx}`} value={d.deviceId}>
                      {d.label || `Audio Input ${idx + 1}`}
                    </option>
                  ))}
                </select>
              </div>

              {/* Preamp Domain Controls + Gain Knob + Input Meter */}
              <div className="flex items-center justify-between gap-3 pt-1 border-t border-slate-800/80">
                <div className="space-y-2 flex-1">
                  {/* MIC / LINE / INST domain selector */}
                  <div className="grid grid-cols-3 gap-1">
                    {(['mic', 'line', 'inst'] as const).map((m) => (
                      <button
                        key={m}
                        type="button"
                        disabled={locked}
                        onClick={() =>
                          onUpdateChannel(ch.id, {
                            inputMode: m,
                            phantom48v: m === 'inst' ? false : ch.phantom48v,
                          })
                        }
                        className={`py-1 rounded font-mono text-[9.5px] font-bold uppercase border cursor-pointer disabled:opacity-40 ${
                          mode === m
                            ? 'bg-sky-600/35 border-sky-400 text-white'
                            : 'bg-[#070B13] border-slate-800 text-slate-400 hover:text-slate-200'
                        }`}
                      >
                        {m}
                      </button>
                    ))}
                  </div>

                  {/* +48V, PAD, POLARITY */}
                  <div className="grid grid-cols-3 gap-1">
                    <ConsolePushButton
                      label="+48V"
                      active={ch.phantom48v}
                      tone="red"
                      disabled={locked || mode === 'inst'}
                      onClick={() => onUpdateChannel(ch.id, { phantom48v: !ch.phantom48v })}
                    />
                    <ConsolePushButton
                      label="PAD"
                      active={ch.padDb}
                      tone="amber"
                      disabled={locked}
                      onClick={() => onUpdateChannel(ch.id, { padDb: !ch.padDb })}
                    />
                    <ConsolePushButton
                      label="Ø INV"
                      active={ch.polarityInverted}
                      tone="sky"
                      disabled={locked}
                      onClick={() =>
                        onUpdateChannel(ch.id, { polarityInverted: !ch.polarityInverted })
                      }
                    />
                  </div>
                </div>

                {/* Preamp Gain Knob */}
                <div className="shrink-0">
                  <RotaryKnob
                    label="PREAMP"
                    value={gainVal}
                    min={0}
                    max={60}
                    step={0.5}
                    defaultValue={20}
                    unit="dB"
                    size={50}
                    accent="sky"
                    disabled={locked}
                    onChange={(next) => onUpdateChannel(ch.id, { gainDb: next })}
                  />
                </div>

                {/* Live Input Meter */}
                <div className="shrink-0 flex flex-col items-center gap-1 bg-[#05080F] border border-slate-800 rounded p-1.5">
                  <SegmentedLedMeter
                    levelDb={liveRms}
                    peakDb={livePeak}
                    muted={ch.mute || !engineRunning}
                    height={56}
                    segments={10}
                  />
                  <span className="font-mono text-[8.5px] text-slate-400 tabular-nums">
                    {engineRunning ? `${liveRms.toFixed(0)}` : '--'}
                  </span>
                </div>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
};
