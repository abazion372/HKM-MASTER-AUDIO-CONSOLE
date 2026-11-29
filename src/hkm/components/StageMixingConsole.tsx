'use client';

import React, { useMemo, useState } from 'react';
import { ArrowRight, Guitar, Sliders, Volume2 } from 'lucide-react';
import type {
  ChannelFxRackState,
  DcaGroupName,
  InputChannel,
  SignalTelemetry,
} from '../types/audio.ts';
import { countEngagedFx } from '../audio/fx/fxDefinition.ts';
import { ChannelFxRackPanel } from './ChannelFxRack.tsx';
import { ConsolePushButton, RotaryKnob, SegmentedLedMeter } from './StudioControls.tsx';

export interface StageMixingConsoleProps {
  channels: InputChannel[];
  selectedChannelId: string;
  onSelectChannel: (id: string) => void;
  onUpdateChannel: (id: string, patch: Partial<InputChannel>) => void;
  onUpdateChannelFx: (
    channelId: string,
    updater: (rack: ChannelFxRackState) => ChannelFxRackState
  ) => void;
  onClearSolos: () => void;
  telemetry: SignalTelemetry;
  engineRunning: boolean;
  locked: boolean;
  onNextStage: () => void;
}

const DCA_FILTERS: Array<'All' | DcaGroupName> = [
  'All',
  'DCA 1 · Vox',
  'DCA 2 · Band',
  'DCA 3 · Choir',
  'DCA 4 · Speech',
];

