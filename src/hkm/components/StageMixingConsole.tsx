'use client';

import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  ArrowRight,
  Guitar,
  Plus,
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
import { ChannelFxRackPanel } from './ChannelFxRack.tsx';
import { ConsolePushButton, RotaryKnob, SegmentedLedMeter } from './StudioControls.tsx';

export interface StageMixingConsoleProps {
  channels: InputChannel[];
  inputDevices: MediaDeviceInfo[];
  audioSource: AudioSourceSimulation;
  selectedChannelId: string;
  onSelectChannel: (id: string) => void;
  onChangeAudioSource: (source: AudioSourceSimulation) => void;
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

const DCA_OPTIONS: DcaGroupName[] = [
  'None',
  'DCA 1 · Vox',
  'DCA 2 · Band',
  'DCA 3 · Choir',
  'DCA 4 · Speech',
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

export const StageMixingConsole: React.FC<StageMixingConsoleProps> = ({
  channels,
  inputDevices,
  audioSource,
  selectedChannelId,
  onSelectChannel,
  onChangeAudioSource,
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

  const availableDeviceIds = useMemo(
    () => new Set(inputDevices.map((d) => d.deviceId).filter(Boolean)),
    [inputDevices]
  );

  // Determine which input channels are actively available (connected hardware input
  // or active desktop/test source). Inactive/empty channels stay hidden from the active tabs.
  const { activeChannels, inactiveChannels } = useMemo(() => {
    const anyExplicitlyBound = channels.some(
      (c) => Boolean(c.hardwareInputId && availableDeviceIds.has(c.hardwareInputId))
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

  // Keep selectedChannelId synced to an available active channel tab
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

  const chLvl = channelLevels[activeChannel.index - 1];
  const chRms = engineRunning && chLvl && Number.isFinite(chLvl.rmsDb) ? chLvl.rmsDb : -96;
  const chPeak = engineRunning && chLvl && Number.isFinite(chLvl.peakDb) ? chLvl.peakDb : -96;
  const faderDb =
    typeof activeChannel.faderDb === 'number' && Number.isFinite(activeChannel.faderDb)
      ? activeChannel.faderDb
      : 0;
  const faderPct = Math.max(4, Math.min(96, ((faderDb + 48) / 58) * 100));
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

  const postL = Number.isFinite(telemetry.postLRmsDb) ? telemetry.postLRmsDb : -96;
  const postR = Number.isFinite(telemetry.postRRmsDb) ? telemetry.postRRmsDb : -96;
  const postPeakL = Number.isFinite(telemetry.postLPeakDb) ? telemetry.postLPeakDb : -96;
  const postPeakR = Number.isFinite(telemetry.postRPeakDb) ? telemetry.postRPeakDb : -96;
  const engagedFxCount = activeChannel.fxRack ? countEngagedFx(activeChannel.fxRack) : 0;

  return (
    <div className="h-full flex flex-col gap-2.5 p-3 bg-[#060B14] overflow-hidden">
      {/* TOP BAR: Unified Stage 1 Header + Capture Mode + Scan */}
      <div className="shrink-0 flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 rounded-xl border border-cyan-500/35 bg-[#091222]">
        <div className="flex items-center gap-2.5">
          <Sliders className="w-4 h-4 text-cyan-400" />
          <div>
            <div className="font-mono text-[9.5px] font-bold uppercase tracking-widest text-cyan-400">
              STAGE 1 OF 6 · UNIFIED INPUT &amp; MIXING CONSOLE
            </div>
            <h2 className="font-mono text-sm font-black text-white">
              Active Input Selector, Reusable Channel Strip &amp; Dedicated FX Insert Rack
            </h2>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[10px]">
          {/* Source Mode Switch */}
          <div className="flex items-center rounded-lg border border-slate-700 bg-[#050910] p-0.5">
            {(
              [
                { id: 'live-mic', label: 'Hardware' },
                { id: 'desktop-audio', label: 'Media / PC' },
                { id: 'pink-noise', label: 'Pink Noise' },
              ] as const
            ).map((src) => (
              <button
                key={src.id}
                type="button"
                disabled={locked}
                onClick={() => onChangeAudioSource(src.id)}
                className={`px-2 py-1 rounded font-bold cursor-pointer disabled:opacity-40 ${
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
            className="flex items-center gap-1 px-2.5 py-1 rounded-lg border border-slate-700 bg-[#0C1524] hover:bg-slate-800 text-cyan-300 font-bold cursor-pointer"
          >
            <RefreshCw className="w-3 h-3" />
            SCAN ({inputDevices.length})
          </button>

          {anySolo && (
            <button
              type="button"
              disabled={locked}
              onClick={onClearSolos}
              className="px-2.5 py-1 rounded-lg bg-amber-500/20 border border-amber-400/60 text-amber-200 font-bold cursor-pointer"
            >
              CLEAR SOLOS
            </button>
          )}

          <button
            type="button"
            onClick={onNextStage}
            className="flex items-center gap-1.5 px-3 py-1 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white font-bold cursor-pointer"
          >
            Stage 2: Main DSP
            <ArrowRight className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* ACTIVE INPUT CHANNEL TABS RAIL (Only available inputs appear active; empty slots stay inactive) */}
      <div className="shrink-0 relative flex flex-wrap items-center justify-between gap-2 px-2.5 py-1.5 rounded-xl border border-slate-800 bg-[#080F1C]">
        <div className="flex flex-wrap items-center gap-1.5 flex-1 min-w-0">
          <span className="font-mono text-[9.5px] font-bold uppercase tracking-wider text-emerald-400 px-1.5">
            ACTIVE INPUTS ({activeChannels.length}):
          </span>

          {activeChannels.map((ch) => {
            const isSelected = ch.id === activeChannel.id;
            const lvl = channelLevels[ch.index - 1];
            const hasSignal = engineRunning && lvl && Number.isFinite(lvl.rmsDb) && lvl.rmsDb > -55;
            const fxCount = ch.fxRack ? countEngagedFx(ch.fxRack) : 0;

            return (
              <button
                key={ch.id}
                type="button"
                onClick={() => onSelectChannel(ch.id)}
                className={`flex items-center gap-2 px-3 py-1.5 rounded-lg border font-mono text-[11px] font-bold transition-all cursor-pointer ${
                  isSelected
                    ? 'border-cyan-400 bg-gradient-to-r from-cyan-600/35 to-sky-700/35 text-white shadow-[0_0_14px_rgba(34,211,238,0.28)]'
                    : 'border-slate-700/80 bg-[#0D1627] text-slate-300 hover:border-cyan-500/50 hover:text-white'
                }`}
              >
                <span
                  className={`w-2 h-2 rounded-full ${
                    ch.mute
                      ? 'bg-rose-500'
                      : hasSignal
                        ? 'bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.9)]'
                        : 'bg-emerald-500/60'
                  }`}
                />
                <span className="text-cyan-300 text-[10px]">IN {ch.index}</span>
                <span className="max-w-[130px] truncate">{ch.name}</span>
                {ch.mute && (
                  <span className="px-1 rounded bg-rose-950 text-rose-300 text-[8.5px]">M</span>
                )}
                {ch.solo && (
                  <span className="px-1 rounded bg-emerald-950 text-emerald-300 text-[8.5px]">S</span>
                )}
                {fxCount > 0 && (
                  <span className="px-1 rounded bg-violet-950 text-violet-300 text-[8.5px]">
                    FX:{fxCount}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        {/* Inactive Slots Indicator + Bind Hardware Input Control */}
        <div className="flex items-center gap-1.5 font-mono text-[10px] shrink-0">
          {inactiveChannels.length > 0 && (
            <button
              type="button"
              onClick={() => setShowBindInactivePopover((v) => !v)}
              className="px-2.5 py-1 rounded-lg border border-slate-800 bg-[#060A12] text-slate-500 hover:text-slate-300 hover:border-slate-600 cursor-pointer"
              title="Inactive input channels have no connected hardware input. Click to bind an available hardware port."
            >
              {inactiveChannels.length} Inactive
            </button>
          )}
          {!locked && (
            <button
              type="button"
              onClick={() => {
                onAddChannel(`Input ${channels.length + 1}`, 'Vocal Mic');
              }}
              className="flex items-center gap-1 px-2.5 py-1 rounded-lg bg-sky-600/25 hover:bg-sky-600 border border-sky-500/40 text-sky-200 hover:text-white font-bold cursor-pointer"
            >
              <Plus className="w-3 h-3" />
              ADD INPUT
            </button>
          )}
        </div>

        {/* Compact Popover to Bind an Inactive Slot to a Detected Hardware Input */}
        {showBindInactivePopover && inactiveChannels.length > 0 && (
          <div className="absolute right-2 top-full mt-1.5 z-40 w-80 rounded-xl border border-slate-700 bg-[#0B1220] p-3 shadow-2xl space-y-2 font-mono text-[10px]">
            <div className="flex items-center justify-between border-b border-slate-800 pb-1.5">
              <span className="font-bold text-slate-300 uppercase">
                Inactive Input Slots ({inactiveChannels.length})
              </span>
              <button
                type="button"
                onClick={() => setShowBindInactivePopover(false)}
                className="text-slate-500 hover:text-white cursor-pointer"
              >
                Close
              </button>
            </div>
            <p className="text-[9.5px] text-slate-400">
              Bind a detected hardware device below to activate an inactive channel tab:
            </p>
            <div className="space-y-1.5 max-h-52 overflow-y-auto">
              {inactiveChannels.map((ic) => (
                <div
                  key={ic.id}
                  className="p-2 rounded-lg border border-slate-800 bg-[#070C16] flex items-center justify-between gap-2 opacity-80"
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
                    className="max-w-[140px] bg-[#05080F] border border-slate-700 rounded px-1.5 py-1 text-[9.5px] text-sky-200"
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

      {/* MAIN 3-ZONE UNIFIED CONSOLE LAYOUT (Zero Interference Between Mixing & FX Inserts) */}
      <div className="flex-1 min-h-0 grid grid-cols-1 lg:grid-cols-12 gap-3 overflow-y-auto lg:overflow-hidden">
        {/* ZONE A (Cols 1–4): SINGLE REUSABLE INPUT STAGEBOX & VERTICAL FADER BAY */}
        <div className="lg:col-span-4 min-h-0 flex flex-col gap-2.5 overflow-y-auto pr-0.5">
          {/* Input Source & Preamp Stagebox Card */}
          <div className="rounded-xl border border-sky-500/35 bg-[#09111F] p-3 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="px-2 py-0.5 rounded bg-cyan-950 border border-cyan-500/40 font-mono text-[10px] font-black text-cyan-300">
                IN {activeChannel.index} · ACTIVE
              </span>
              <input
                type="text"
                disabled={locked}
                value={activeChannel.name}
                onChange={(e) => onUpdateChannel(activeChannel.id, { name: e.target.value })}
                aria-label="Selected Input Channel Name"
                className="flex-1 min-w-0 bg-[#050911] border border-slate-700 rounded px-2 py-1 font-mono text-xs font-bold text-white focus:outline-none focus:border-cyan-400"
              />
              {channels.length > 1 && !locked && (
                <button
                  type="button"
                  onClick={() => onRemoveChannel(activeChannel.id)}
                  title="Remove Input Channel"
                  className="p-1 rounded text-slate-500 hover:text-rose-400 hover:bg-rose-950/40 cursor-pointer"
                >
                  <Trash2 className="w-3.5 h-3.5" />
                </button>
              )}
            </div>

            <div className="grid grid-cols-2 gap-2">
              <div>
                <label className="block font-mono text-[9px] uppercase text-slate-400 mb-1">
                  Source Category
                </label>
                <select
                  disabled={locked}
                  aria-label="Input Source Category"
                  value={cat}
                  onChange={(e) =>
                    onUpdateChannel(activeChannel.id, {
                      inputCategory: e.target.value as InputSourceCategory,
                    })
                  }
                  className="w-full bg-[#050911] border border-slate-700 rounded px-2 py-1 font-mono text-[10.5px] text-sky-200 focus:outline-none focus:border-cyan-400"
                >
                  <option value="mic">Microphone (Vocal)</option>
                  <option value="instrument">Instrument (Guitar/Bass)</option>
                  <option value="media">Media Player (USB/PC)</option>
                  <option value="line">Line In (Aux/Other)</option>
                  <option value="additional">Additional Input</option>
                </select>
              </div>
              <div>
                <label className="block font-mono text-[9px] uppercase text-slate-400 mb-1">
                  DCA Group
                </label>
                <select
                  disabled={locked}
                  aria-label="Channel DCA Group"
                  value={activeChannel.dcaGroup}
                  onChange={(e) =>
                    onUpdateChannel(activeChannel.id, {
                      dcaGroup: e.target.value as DcaGroupName,
                    })
                  }
                  className="w-full bg-[#050911] border border-slate-700 rounded px-2 py-1 font-mono text-[10.5px] text-slate-200 focus:outline-none focus:border-cyan-400"
                >
                  {DCA_OPTIONS.map((d) => (
                    <option key={d} value={d}>
                      {d}
                    </option>
                  ))}
                </select>
              </div>
            </div>

            <div>
              <label className="block font-mono text-[9px] uppercase text-slate-400 mb-1">
                Physical Hardware Input Port
              </label>
              <select
                disabled={locked}
                aria-label="Physical Hardware Input Port"
                value={activeChannel.hardwareInputId ?? ''}
                onChange={(e) => {
                  const devId = e.target.value;
                  const dev = inputDevices.find((d) => d.deviceId === devId);
                  onUpdateChannel(activeChannel.id, {
                    hardwareInputId: devId || undefined,
                    hardwareInputLabel: dev?.label || (devId ? devId : undefined),
                  });
                }}
                className="w-full bg-[#050911] border border-slate-700 rounded px-2 py-1.5 font-mono text-[10.5px] text-slate-200 focus:outline-none focus:border-cyan-400"
              >
                <option value="">System Default Capture / Virtual Bus</option>
                {inputDevices.map((d, i) => (
                  <option key={`${d.deviceId}-${i}`} value={d.deviceId}>
                    {d.label || `Audio Input ${i + 1}`}
                  </option>
                ))}
              </select>
            </div>

            {/* Preamp Domain Switches + Preamp Gain */}
            <div className="flex items-center justify-between gap-2 pt-1.5 border-t border-slate-800/80">
              <div className="flex-1 space-y-1.5">
                <div className="grid grid-cols-3 gap-1">
                  {(['mic', 'line', 'inst'] as const).map((m) => (
                    <button
                      key={m}
                      type="button"
                      disabled={locked}
                      onClick={() =>
                        onUpdateChannel(activeChannel.id, {
                          inputMode: m,
                          phantom48v: m === 'inst' ? false : activeChannel.phantom48v,
                        })
                      }
                      className={`py-1 rounded font-mono text-[9.5px] font-bold uppercase border cursor-pointer disabled:opacity-40 ${
                        mode === m
                          ? 'bg-sky-600/35 border-sky-400 text-white'
                          : 'bg-[#060A12] border-slate-800 text-slate-400'
                      }`}
                    >
                      {m}
                    </button>
                  ))}
                </div>
                <div className="grid grid-cols-3 gap-1">
                  <ConsolePushButton
                    label="+48V"
                    active={activeChannel.phantom48v}
                    tone="red"
                    disabled={locked || mode === 'inst'}
                    onClick={() =>
                      onUpdateChannel(activeChannel.id, { phantom48v: !activeChannel.phantom48v })
                    }
                  />
                  <ConsolePushButton
                    label="PAD"
                    active={activeChannel.padDb}
                    tone="amber"
                    disabled={locked}
                    onClick={() =>
                      onUpdateChannel(activeChannel.id, { padDb: !activeChannel.padDb })
                    }
                  />
                  <ConsolePushButton
                    label="Ø INV"
                    active={activeChannel.polarityInverted}
                    tone="sky"
                    disabled={locked}
                    onClick={() =>
                      onUpdateChannel(activeChannel.id, {
                        polarityInverted: !activeChannel.polarityInverted,
                      })
                    }
                  />
                </div>
              </div>
              <RotaryKnob
                label="PREAMP"
                value={gainDb}
                min={0}
                max={60}
                step={0.5}
                defaultValue={20}
                unit="dB"
                size={52}
                accent="sky"
                disabled={locked}
                onChange={(next) => onUpdateChannel(activeChannel.id, { gainDb: next })}
              />
            </div>
          </div>

          {/* Single Reusable Tactile Channel Fader & Mute/Solo Deck */}
          <div className="flex-1 min-h-[210px] rounded-xl border border-cyan-500/35 bg-[#09111F] p-3 flex items-center justify-around gap-3">
            {/* Twin Live Input Channel LED Meter */}
            <div className="flex flex-col items-center gap-1.5 bg-[#05080F] border border-slate-800 rounded-lg px-3 py-2.5">
              <div className="flex items-center gap-2">
                <SegmentedLedMeter
                  levelDb={chRms}
                  peakDb={chPeak}
                  muted={activeChannel.mute || !engineRunning}
                  height={165}
                  segments={20}
                />
                <SegmentedLedMeter
                  levelDb={chRms}
                  peakDb={chPeak}
                  muted={activeChannel.mute || !engineRunning}
                  height={165}
                  segments={20}
                />
              </div>
              <span className="font-mono text-[9.5px] font-bold text-emerald-300 tabular-nums">
                {engineRunning ? `${chRms.toFixed(1)} dB` : 'IDLE'}
              </span>
            </div>

            {/* Milled Vertical Channel Fader */}
            <div className="flex flex-col items-center gap-2">
              <div className="relative h-[175px] w-12 flex items-center justify-center rounded-lg bg-[#05080F] border border-slate-800">
                <div className="hw-fader-slot h-[155px] w-2 rounded-full" />
                <div
                  className="hw-fader-cap w-9 h-5 rounded-xs pointer-events-none"
                  style={{ position: 'absolute', bottom: `calc(${faderPct}% - 10px)` }}
                />
                <input
                  type="range"
                  aria-label={`Active channel IN ${activeChannel.index} fader`}
                  min={-48}
                  max={10}
                  step={0.5}
                  disabled={locked}
                  value={faderDb}
                  onChange={(e) =>
                    onUpdateChannel(activeChannel.id, { faderDb: Number(e.target.value) })
                  }
                  className="absolute inset-0 w-full h-full opacity-0 cursor-ns-resize"
                  style={{ writingMode: 'vertical-lr', direction: 'rtl' }}
                />
              </div>
              <div className="hw-lcd rounded px-2.5 py-1 text-center font-mono text-xs font-black tabular-nums text-sky-300 min-w-[78px]">
                {activeChannel.mute
                  ? 'MUTED'
                  : `${faderDb > 0 ? '+' : ''}${faderDb.toFixed(1)} dB`}
              </div>
            </div>

            {/* PAN + MUTE / SOLO Stack */}
            <div className="flex flex-col items-center justify-between gap-3">
              <RotaryKnob
                label="PAN"
                value={pan}
                min={-1}
                max={1}
                step={0.05}
                defaultValue={0}
                size={52}
                accent="emerald"
                disabled={locked}
                formatValue={(v) =>
                  Math.abs(v) < 0.05
                    ? 'C'
                    : v < 0
                      ? `L${Math.round(-v * 100)}`
                      : `R${Math.round(v * 100)}`
                }
                onChange={(next) => onUpdateChannel(activeChannel.id, { pan: next })}
              />
              <div className="flex flex-col gap-2 w-24">
                <ConsolePushButton
                  label={activeChannel.mute ? 'MUTED' : 'MUTE'}
                  active={activeChannel.mute}
                  tone="red"
                  disabled={locked}
                  onClick={() => onUpdateChannel(activeChannel.id, { mute: !activeChannel.mute })}
                />
                <ConsolePushButton
                  label={activeChannel.solo ? 'SOLO ON' : 'SOLO'}
                  active={activeChannel.solo}
                  tone="emerald"
                  disabled={locked}
                  onClick={() => onUpdateChannel(activeChannel.id, { solo: !activeChannel.solo })}
                />
              </div>
            </div>
          </div>
        </div>

        {/* ZONE B (Cols 5–7): CHANNEL TONE EQ, DYNAMICS & MASTER BUS SUM */}
        <div className="lg:col-span-3 min-h-0 flex flex-col gap-2.5 overflow-y-auto pr-0.5">
          {/* Channel Strip Tone & Dynamics */}
          <div className="rounded-xl border border-slate-800 bg-[#09111F] p-3 space-y-3">
            <div className="font-mono text-[10px] font-black uppercase tracking-wider text-emerald-300 border-b border-slate-800 pb-1.5">
              Channel Tone &amp; Dynamics (IN {activeChannel.index})
            </div>

            <div className="grid grid-cols-2 gap-y-3 gap-x-2 place-items-center">
              <RotaryKnob
                label="HPF CUT"
                value={Number.isFinite(activeChannel.hpfHz) ? activeChannel.hpfHz : 80}
                min={20}
                max={300}
                step={5}
                defaultValue={80}
                unit="Hz"
                size={48}
                accent="amber"
                disabled={locked}
                onChange={(next) => onUpdateChannel(activeChannel.id, { hpfHz: next })}
              />
              <RotaryKnob
                label="STRIP GATE"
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
                size={48}
                accent="sky"
                disabled={locked}
                onChange={(next) => onUpdateChannel(activeChannel.id, { gateThresholdDb: next })}
              />
              <RotaryKnob
                label="EQ LOW"
                value={Number.isFinite(activeChannel.eqLowDb) ? activeChannel.eqLowDb : 0}
                min={-12}
                max={12}
                step={0.5}
                defaultValue={0}
                unit="dB"
                size={48}
                accent="emerald"
                disabled={locked}
                onChange={(next) => onUpdateChannel(activeChannel.id, { eqLowDb: next })}
              />
              <RotaryKnob
                label="EQ MID"
                value={Number.isFinite(activeChannel.eqMidDb) ? activeChannel.eqMidDb : 0}
                min={-12}
                max={12}
                step={0.5}
                defaultValue={0}
                unit="dB"
                size={48}
                accent="emerald"
                disabled={locked}
                onChange={(next) => onUpdateChannel(activeChannel.id, { eqMidDb: next })}
              />
              <RotaryKnob
                label="EQ HIGH"
                value={Number.isFinite(activeChannel.eqHighDb) ? activeChannel.eqHighDb : 0}
                min={-12}
                max={12}
                step={0.5}
                defaultValue={0}
                unit="dB"
                size={48}
                accent="emerald"
                disabled={locked}
                onChange={(next) => onUpdateChannel(activeChannel.id, { eqHighDb: next })}
              />
              <RotaryKnob
                label="STRIP COMP"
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
                size={48}
                accent="fuchsia"
                disabled={locked}
                onChange={(next) => onUpdateChannel(activeChannel.id, { compThresholdDb: next })}
              />
            </div>
          </div>

          {/* Master Bus Sum Monitor */}
          <div className="flex-1 rounded-xl border border-sky-500/35 bg-gradient-to-b from-[#0B172A] to-[#08101E] p-3 flex flex-col justify-between gap-2">
            <div className="flex items-center justify-between border-b border-slate-800 pb-1.5 font-mono">
              <span className="flex items-center gap-1.5 text-[10px] font-black text-sky-300">
                <Volume2 className="w-3.5 h-3.5" />
                MASTER BUS SUM
              </span>
              <span className="text-[9px] text-slate-400">➔ Stage 2 DSP</span>
            </div>

            <div className="flex-1 flex items-center justify-center gap-5 py-2 rounded-lg bg-[#05080F] border border-slate-800">
              <div className="flex flex-col items-center gap-1">
                <SegmentedLedMeter
                  levelDb={engineRunning ? postL : -96}
                  peakDb={engineRunning ? postPeakL : -96}
                  muted={!engineRunning}
                  height={110}
                  segments={14}
                />
                <span className="font-mono text-[9px] text-slate-400">L</span>
              </div>
              <div className="flex flex-col items-center gap-1">
                <SegmentedLedMeter
                  levelDb={engineRunning ? postR : -96}
                  peakDb={engineRunning ? postPeakR : -96}
                  muted={!engineRunning}
                  height={110}
                  segments={14}
                />
                <span className="font-mono text-[9px] text-slate-400">R</span>
              </div>
            </div>

            <div className="hw-lcd rounded p-1.5 text-center font-mono flex items-center justify-between px-3">
              <span className="text-[10.5px] font-black text-emerald-300 tabular-nums">
                {engineRunning ? `${postL.toFixed(1)} dBFS` : 'STANDBY'}
              </span>
              <span
                className={`text-[9px] font-bold ${
                  telemetry.clippingEvents > 0 ? 'text-rose-400' : 'text-emerald-400'
                }`}
              >
                {telemetry.clippingEvents > 0 ? `${telemetry.clippingEvents} CLIPS` : 'CLIP FREE'}
              </span>
            </div>
          </div>
        </div>

        {/* ZONE C (Cols 8–12): DEDICATED NON-INTERFERING FX INSERTS PEDALBOARD BAY */}
        <div className="lg:col-span-5 min-h-0 rounded-xl border border-violet-500/35 bg-[#090E1C] flex flex-col overflow-hidden">
          <div className="shrink-0 flex items-center justify-between px-3.5 py-2 border-b border-slate-800 bg-[#0D1326] font-mono">
            <div className="flex items-center gap-2">
              <Guitar className="w-4 h-4 text-violet-400" />
              <div>
                <div className="text-[10px] font-black uppercase tracking-wider text-violet-200">
                  FX INSERTS BAY · IN {activeChannel.index} ({activeChannel.name})
                </div>
                <div className="text-[8.5px] text-slate-400">
                  Dedicated per-input pedalboard insert — isolated from console faders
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
