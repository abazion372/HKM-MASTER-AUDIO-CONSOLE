'use client';

import React from 'react';
import { ArrowRight, Power, ShieldAlert, Volume2, VolumeX, Zap } from 'lucide-react';
import type { OutputRailTelemetry, SpeakerZone } from '../types/audio.ts';
import { normalizeSpeakerZone } from '../utils/outputRailDefaults.ts';
import { ConsolePushButton, RotaryKnob, SegmentedLedMeter } from './StudioControls.tsx';

export interface StageOutputAmpRackProps {
  zones: SpeakerZone[];
  selectedZoneId: string;
  onSelectZone: (id: string) => void;
  onUpdateZone: (id: string, patch: Partial<SpeakerZone>) => void;
  outputRailTelemetry: Record<string, OutputRailTelemetry>;
  engineRunning: boolean;
  locked: boolean;
  onNextStage: () => void;
}

export const StageOutputAmpRack: React.FC<StageOutputAmpRackProps> = ({
  zones,
  selectedZoneId,
  onSelectZone,
  onUpdateZone,
  outputRailTelemetry,
  engineRunning,
  locked,
  onNextStage,
}) => {
  return (
    <div className="h-full overflow-y-auto p-4 space-y-4 bg-[#060B14]">
      {/* Output amplifier rack header */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 rounded-xl border border-violet-500/40 bg-[#130B24]">
        <div className="flex items-center gap-2.5">
          <Zap className="w-5 h-5 text-violet-400" />
          <div>
            <div className="font-mono text-[10px] font-bold uppercase tracking-widest text-violet-300">
              OUTPUT AMPLIFIERS · LIMITER · DELAY · POLARITY
            </div>
            <h2 className="font-mono text-base font-black text-white">
              Power Amp Rack — Output Drive, Peak Limiters, Delay Alignment & Polarity
            </h2>
          </div>
        </div>

        <button
          type="button"
          onClick={onNextStage}
          className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-sky-600 hover:bg-sky-500 text-white font-mono text-[10.5px] font-bold cursor-pointer"
        >
          NEXT: PATCHBAY
          <ArrowRight className="w-3.5 h-3.5" />
        </button>
      </div>

      {/* Independent Rack-Mounted Power Amplifier Units */}
      <div className="space-y-3">
        {zones.map((rawZone, idx) => {
          const z = normalizeSpeakerZone(rawZone);
          const amp = z.amp!;
          const isSelected = z.id === selectedZoneId;
          const rt = outputRailTelemetry[z.id];
          const rms = engineRunning && rt && Number.isFinite(rt.rmsDb) ? rt.rmsDb : -96;
          const peak = engineRunning && rt && Number.isFinite(rt.peakDb) ? rt.peakDb : -96;
          const gr = engineRunning && rt && Number.isFinite(rt.limiterReductionDb) ? rt.limiterReductionDb : 0;
          const clipping = Boolean(engineRunning && rt?.clipping && !z.mute && !amp.standby);
          const distanceMeters = (z.delayMs * 0.343).toFixed(1);

          return (
            <div
              key={z.id}
              onClick={() => onSelectZone(z.id)}
              className={`rounded-xl border p-3.5 transition-all cursor-pointer ${
                isSelected
                  ? 'border-violet-400 bg-[#100D22] shadow-[0_0_20px_rgba(167,139,250,0.2)]'
                  : 'border-slate-800 bg-[#0A0F1D] hover:border-slate-700'
              }`}
            >
              <div className="grid grid-cols-1 lg:grid-cols-12 gap-4 items-center">
                {/* Amp Identity + Power / Mute / Polarity Switches */}
                <div className="lg:col-span-3 space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-1.5 font-mono text-[10px] font-black text-violet-300">
                        <span
                          className={`w-2.5 h-2.5 rounded-full ${
                            clipping
                              ? 'bg-rose-500 shadow-[0_0_8px_rgba(244,63,94,0.9)]'
                              : amp.standby
                                ? 'bg-amber-400'
                                : z.mute
                                  ? 'bg-rose-500'
                                  : 'bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]'
                          }`}
                        />
                        <span>AMP {idx + 1} · {z.role.toUpperCase()}</span>
                      </div>
                      <div className="font-mono text-sm font-black text-white truncate">
                        {z.name}
                      </div>
                    </div>
                    {clipping && (
                      <span className="px-1.5 py-0.5 rounded bg-rose-600 text-white font-mono text-[9px] font-black flex items-center gap-1">
                        <ShieldAlert className="w-3 h-3" />
                        CLIP
                      </span>
                    )}
                  </div>

                  <div className="grid grid-cols-3 gap-1.5">
                    <button
                      type="button"
                      disabled={locked}
                      onClick={(e) => {
                        e.stopPropagation();
                        onUpdateZone(z.id, { amp: { ...amp, standby: !amp.standby } });
                      }}
                      className={`flex items-center justify-center gap-1 py-1 rounded border font-mono text-[9.5px] font-bold cursor-pointer disabled:opacity-40 ${
                        amp.standby
                          ? 'bg-amber-600/30 border-amber-400 text-amber-200'
                          : 'bg-emerald-600/25 border-emerald-400/70 text-emerald-200'
                      }`}
                    >
                      <Power className="w-3 h-3" />
                      {amp.standby ? 'STBY' : 'PWR'}
                    </button>
                    <button
                      type="button"
                      disabled={locked}
                      onClick={(e) => {
                        e.stopPropagation();
                        onUpdateZone(z.id, { mute: !z.mute });
                      }}
                      className={`flex items-center justify-center gap-1 py-1 rounded border font-mono text-[9.5px] font-bold cursor-pointer disabled:opacity-40 ${
                        z.mute
                          ? 'bg-rose-600/80 border-rose-400 text-white'
                          : 'bg-[#070B14] border-slate-700 text-slate-300'
                      }`}
                    >
                      {z.mute ? <VolumeX className="w-3 h-3" /> : <Volume2 className="w-3 h-3" />}
                      {z.mute ? 'MUTED' : 'LIVE'}
                    </button>
                    <ConsolePushButton
                      label="Ø INV"
                      active={z.polarityInverted}
                      tone="amber"
                      disabled={locked}
                      onClick={() => onUpdateZone(z.id, { polarityInverted: !z.polarityInverted })}
                    />
                  </div>
                </div>

                {/* Rotary Amp Controls: Gain Drive, Limiter Ceiling, Time-Align Delay */}
                <div className="lg:col-span-5 flex flex-wrap items-center justify-around gap-3 py-2 px-3 rounded-lg bg-[#060912] border border-slate-800/80">
                  <RotaryKnob
                    label="AMP GAIN"
                    value={z.levelDb}
                    min={-48}
                    max={12}
                    step={0.5}
                    defaultValue={0}
                    unit="dB"
                    size={54}
                    accent="fuchsia"
                    disabled={locked}
                    onChange={(next) => onUpdateZone(z.id, { levelDb: next })}
                  />
                  <div className="flex flex-col items-center gap-1">
                    <RotaryKnob
                      label="LIMITER"
                      value={amp.limiterCeilingDb}
                      min={-24}
                      max={-0.2}
                      step={0.1}
                      defaultValue={-0.3}
                      unit="dBFS"
                      size={54}
                      accent="red"
                      disabled={locked || !amp.limiterEnabled}
                      onChange={(next) =>
                        onUpdateZone(z.id, {
                          limiterDb: next,
                          amp: { ...amp, limiterCeilingDb: next },
                        })
                      }
                    />
                    <div className="text-[8px] font-mono text-slate-500">
                      REL{' '}
                      {typeof amp.limiterReleaseMs === 'number' && Number.isFinite(amp.limiterReleaseMs)
                        ? Math.round(amp.limiterReleaseMs)
                        : 90}{' '}
                      ms
                    </div>
                    <input
                      type="range"
                      aria-label={`Limiter release for ${z.name}`}
                      min={35}
                      max={500}
                      step={5}
                      disabled={locked || !amp.limiterEnabled}
                      value={
                        typeof amp.limiterReleaseMs === 'number' && Number.isFinite(amp.limiterReleaseMs)
                          ? amp.limiterReleaseMs
                          : 90
                      }
                      onChange={(e) => {
                        e.stopPropagation();
                        onUpdateZone(z.id, {
                          amp: { ...amp, limiterReleaseMs: Number(e.target.value) },
                        });
                      }}
                      className="w-16 accent-rose-400 cursor-pointer disabled:opacity-40"
                    />
                    <button
                      type="button"
                      disabled={locked}
                      onClick={(e) => {
                        e.stopPropagation();
                        onUpdateZone(z.id, {
                          amp: { ...amp, limiterEnabled: !amp.limiterEnabled },
                        });
                      }}
                      className={`px-2 py-0.5 rounded font-mono text-[8.5px] font-bold border cursor-pointer ${
                        amp.limiterEnabled
                          ? 'bg-amber-500/25 border-amber-400/60 text-amber-200'
                          : 'bg-slate-900 border-slate-700 text-slate-500'
                      }`}
                    >
                      {amp.limiterEnabled ? 'PROTECT ON' : 'BYPASS'}
                    </button>
                  </div>
                  <div className="flex flex-col items-center gap-1">
                    <RotaryKnob
                      label="DELAY"
                      value={z.delayMs}
                      min={0}
                      max={2000}
                      step={1}
                      defaultValue={0}
                      unit="ms"
                      size={54}
                      accent="sky"
                      disabled={locked}
                      onChange={(next) =>
                        onUpdateZone(z.id, {
                          delayMs: next,
                          distanceMeters: Number((next * 0.343).toFixed(1)),
                        })
                      }
                    />
                    <div className="flex items-center gap-1">
                      <input
                        type="number"
                        min={0}
                        max={2000}
                        step={1}
                        disabled={locked}
                        value={Math.round(z.delayMs * 10) / 10}
                        onClick={(e) => e.stopPropagation()}
                        onChange={(e) => {
                          const raw = Number(e.target.value);
                          const clamped = Number.isFinite(raw)
                            ? Math.min(2000, Math.max(0, raw))
                            : 0;
                          onUpdateZone(z.id, {
                            delayMs: clamped,
                            distanceMeters: Number((clamped * 0.343).toFixed(1)),
                          });
                        }}
                        aria-label={`${z.name} intentional delay in milliseconds`}
                        title="Intentional speaker alignment delay (0–2000 ms)"
                        className="w-14 px-1 py-0.5 rounded bg-[#05080F] border border-sky-500/40 font-mono text-[9px] text-sky-200 text-center focus:outline-none focus:border-sky-400 disabled:opacity-40"
                      />
                      <span className="font-mono text-[8.5px] text-sky-300/80">
                        ≈ {distanceMeters} m
                      </span>
                    </div>
                  </div>
                </div>

                {/* Real-Time Output Meter + Limiter Gain Reduction + Wired Speaker Summary */}
                <div className="lg:col-span-4 flex items-center justify-between gap-3 px-3 py-2 rounded-lg bg-[#05080F] border border-slate-800">
                  <div className="flex items-center gap-2 shrink-0">
                    <SegmentedLedMeter
                      levelDb={z.mute || amp.standby ? -96 : rms}
                      peakDb={z.mute || amp.standby ? -96 : peak}
                      muted={z.mute || amp.standby || !engineRunning}
                      height={74}
                      segments={12}
                    />
                    <SegmentedLedMeter
                      levelDb={z.mute || amp.standby ? -96 : rms}
                      peakDb={z.mute || amp.standby ? -96 : peak}
                      muted={z.mute || amp.standby || !engineRunning}
                      height={74}
                      segments={12}
                    />
                  </div>

                  <div className="flex-1 min-w-0 font-mono space-y-1.5">
                    <div className="flex justify-between text-[10px]">
                      <span className="text-slate-400">OUTPUT</span>
                      <span className="text-emerald-300 font-bold tabular-nums">
                        {engineRunning && !z.mute && !amp.standby ? `${rms.toFixed(1)} dBFS` : 'IDLE'}
                      </span>
                    </div>
                    <div className="flex justify-between text-[10px]">
                      <span className="text-slate-400">LIM GR</span>
                      <span className={gr > 0.5 ? 'text-amber-300 font-bold' : 'text-slate-500'}>
                        -{gr.toFixed(1)} dB
                      </span>
                    </div>
                    <div className="h-1.5 rounded-full bg-slate-900 border border-slate-800 overflow-hidden">
                      <div
                        className="h-full bg-amber-400 transition-all duration-100"
                        style={{ width: `${Math.min(100, (gr / 18) * 100)}%` }}
                      />
                    </div>
                    <div className="text-[9px] text-sky-300/90 truncate pt-0.5">
                      {z.outputJackId || z.hardwareOutputId
                        ? 'PATCHBAY ROUTE'
                        : z.id === zones.find((zone) => zone.role === 'main-lr')?.id
                          ? 'FOLLOWS MAIN PA'
                          : 'UNPATCHED · METER ONLY'}
                    </div>
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
};