export const StageMixingConsole: React.FC<StageMixingConsoleProps> = ({
  channels,
  selectedChannelId,
  onSelectChannel,
  onUpdateChannel,
  onUpdateChannelFx,
  onClearSolos,
  telemetry,
  engineRunning,
  locked,
  onNextStage,
}) => {
  const [dcaFilter, setDcaFilter] = useState<'All' | DcaGroupName>('All');
  const [showFxDrawer, setShowFxDrawer] = useState(false);

  const visibleChannels = useMemo(() => {
    if (dcaFilter === 'All') return channels;
    return channels.filter((c) => c.dcaGroup === dcaFilter);
  }, [channels, dcaFilter]);

  const selectedChannel = useMemo(
    () => channels.find((c) => c.id === selectedChannelId) ?? channels[0],
    [channels, selectedChannelId]
  );

  const channelLevels = telemetry.channelLevels || [];

  const anySolo = channels.some((c) => c.solo);
  const postL = Number.isFinite(telemetry.postLRmsDb) ? telemetry.postLRmsDb : -96;
  const postR = Number.isFinite(telemetry.postRRmsDb) ? telemetry.postRRmsDb : -96;
  const postPeakL = Number.isFinite(telemetry.postLPeakDb) ? telemetry.postLPeakDb : -96;
  const postPeakR = Number.isFinite(telemetry.postRPeakDb) ? telemetry.postRPeakDb : -96;

  return (
    <div className="h-full flex flex-col gap-2.5 p-3 bg-[#060B14] overflow-hidden">
      {/* Stage 2 Header Bar */}
      <div className="shrink-0 flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 rounded-xl border border-cyan-500/35 bg-[#091222]">
        <div className="flex items-center gap-2.5">
          <Sliders className="w-4 h-4 text-cyan-400" />
          <div>
            <div className="font-mono text-[9.5px] font-bold uppercase tracking-widest text-cyan-400">
              STAGE 2 OF 7 · DIGITAL MIXING CONSOLE
            </div>
            <h2 className="font-mono text-sm font-black text-white">
              Channel Strips, Tone & Master Bus Sum
            </h2>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[10px]">
          {/* DCA Filter Pills */}
          <div className="flex items-center rounded-lg border border-slate-700 bg-[#050910] p-0.5">
            {DCA_FILTERS.map((f) => (
              <button
                key={f}
                type="button"
                onClick={() => setDcaFilter(f)}
                className={`px-2 py-1 rounded font-bold cursor-pointer ${
                  dcaFilter === f
                    ? 'bg-cyan-600 text-white'
                    : 'text-slate-400 hover:text-white'
                }`}
              >
                {f === 'All' ? 'ALL' : f.replace('DCA ', 'D').split(' · ')[0]}
              </button>
            ))}
          </div>

          {anySolo && (
            <button
              type="button"
              disabled={locked}
              onClick={onClearSolos}
              className="px-2.5 py-1 rounded bg-amber-500/20 border border-amber-400/60 text-amber-200 font-bold cursor-pointer"
            >
              CLEAR SOLOS
            </button>
          )}

          {selectedChannel && (
            <button
              type="button"
              onClick={() => setShowFxDrawer((v) => !v)}
              className={`flex items-center gap-1 px-2.5 py-1 rounded border font-bold cursor-pointer ${
                showFxDrawer
                  ? 'bg-violet-600 text-white border-violet-300'
                  : 'bg-[#0C1524] border-violet-500/40 text-violet-200 hover:bg-violet-950/50'
              }`}
            >
              <Guitar className="w-3.5 h-3.5" />
              FX INSERT ({selectedChannel.fxRack ? countEngagedFx(selectedChannel.fxRack) : 0})
            </button>
          )}

          <button
            type="button"
            onClick={onNextStage}
            className="flex items-center gap-1.5 px-3 py-1 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white font-bold cursor-pointer"
          >
            Stage 3: Main DSP
            <ArrowRight className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* Selected Channel Quick Strip Inspector (Channel HPF, 3-Band Tone, Dynamics) */}
      {selectedChannel && (
        <div className="shrink-0 rounded-xl border border-slate-800 bg-[#0A111E] px-3.5 py-2 flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2 min-w-[160px]">
            <span className="px-2 py-0.5 rounded bg-cyan-950/80 border border-cyan-500/40 font-mono text-[10px] font-black text-cyan-300">
              CH {selectedChannel.index}
            </span>
            <div>
              <div className="font-mono text-xs font-bold text-white">{selectedChannel.name}</div>
              <div className="font-mono text-[9.5px] text-slate-400">
                Channel Strip Tone & Dynamics
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-4">
            <RotaryKnob
              label="HPF"
              value={Number.isFinite(selectedChannel.hpfHz) ? selectedChannel.hpfHz : 80}
              min={20}
              max={300}
              step={5}
              defaultValue={80}
              unit="Hz"
              size={42}
              accent="amber"
              disabled={locked}
              onChange={(next) => onUpdateChannel(selectedChannel.id, { hpfHz: next })}
            />
            <RotaryKnob
              label="EQ LOW"
              value={Number.isFinite(selectedChannel.eqLowDb) ? selectedChannel.eqLowDb : 0}
              min={-12}
              max={12}
              step={0.5}
              defaultValue={0}
              unit="dB"
              size={42}
              accent="emerald"
              disabled={locked}
              onChange={(next) => onUpdateChannel(selectedChannel.id, { eqLowDb: next })}
            />
            <RotaryKnob
              label="EQ MID"
              value={Number.isFinite(selectedChannel.eqMidDb) ? selectedChannel.eqMidDb : 0}
              min={-12}
              max={12}
              step={0.5}
              defaultValue={0}
              unit="dB"
              size={42}
              accent="emerald"
              disabled={locked}
              onChange={(next) => onUpdateChannel(selectedChannel.id, { eqMidDb: next })}
            />
            <RotaryKnob
              label="EQ HIGH"
              value={Number.isFinite(selectedChannel.eqHighDb) ? selectedChannel.eqHighDb : 0}
              min={-12}
              max={12}
              step={0.5}
              defaultValue={0}
              unit="dB"
              size={42}
              accent="emerald"
              disabled={locked}
              onChange={(next) => onUpdateChannel(selectedChannel.id, { eqHighDb: next })}
            />
            <RotaryKnob
              label="GATE"
              value={
                Number.isFinite(selectedChannel.gateThresholdDb)
                  ? selectedChannel.gateThresholdDb
                  : -60
              }
              min={-80}
              max={-10}
              step={1}
              defaultValue={-60}
              unit="dB"
              size={42}
              accent="sky"
              disabled={locked}
              onChange={(next) => onUpdateChannel(selectedChannel.id, { gateThresholdDb: next })}
            />
            <RotaryKnob
              label="COMP"
              value={
                Number.isFinite(selectedChannel.compThresholdDb)
                  ? selectedChannel.compThresholdDb
                  : -18
              }
              min={-48}
              max={0}
              step={1}
              defaultValue={-18}
              unit="dB"
              size={42}
              accent="fuchsia"
              disabled={locked}
              onChange={(next) => onUpdateChannel(selectedChannel.id, { compThresholdDb: next })}
            />
          </div>
        </div>
      )}

      {/* Optional FX Pedalboard Insert Drawer */}
      {showFxDrawer && selectedChannel && (
        <div className="shrink-0 max-h-[240px] overflow-y-auto rounded-xl border border-violet-500/40 bg-[#0A0F1D] p-2">
          <ChannelFxRackPanel
            channel={selectedChannel}
            engineRunning={engineRunning}
            onUpdateChannelFx={onUpdateChannelFx}
          />
        </div>
      )}

      {/* Main Mixer Surface: Horizontal Bank of Channel Strips + Master Sum Strip */}
      <div className="flex-1 min-h-0 flex gap-2.5 overflow-hidden">
        {/* Scrollable Channel Strips */}
        <div className="flex-1 min-w-0 flex gap-2 overflow-x-auto pb-1">
          {visibleChannels.map((ch) => {
            const isSelected = selectedChannel?.id === ch.id;
            const lvl = channelLevels[ch.index - 1];
            const rms = engineRunning && lvl && Number.isFinite(lvl.rmsDb) ? lvl.rmsDb : -96;
            const peak = engineRunning && lvl && Number.isFinite(lvl.peakDb) ? lvl.peakDb : -96;
            const faderDb =
              typeof ch.faderDb === 'number' && Number.isFinite(ch.faderDb) ? ch.faderDb : 0;
            const faderPct = Math.max(4, Math.min(96, ((faderDb + 48) / 58) * 100));
            const gainDb =
              typeof ch.gainDb === 'number' && Number.isFinite(ch.gainDb) ? ch.gainDb : 0;
            const pan = typeof ch.pan === 'number' && Number.isFinite(ch.pan) ? ch.pan : 0;

            return (
              <div
                key={ch.id}
                onClick={() => onSelectChannel(ch.id)}
                className={`w-[120px] shrink-0 rounded-xl border p-2 flex flex-col justify-between gap-2 transition-colors cursor-pointer ${
                  isSelected
                    ? 'border-cyan-400 bg-[#0D1A2D] shadow-[0_0_16px_rgba(34,211,238,0.18)]'
                    : 'border-slate-800 bg-[#09101D] hover:border-slate-700'
                }`}
              >
                {/* Scribble Strip */}
                <div className="rounded bg-[#050911] border border-slate-800 px-1.5 py-1 text-center">
                  <div className="font-mono text-[9px] font-black text-cyan-400">
                    CH {ch.index}
                  </div>
                  <div className="font-mono text-[10px] font-bold text-white truncate">
                    {ch.name}
                  </div>
                </div>

                {/* Gain + Pan Knobs */}
                <div className="flex items-center justify-around">
                  <RotaryKnob
                    label="GAIN"
                    value={gainDb}
                    min={0}
                    max={60}
                    step={0.5}
                    defaultValue={20}
                    size={38}
                    accent="sky"
                    disabled={locked}
                    onChange={(next) => onUpdateChannel(ch.id, { gainDb: next })}
                  />
                  <RotaryKnob
                    label="PAN"
                    value={pan}
                    min={-1}
                    max={1}
                    step={0.05}
                    defaultValue={0}
                    size={38}
                    accent="emerald"
                    disabled={locked}
                    formatValue={(v) =>
                      Math.abs(v) < 0.05 ? 'C' : v < 0 ? `L${Math.round(-v * 100)}` : `R${Math.round(v * 100)}`
                    }
                    onChange={(next) => onUpdateChannel(ch.id, { pan: next })}
                  />
                </div>

                {/* MUTE & SOLO */}
                <div className="grid grid-cols-2 gap-1">
                  <ConsolePushButton
                    label="MUTE"
                    active={ch.mute}
                    tone="red"
                    disabled={locked}
                    onClick={() => onUpdateChannel(ch.id, { mute: !ch.mute })}
                  />
                  <ConsolePushButton
                    label="SOLO"
                    active={ch.solo}
                    tone="emerald"
                    disabled={locked}
                    onClick={() => onUpdateChannel(ch.id, { solo: !ch.solo })}
                  />
                </div>

                {/* Vertical Fader + LED Meter */}
                <div className="flex-1 min-h-[120px] flex items-center justify-around gap-1.5 py-2 px-1.5 rounded-lg bg-[#05080E] border border-slate-800/90">
                  <SegmentedLedMeter
                    levelDb={rms}
                    peakDb={peak}
                    muted={ch.mute || !engineRunning}
                    height={116}
                    segments={14}
                  />
                  <div className="relative h-[116px] w-8 flex items-center justify-center">
                    <div className="hw-fader-slot h-full w-1.5 rounded-full" />
                    <div
                      className="hw-fader-cap w-6 h-4 rounded-xs pointer-events-none"
                      style={{ position: 'absolute', bottom: `calc(${faderPct}% - 8px)` }}
                    />
                    <input
                      type="range"
                      aria-label={`CH ${ch.index} fader`}
                      min={-48}
                      max={10}
                      step={0.5}
                      disabled={locked}
                      value={faderDb}
                      onChange={(e) =>
                        onUpdateChannel(ch.id, { faderDb: Number(e.target.value) })
                      }
                      className="absolute inset-0 w-full h-full opacity-0 cursor-ns-resize"
                      style={{ writingMode: 'vertical-lr', direction: 'rtl' }}
                    />
                  </div>
                </div>

                {/* dB LCD */}
                <div className="hw-lcd rounded px-1 py-0.5 text-center font-mono text-[10px] font-bold tabular-nums text-sky-300">
                  {ch.mute ? 'MUTED' : `${faderDb > 0 ? '+' : ''}${faderDb.toFixed(1)} dB`}
                </div>
              </div>
            );
          })}
        </div>

        {/* Fixed Right Master Bus Sum Strip */}
        <div className="w-[144px] shrink-0 rounded-xl border border-sky-500/45 bg-gradient-to-b from-[#0C192E] to-[#08101E] p-2.5 flex flex-col justify-between gap-2">
          <div className="text-center border-b border-slate-800 pb-1.5">
            <div className="flex items-center justify-center gap-1 font-mono text-[10px] font-black text-sky-300">
              <Volume2 className="w-3.5 h-3.5" />
              MASTER SUM
            </div>
            <div className="font-mono text-[8.5px] text-slate-400">Feeds Stage 3 DSP</div>
          </div>

          <div className="flex-1 flex items-center justify-center gap-3 py-2 rounded-lg bg-[#05080F] border border-slate-800">
            <div className="flex flex-col items-center gap-1">
              <SegmentedLedMeter
                levelDb={engineRunning ? postL : -96}
                peakDb={engineRunning ? postPeakL : -96}
                muted={!engineRunning}
                height={150}
                segments={18}
              />
              <span className="font-mono text-[9px] text-slate-400">L</span>
            </div>
            <div className="flex flex-col items-center gap-1">
              <SegmentedLedMeter
                levelDb={engineRunning ? postR : -96}
                peakDb={engineRunning ? postPeakR : -96}
                muted={!engineRunning}
                height={150}
                segments={18}
              />
              <span className="font-mono text-[9px] text-slate-400">R</span>
            </div>
          </div>

          <div className="hw-lcd rounded p-1.5 text-center font-mono">
            <div className="text-[11px] font-black text-emerald-300 tabular-nums">
              {engineRunning ? `${postL.toFixed(1)} dB` : 'STANDBY'}
            </div>
            <div className="text-[8.5px] text-slate-400">
              {telemetry.clippingEvents > 0 ? `${telemetry.clippingEvents} CLIPS` : 'CLIP FREE'}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};
