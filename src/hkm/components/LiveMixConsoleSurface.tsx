import React, { useState } from 'react';
import { Lock, Plus, RotateCcw, Save, ShieldCheck, Unlock, VolumeX } from 'lucide-react';
import type {
  DspConfig,
  InputChannel,
  SignalTelemetry,
  SpeakerZone,
} from '../types/audio.ts';
import { RotaryKnob, SegmentedLedMeter } from './StudioControls.tsx';
import { PrecisionVerticalFader } from './PrecisionVerticalFader.tsx';

interface LiveMixConsoleSurfaceProps {
  channels: InputChannel[];
  selectedChannelId: string;
  onSelectChannel?: (id: string) => void;
  onUpdateChannel: (id: string, patch: Partial<InputChannel>) => void;
  onAddChannel?: (name?: string, role?: string) => void;
  dsp: DspConfig;
  telemetry: SignalTelemetry;
  zones: SpeakerZone[];
  onUpdateZone?: (id: string, patch: Partial<SpeakerZone>) => void;
  emergencyMuted?: boolean;
  locked?: boolean;
  onClearAllSolos?: () => void;
  onClearAllMutes?: () => void;
  onSaveScene?: () => void;
  onToggleLock?: () => void;
  onOpenProcessorPhase?: (channelId: string, phase: 'phase-1-stage' | 'phase-2-filters' | 'phase-3-peq' | 'phase-4-dynamics') => void;
}

export const LiveMixConsoleSurface: React.FC<LiveMixConsoleSurfaceProps> = ({
  channels,
  selectedChannelId,
  onSelectChannel,
  onUpdateChannel,
  onAddChannel,
  dsp,
  telemetry,
  zones,
  onUpdateZone,
  emergencyMuted = false,
  locked = false,
  onClearAllSolos,
  onClearAllMutes,
  onSaveScene,
  onToggleLock,
  onOpenProcessorPhase,
}) => {
  const [bankPage, setBankPage] = useState<0 | 1>(0);
  const bankChannels = channels.slice(bankPage * 8, bankPage * 8 + 8);
  const hasBank2 = channels.length > 8;

  const mainLDb = telemetry.isRunning && !emergencyMuted ? telemetry.postLRmsDb : -96;
  const mainRDb = telemetry.isRunning && !emergencyMuted ? telemetry.postRRmsDb : -96;
  const isClipping = telemetry.isRunning && telemetry.postPeakDb >= -0.8;

  return (
    <div className="h-full min-h-0 flex flex-col gap-2 overflow-y-auto pr-0.5 select-none">
      {/* =====================================================================
          1. 8-CHANNEL SIDE-BY-SIDE LIVE MIXER BANK
          ===================================================================== */}
      <div className="relative rounded-lg hw-deck p-2.5 shrink-0">
        <span className="hw-screw top-1.5 left-1.5" aria-hidden="true" />
        <span className="hw-screw top-1.5 right-1.5" aria-hidden="true" />

        {/* Bank Header */}
        <div className="flex flex-wrap items-center justify-between gap-2 pb-2 mb-2 border-b border-slate-800/90 px-3">
          <div className="flex items-center gap-2.5">
            <span className="font-mono text-[11px] font-bold uppercase tracking-wider text-white">
              8-CHANNEL LIVE MIXER
            </span>
            <span className="font-mono text-[9px] text-slate-400">
              {bankChannels.length} STRIPS ACTIVE
            </span>
          </div>

          <div className="flex items-center gap-1.5 font-mono text-[9.5px]">
            <button
              type="button"
              onClick={() => setBankPage(0)}
              className={`px-2 py-0.5 rounded hw-key cursor-pointer ${
                bankPage === 0 ? '!bg-none !bg-sky-600 !border-sky-400 !text-white font-bold' : ''
              }`}
            >
              CH 1–8
            </button>
            {hasBank2 && (
              <button
                type="button"
                onClick={() => setBankPage(1)}
                className={`px-2 py-0.5 rounded hw-key cursor-pointer ${
                  bankPage === 1 ? '!bg-none !bg-sky-600 !border-sky-400 !text-white font-bold' : ''
                }`}
              >
                CH 9–16
              </button>
            )}
            {onAddChannel && channels.length < 16 && (
              <button
                type="button"
                disabled={locked}
                onClick={() => onAddChannel()}
                className="px-2 py-0.5 rounded hw-key hover:!border-sky-400/60 !text-sky-300 flex items-center gap-1 cursor-pointer disabled:opacity-45"
              >
                <Plus className="w-3 h-3" />
                <span>ADD CH</span>
              </button>
            )}
          </div>
        </div>

        {/* Side-by-Side Hardware Strips */}
        <div className="grid grid-cols-4 lg:grid-cols-8 gap-1.5">
          {bankChannels.map((ch, idx) => {
            const globalIdx = bankPage * 8 + idx;
            const liveCh = telemetry.isRunning ? telemetry.channelLevels?.[globalIdx] : undefined;
            const chRms = liveCh && !ch.mute ? liveCh.rmsDb : -96;
            const chPeak = liveCh && !ch.mute ? liveCh.peakDb : -96;
            const isSelected = ch.id === selectedChannelId;

            return (
              <div
                key={ch.id}
                onClick={() => onSelectChannel?.(ch.id)}
                className={`rounded-md border p-1.5 flex flex-col items-center gap-1.5 transition cursor-pointer ${
                  isSelected
                    ? 'border-sky-400/85 bg-gradient-to-b from-[#132033] to-[#0B121D] shadow-[0_0_12px_rgba(56,189,248,0.2)]'
                    : 'border-[#2B3748] bg-gradient-to-b from-[#121923] to-[#0A0F16] hover:border-[#41536B]'
                }`}
              >
                {/* Strip Number & Scribble Strip */}
                <div className="w-full flex items-center justify-between gap-1 px-0.5 font-mono">
                  <span className="px-1 py-0.2 rounded bg-[#070B11] border border-slate-700 text-[9px] font-bold text-sky-300">
                    {ch.index}
                  </span>
                  <span
                    className="hw-lamp"
                    data-on={ch.mute ? 'red' : ch.solo ? 'amber' : ch.hardwareInputId ? 'green' : undefined}
                    style={{ width: 5, height: 5 }}
                    aria-hidden="true"
                  />
                </div>
                <div
                  className="w-full px-1 py-0.5 rounded bg-[#070B11] border border-slate-800 text-center font-mono text-[9.5px] font-bold text-slate-100 truncate"
                  title={`${ch.name} (${ch.hardwareInputLabel || 'Open Slot'})`}
                >
                  {ch.name}
                </div>

                {/* Dual Rotary Encoders: GAIN + PAN */}
                <div className="w-full grid grid-cols-2 gap-1 place-items-center py-0.5">
                  <RotaryKnob
                    label="GAIN"
                    value={ch.gainDb}
                    min={0}
                    max={60}
                    step={1}
                    defaultValue={24}
                    unit="dB"
                    size={28}
                    accent="amber"
                    onChange={(v) => !locked && onUpdateChannel(ch.id, { gainDb: v })}
                  />
                  <RotaryKnob
                    label="PAN"
                    value={ch.pan}
                    min={-100}
                    max={100}
                    step={5}
                    defaultValue={0}
                    unit=""
                    size={28}
                    accent="sky"
                    onChange={(v) => !locked && onUpdateChannel(ch.id, { pan: v })}
                  />
                </div>

                {/* Tactile MUTE & SOLO Keys */}
                <div className="w-full grid grid-cols-2 gap-1 font-mono text-[8.5px] font-bold">
                  <button
                    type="button"
                    disabled={locked}
                    onClick={(e) => {
                      e.stopPropagation();
                      onUpdateChannel(ch.id, { mute: !ch.mute });
                    }}
                    className={`py-1 rounded border cursor-pointer disabled:opacity-45 transition ${
                      ch.mute
                        ? 'bg-rose-600 border-rose-300 text-white shadow-[0_0_8px_rgba(244,63,94,0.6)]'
                        : 'bg-[#101722] border-slate-700 text-slate-400 hover:text-white'
                    }`}
                  >
                    MUTE
                  </button>
                  <button
                    type="button"
                    disabled={locked}
                    onClick={(e) => {
                      e.stopPropagation();
                      onUpdateChannel(ch.id, { solo: !ch.solo });
                    }}
                    className={`py-1 rounded border cursor-pointer disabled:opacity-45 transition ${
                      ch.solo
                        ? 'bg-emerald-500 border-emerald-200 text-slate-950 shadow-[0_0_8px_rgba(16,185,129,0.6)]'
                        : 'bg-[#101722] border-slate-700 text-slate-400 hover:text-white'
                    }`}
                  >
                    SOLO
                  </button>
                </div>

                {/* Dual Vertical LED Meter + Motorized Fader */}
                <div className="w-full flex items-center justify-center gap-1.5 py-1 px-1 rounded bg-[#06090F] border border-slate-800/90">
                  <SegmentedLedMeter
                    levelDb={chRms}
                    peakDb={chPeak}
                    muted={ch.mute || !telemetry.isRunning}
                    height={118}
                    segments={14}
                  />
                  <PrecisionVerticalFader
                    valueDb={ch.faderDb}
                    minDb={-60}
                    maxDb={12}
                    disabled={locked}
                    heightPx={118}
                    onChange={(nextDb) => onUpdateChannel(ch.id, { faderDb: nextDb })}
                  />
                </div>

                {/* Fader dB Readout */}
                <div className="w-full hw-lcd px-1 py-0.5 rounded text-center font-mono text-[9px] font-bold tabular-nums text-sky-300">
                  {ch.mute ? 'MUTED' : `${ch.faderDb > 0 ? '+' : ''}${ch.faderDb.toFixed(1)} dB`}
                </div>
              </div>
            );
          })}
        </div>
      </div>

      {/* =====================================================================
          2. 3-BAY HARDWARE SUB-DECK: INPUT ROUTING | LIVE OUTPUTS | PROCESSING OVERVIEW
          ===================================================================== */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-2 shrink-0">
        {/* BAY 1: INPUT ROUTING */}
        <div className="lg:col-span-4 rounded-lg border border-slate-800 bg-[#0B1018] p-2.5 flex flex-col gap-1.5">
          <div className="flex items-center justify-between border-b border-slate-800 pb-1 font-mono">
            <span className="text-[10px] font-bold uppercase tracking-wider hw-engraved">
              INPUT ROUTING
            </span>
            <span className="text-[9px] text-slate-400">{channels.filter((c) => c.hardwareInputId).length} PATCHED</span>
          </div>
          <div className="space-y-1 max-h-[152px] overflow-y-auto pr-0.5 font-mono text-[9.5px]">
            {bankChannels.map((ch) => (
              <div
                key={`in-map-${ch.id}`}
                onClick={() => onSelectChannel?.(ch.id)}
                className="px-2 py-1 rounded bg-[#070A10] border border-slate-800/80 flex items-center justify-between gap-2 cursor-pointer hover:border-sky-500/40"
              >
                <div className="flex items-center gap-1.5 min-w-0">
                  <span
                    className="hw-lamp"
                    data-on={ch.hardwareInputId ? 'green' : undefined}
                    style={{ width: 5, height: 5 }}
                    aria-hidden="true"
                  />
                  <span className="text-slate-200 truncate">{ch.name}</span>
                </div>
                <span className="px-1.5 py-0.5 rounded bg-slate-800/90 border border-slate-700 text-sky-300 font-bold shrink-0">
                  CH {ch.index}
                </span>
              </div>
            ))}
          </div>
        </div>

        {/* BAY 2: LIVE OUTPUTS */}
        <div className="lg:col-span-4 rounded-lg border border-slate-800 bg-[#0B1018] p-2.5 flex flex-col gap-1.5">
          <div className="flex items-center justify-between border-b border-slate-800 pb-1 font-mono">
            <span className="text-[10px] font-bold uppercase tracking-wider hw-engraved">
              LIVE OUTPUTS
            </span>
            <span className="text-[9px] text-emerald-400 font-bold">
              {zones.filter((z) => !z.mute).length}/{zones.length} ACTIVE
            </span>
          </div>
          <div className="space-y-1 max-h-[152px] overflow-y-auto pr-0.5 font-mono text-[9.5px]">
            {zones.map((z) => {
              const zoneActive = !z.mute && !emergencyMuted;
              const pct = zoneActive && telemetry.isRunning
                ? Math.max(8, Math.min(100, ((telemetry.postRmsDb + z.levelDb + 54) / 54) * 100))
                : 0;
              return (
                <div
                  key={`out-row-${z.id}`}
                  className="px-2 py-1 rounded bg-[#070A10] border border-slate-800/80 flex items-center justify-between gap-2"
                >
                  <div className="flex items-center gap-1.5 min-w-0 flex-1">
                    <span
                      className="hw-lamp"
                      data-on={zoneActive ? 'green' : 'red'}
                      style={{ width: 5, height: 5 }}
                      aria-hidden="true"
                    />
                    <span className="text-slate-200 truncate">{z.name}</span>
                  </div>
                  <div className="w-16 h-1.5 rounded-full bg-[#04060A] border border-slate-800 overflow-hidden shrink-0">
                    <div
                      className="h-full bg-gradient-to-r from-sky-400 to-emerald-400"
                      style={{ width: `${pct}%` }}
                    />
                  </div>
                  {onUpdateZone && (
                    <button
                      type="button"
                      disabled={locked}
                      onClick={() => onUpdateZone(z.id, { mute: !z.mute })}
                      className={`px-1.5 py-0.5 rounded text-[8.5px] font-bold border cursor-pointer disabled:opacity-45 shrink-0 ${
                        zoneActive
                          ? 'bg-emerald-500/20 border-emerald-500/50 text-emerald-300'
                          : 'bg-rose-950/40 border-rose-500/50 text-rose-300'
                      }`}
                    >
                      {zoneActive ? 'ON' : 'MUTE'}
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>

        {/* BAY 3: PROCESSING OVERVIEW MATRIX */}
        <div className="lg:col-span-4 rounded-lg border border-slate-800 bg-[#0B1018] p-2.5 flex flex-col gap-1.5">
          <div className="flex items-center justify-between border-b border-slate-800 pb-1 font-mono">
            <span className="text-[10px] font-bold uppercase tracking-wider hw-engraved">
              PROCESSING OVERVIEW
            </span>
            <span className="text-[9px] text-slate-400">HPF · EQ · COMP · GATE · FX</span>
          </div>
          <div className="space-y-1 max-h-[152px] overflow-y-auto pr-0.5 font-mono text-[9px]">
            {bankChannels.map((ch) => {
              const hasEq = dsp.eqBands.some((b) => b.enabled) || ch.eqLowDb !== 0 || ch.eqMidDb !== 0 || ch.eqHighDb !== 0;
              const hasComp = dsp.compressor.enabled;
              const hasGate = dsp.gate.enabled;
              const hasFx = Boolean(ch.fx?.reverbEnabled || ch.fx?.delayEnabled || ch.fx?.driveEnabled);
              return (
                <div
                  key={`proc-row-${ch.id}`}
                  onClick={() => onOpenProcessorPhase?.(ch.id, 'phase-3-peq')}
                  className="px-2 py-1 rounded bg-[#070A10] border border-slate-800/80 grid grid-cols-12 items-center gap-1 cursor-pointer hover:border-sky-500/40"
                >
                  <span className="col-span-5 text-slate-200 truncate">
                    {ch.index} · {ch.name}
                  </span>
                  <span className="col-span-1 text-center text-slate-400">{ch.hpfHz}</span>
                  <span
                    className={`col-span-2 h-1.5 rounded-full ${hasEq ? 'bg-emerald-400' : 'bg-slate-700'}`}
                    title="Parametric EQ"
                  />
                  <span
                    className={`col-span-2 h-1.5 rounded-full ${hasComp ? 'bg-amber-400' : 'bg-slate-700'}`}
                    title="Compressor"
                  />
                  <span
                    className={`col-span-1 h-1.5 rounded-full ${hasGate ? 'bg-sky-400' : 'bg-slate-700'}`}
                    title="Gate"
                  />
                  <span
                    className={`col-span-1 h-1.5 rounded-full ${hasFx ? 'bg-fuchsia-400' : 'bg-slate-700'}`}
                    title="Channel FX"
                  />
                </div>
              );
            })}
          </div>
        </div>
      </div>

      {/* =====================================================================
          3. BOTTOM CONSOLE RAIL: SYSTEM STATUS | LIVE MIX SUMMARY | QUICK ACTIONS
          ===================================================================== */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-2 shrink-0">
        {/* SYSTEM STATUS */}
        <div className="lg:col-span-4 rounded-lg border border-slate-800 bg-[#0B1018] px-3 py-2 flex items-center justify-between gap-2 font-mono text-[9.5px]">
          <span className="hw-engraved uppercase font-bold">SYSTEM</span>
          <div className="flex items-center gap-2.5 flex-wrap">
            {[
              { label: 'ONLINE', on: 'green' as const },
              { label: 'DSP', on: dsp.bypassed ? ('amber' as const) : ('green' as const) },
              { label: 'NET', on: 'green' as const },
              { label: 'PWR', on: telemetry.isRunning ? ('green' as const) : ('cyan' as const) },
            ].map((s) => (
              <span key={s.label} className="flex items-center gap-1 text-slate-300">
                <span className="hw-lamp" data-on={s.on} style={{ width: 5, height: 5 }} aria-hidden="true" />
                <span>{s.label}</span>
              </span>
            ))}
          </div>
        </div>

        {/* LIVE MIX SUMMARY */}
        <div className="lg:col-span-4 rounded-lg border border-slate-800 bg-[#0B1018] px-3 py-2 flex items-center justify-between gap-2 font-mono">
          <div className="flex items-center gap-3 tabular-nums">
            <div>
              <span className="text-[8px] text-slate-500 block">MAIN L</span>
              <span className="text-xs font-bold text-white">
                {mainLDb > -90 ? `${mainLDb.toFixed(1)} dB` : '--.- dB'}
              </span>
            </div>
            <div>
              <span className="text-[8px] text-slate-500 block">MAIN R</span>
              <span className="text-xs font-bold text-white">
                {mainRDb > -90 ? `${mainRDb.toFixed(1)} dB` : '--.- dB'}
              </span>
            </div>
          </div>
          <span
            className={`px-2 py-0.5 rounded font-mono text-[9px] font-bold border ${
              emergencyMuted
                ? 'bg-rose-600/30 border-rose-400 text-rose-200'
                : isClipping
                  ? 'bg-amber-500/25 border-amber-400 text-amber-200'
                  : 'bg-emerald-500/20 border-emerald-400/60 text-emerald-300'
            }`}
          >
            {emergencyMuted ? 'PA MUTED' : isClipping ? 'LIMITING' : 'CLIP FREE'}
          </span>
        </div>

        {/* QUICK ACTIONS */}
        <div className="lg:col-span-4 rounded-lg border border-slate-800 bg-[#0B1018] px-2.5 py-1.5 flex items-center justify-between gap-1.5 font-mono text-[9px]">
          <button
            type="button"
            disabled={locked || !onClearAllSolos}
            onClick={onClearAllSolos}
            className="flex-1 py-1 px-1.5 rounded hw-key flex items-center justify-center gap-1 cursor-pointer disabled:opacity-45"
          >
            <RotateCcw className="w-3 h-3 text-amber-300" />
            <span>CLR SOLO</span>
          </button>
          <button
            type="button"
            disabled={locked || !onClearAllMutes}
            onClick={onClearAllMutes}
            className="flex-1 py-1 px-1.5 rounded hw-key flex items-center justify-center gap-1 cursor-pointer disabled:opacity-45"
          >
            <VolumeX className="w-3 h-3 text-rose-300" />
            <span>UNMUTE</span>
          </button>
          <button
            type="button"
            disabled={!onSaveScene}
            onClick={onSaveScene}
            className="flex-1 py-1 px-1.5 rounded hw-key flex items-center justify-center gap-1 cursor-pointer disabled:opacity-45"
          >
            <Save className="w-3 h-3 text-sky-300" />
            <span>SCENE</span>
          </button>
          <button
            type="button"
            disabled={!onToggleLock}
            onClick={onToggleLock}
            className={`flex-1 py-1 px-1.5 rounded hw-key flex items-center justify-center gap-1 cursor-pointer ${
              locked ? '!bg-none !bg-amber-500 !border-amber-300 !text-slate-950 font-bold' : ''
            }`}
          >
            {locked ? <Lock className="w-3 h-3" /> : <Unlock className="w-3 h-3 text-emerald-300" />}
            <span>{locked ? 'LOCKED' : 'LOCK'}</span>
          </button>
        </div>
      </div>
    </div>
  );
};
