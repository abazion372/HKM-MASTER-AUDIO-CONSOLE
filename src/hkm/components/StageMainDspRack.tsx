'use client';

import React from 'react';
import {
  Activity,
  ArrowRight,
  Cpu,
  Power,
  ShieldAlert,
  ShieldCheck,
  Sliders,
} from 'lucide-react';
import type { DspConfig, SignalTelemetry, SpeakerZone } from '../types/audio.ts';
import { ConsolePushButton, RotaryKnob } from './StudioControls.tsx';

export interface StageMainDspRackProps {
  dsp: DspConfig;
  zones: SpeakerZone[];
  telemetry: SignalTelemetry;
  engineRunning: boolean;
  locked: boolean;
  onUpdateDsp: (updater: (prev: DspConfig) => DspConfig) => void;
  onOpenFeedbackAnalyzer: () => void;
  onNextStage: () => void;
}

export const StageMainDspRack: React.FC<StageMainDspRackProps> = ({
  dsp,
  zones,
  telemetry,
  engineRunning,
  locked,
  onUpdateDsp,
  onOpenFeedbackAnalyzer,
  onNextStage,
}) => {
  const preRms = Number.isFinite(telemetry.preRmsDb) ? telemetry.preRmsDb : -96;
  const postRms = Number.isFinite(telemetry.postRmsDb) ? telemetry.postRmsDb : -96;
  const grDb = Number.isFinite(telemetry.gainReductionDb) ? telemetry.gainReductionDb : 0;

  return (
    <div className="h-full overflow-y-auto p-4 space-y-4 bg-[#060B14]">
      {/* Stage 3 Header */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 rounded-xl border border-indigo-500/40 bg-[#0B1226]">
        <div className="flex items-center gap-2.5">
          <Cpu className="w-5 h-5 text-indigo-400" />
          <div>
            <div className="font-mono text-[10px] font-bold uppercase tracking-widest text-indigo-300">
              STAGE 2 OF 6 · MAIN DSP PROCESSOR (SIGNAL MANAGEMENT)
            </div>
            <h2 className="font-mono text-base font-black text-white">
              Master Bus Dynamics, Clean Standby, Feedback Guard & Distribution
            </h2>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 font-mono text-[10.5px]">
          <div className="px-3 py-1.5 rounded-lg bg-[#050A14] border border-slate-800 flex items-center gap-3 text-[10px]">
            <span className="text-slate-400">
              IN: <strong className="text-sky-300">{engineRunning ? `${preRms.toFixed(1)} dB` : '--'}</strong>
            </span>
            <span className="text-slate-400">
              GR: <strong className="text-amber-300">{grDb.toFixed(1)} dB</strong>
            </span>
            <span className="text-slate-400">
              OUT: <strong className="text-emerald-300">{engineRunning ? `${postRms.toFixed(1)} dB` : '--'}</strong>
            </span>
          </div>

          <button
            type="button"
            disabled={locked}
            onClick={() => onUpdateDsp((prev) => ({ ...prev, bypassed: !prev.bypassed }))}
            className={`flex items-center gap-1.5 px-3 py-1.5 rounded-lg border font-bold cursor-pointer disabled:opacity-40 ${
              dsp.bypassed
                ? 'bg-amber-600/25 border-amber-400 text-amber-200'
                : 'bg-emerald-600/25 border-emerald-400 text-emerald-200'
            }`}
          >
            <Power className="w-3.5 h-3.5" />
            {dsp.bypassed ? 'DSP BYPASSED' : 'DSP ACTIVE'}
          </button>

          <button
            type="button"
            onClick={onNextStage}
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white font-bold cursor-pointer"
          >
            Stage 3: 20-Band EQ ({zones.length})
            <ArrowRight className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* 6 Hardware Rack Modules (2 Rows x 3 Cols) */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-3.5">
        {/* 1. INPUT TRIM, STEREO WIDTH & MASTER GAIN */}
        <div className="rounded-xl border border-slate-800 bg-[#0A111F] p-4 space-y-3">
          <div className="flex items-center justify-between border-b border-slate-800 pb-2">
            <span className="font-mono text-xs font-black uppercase text-sky-300 flex items-center gap-1.5">
              <Sliders className="w-3.5 h-3.5" />
              1 · Bus Trim & Imaging
            </span>
            <ConsolePushButton
              label="Ø POLARITY"
              active={dsp.polarityInverted}
              tone="amber"
              disabled={locked}
              onClick={() =>
                onUpdateDsp((prev) => ({ ...prev, polarityInverted: !prev.polarityInverted }))
              }
            />
          </div>
          <div className="flex items-center justify-around pt-1">
            <RotaryKnob
              label="IN TRIM"
              value={Number.isFinite(dsp.inputTrimDb) ? dsp.inputTrimDb : 0}
              min={-18}
              max={18}
              step={0.5}
              defaultValue={0}
              unit="dB"
              size={54}
              accent="sky"
              disabled={locked}
              onChange={(next) => onUpdateDsp((prev) => ({ ...prev, inputTrimDb: next }))}
            />
            <RotaryKnob
              label="WIDTH"
              value={Number.isFinite(dsp.stereoWidth) ? dsp.stereoWidth : 1}
              min={0}
              max={1.5}
              step={0.05}
              defaultValue={1}
              size={54}
              accent="emerald"
              disabled={locked}
              formatValue={(v) => `${Math.round(v * 100)}%`}
              onChange={(next) => onUpdateDsp((prev) => ({ ...prev, stereoWidth: next }))}
            />
            <RotaryKnob
              label="BUS OUT"
              value={
                typeof dsp.masterOutputGainDb === 'number' && Number.isFinite(dsp.masterOutputGainDb)
                  ? dsp.masterOutputGainDb
                  : 0
              }
              min={-24}
              max={12}
              step={0.5}
              defaultValue={0}
              unit="dB"
              size={54}
              accent="sky"
              disabled={locked}
              onChange={(next) => onUpdateDsp((prev) => ({ ...prev, masterOutputGainDb: next }))}
            />
          </div>
        </div>

        {/* 2. NOISE GATE & CLEAN STANDBY */}
        <div className="rounded-xl border border-slate-800 bg-[#0A111F] p-4 space-y-3">
          <div className="flex items-center justify-between border-b border-slate-800 pb-2">
            <span className="font-mono text-xs font-black uppercase text-cyan-300">
              2 · Bus Gate & Hum Clean
            </span>
            <ConsolePushButton
              label={dsp.gate.enabled ? 'GATE ON' : 'GATE OFF'}
              active={dsp.gate.enabled}
              tone="emerald"
              disabled={locked}
              onClick={() =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  gate: { ...prev.gate, enabled: !prev.gate.enabled },
                }))
              }
            />
          </div>
          <div className="flex items-center justify-around">
            <RotaryKnob
              label="THRESH"
              value={Number.isFinite(dsp.gate.thresholdDb) ? dsp.gate.thresholdDb : -50}
              min={-80}
              max={-10}
              step={1}
              defaultValue={-50}
              unit="dB"
              size={52}
              accent="sky"
              disabled={locked || !dsp.gate.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({ ...prev, gate: { ...prev.gate, thresholdDb: next } }))
              }
            />
            <RotaryKnob
              label="RANGE"
              value={Number.isFinite(dsp.gate.rangeDb) ? dsp.gate.rangeDb : -30}
              min={-80}
              max={0}
              step={1}
              defaultValue={-30}
              unit="dB"
              size={52}
              accent="amber"
              disabled={locked || !dsp.gate.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({ ...prev, gate: { ...prev.gate, rangeDb: next } }))
              }
            />
          </div>
          <div className="flex items-center justify-between gap-2 pt-2 border-t border-slate-800/80 font-mono text-[10px]">
            <span className="text-slate-400">Mains Hum Notch:</span>
            <div className="flex gap-1">
              {(['off', '50hz', '60hz'] as const).map((h) => (
                <button
                  key={h}
                  type="button"
                  disabled={locked}
                  onClick={() =>
                    onUpdateDsp((prev) => ({
                      ...prev,
                      cleanStandby: {
                        dcBlockerEnabled: prev.cleanStandby?.dcBlockerEnabled ?? true,
                        adaptiveStandbyGate: prev.cleanStandby?.adaptiveStandbyGate ?? true,
                        standbyGateThresholdDb: prev.cleanStandby?.standbyGateThresholdDb ?? -58,
                        mainsHumNotch: h,
                      },
                    }))
                  }
                  className={`px-2 py-0.5 rounded border uppercase font-bold cursor-pointer ${
                    (dsp.cleanStandby?.mainsHumNotch ?? 'off') === h
                      ? 'bg-cyan-600/35 border-cyan-400 text-white'
                      : 'bg-[#070B13] border-slate-800 text-slate-400'
                  }`}
                >
                  {h}
                </button>
              ))}
            </div>
          </div>
        </div>

        {/* 3. FEEDBACK GUARD, DE-ESSER & AUTO-PROTECTION */}
        <div className="rounded-xl border border-slate-800 bg-[#0A111F] p-4 space-y-3">
          <div className="flex items-center justify-between border-b border-slate-800 pb-2">
            <span className="font-mono text-xs font-black uppercase text-emerald-300 flex items-center gap-1.5">
              {telemetry.feedbackRisk.detected ? (
                <ShieldAlert className="w-4 h-4 text-rose-400 drop-shadow-[0_0_6px_rgba(251,113,133,0.75)]" />
              ) : (
                <ShieldCheck className="w-4 h-4 text-emerald-400" />
              )}
              3 · Feedback & De-Esser
            </span>
            <ConsolePushButton
              label={dsp.deEsser.enabled ? 'DE-ESS ON' : 'OFF'}
              active={dsp.deEsser.enabled}
              tone="emerald"
              disabled={locked}
              onClick={() =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  deEsser: { ...prev.deEsser, enabled: !prev.deEsser.enabled },
                }))
              }
            />
          </div>
          <div className="flex items-center justify-around">
            <RotaryKnob
              label="DE-ESS HZ"
              value={Number.isFinite(dsp.deEsser.frequencyHz) ? dsp.deEsser.frequencyHz : 6500}
              min={3000}
              max={10000}
              step={100}
              defaultValue={6500}
              unit="Hz"
              size={50}
              accent="emerald"
              disabled={locked || !dsp.deEsser.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({ ...prev, deEsser: { ...prev.deEsser, frequencyHz: next } }))
              }
            />
            <RotaryKnob
              label="THRESH"
              value={Number.isFinite(dsp.deEsser.thresholdDb) ? dsp.deEsser.thresholdDb : -22}
              min={-48}
              max={0}
              step={1}
              defaultValue={-22}
              unit="dB"
              size={50}
              accent="amber"
              disabled={locked || !dsp.deEsser.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({ ...prev, deEsser: { ...prev.deEsser, thresholdDb: next } }))
              }
            />
          </div>
          <div className="flex items-center justify-between gap-2 pt-2 border-t border-slate-800/80 font-mono text-[10px]">
            <span className={telemetry.feedbackRisk.detected ? 'text-rose-300 font-bold' : 'text-emerald-300'}>
              {telemetry.feedbackRisk.detected
                ? `RINGING @ ${Math.round(telemetry.feedbackRisk.frequencyHz || 0)} Hz`
                : 'Feedback Spectrum Clear'}
            </span>
            <button
              type="button"
              onClick={onOpenFeedbackAnalyzer}
              className="flex items-center gap-1 px-2 py-0.5 rounded bg-emerald-950/60 border border-emerald-500/40 text-emerald-200 hover:bg-emerald-900/60 font-bold cursor-pointer"
            >
              <Activity className="w-3 h-3" />
              RTA VIEW
            </button>
          </div>
        </div>

        {/* 4. MASTER BUS COMPRESSOR */}
        <div className="lg:col-span-2 rounded-xl border border-slate-800 bg-[#0A111F] p-4 space-y-3">
          <div className="flex items-center justify-between border-b border-slate-800 pb-2">
            <span className="font-mono text-xs font-black uppercase text-violet-300">
              4 · Master Bus Dynamics Compressor
            </span>
            <div className="flex items-center gap-2">
              <span className="font-mono text-[10px] text-amber-300 font-bold">
                GR: -{grDb.toFixed(1)} dB
              </span>
              <ConsolePushButton
                label={dsp.compressor.enabled ? 'COMP ON' : 'BYPASS'}
                active={dsp.compressor.enabled}
                tone="fuchsia"
                disabled={locked}
                onClick={() =>
                  onUpdateDsp((prev) => ({
                    ...prev,
                    compressor: { ...prev.compressor, enabled: !prev.compressor.enabled },
                  }))
                }
              />
            </div>
          </div>
          <div className="grid grid-cols-5 gap-2 place-items-center pt-1">
            <RotaryKnob
              label="THRESH"
              value={Number.isFinite(dsp.compressor.thresholdDb) ? dsp.compressor.thresholdDb : -18}
              min={-48}
              max={0}
              step={0.5}
              defaultValue={-18}
              unit="dB"
              size={52}
              accent="fuchsia"
              disabled={locked || !dsp.compressor.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  compressor: { ...prev.compressor, thresholdDb: next },
                }))
              }
            />
            <RotaryKnob
              label="RATIO"
              value={Number.isFinite(dsp.compressor.ratio) ? dsp.compressor.ratio : 3}
              min={1}
              max={12}
              step={0.2}
              defaultValue={3}
              size={52}
              accent="fuchsia"
              disabled={locked || !dsp.compressor.enabled}
              formatValue={(v) => `${v.toFixed(1)}:1`}
              onChange={(next) =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  compressor: { ...prev.compressor, ratio: next },
                }))
              }
            />
            <RotaryKnob
              label="ATTACK"
              value={Number.isFinite(dsp.compressor.attackMs) ? dsp.compressor.attackMs : 12}
              min={1}
              max={120}
              step={1}
              defaultValue={12}
              unit="ms"
              size={52}
              accent="sky"
              disabled={locked || !dsp.compressor.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  compressor: { ...prev.compressor, attackMs: next },
                }))
              }
            />
            <RotaryKnob
              label="RELEASE"
              value={Number.isFinite(dsp.compressor.releaseMs) ? dsp.compressor.releaseMs : 140}
              min={20}
              max={800}
              step={10}
              defaultValue={140}
              unit="ms"
              size={52}
              accent="sky"
              disabled={locked || !dsp.compressor.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  compressor: { ...prev.compressor, releaseMs: next },
                }))
              }
            />
            <RotaryKnob
              label="MAKEUP"
              value={Number.isFinite(dsp.compressor.makeupDb) ? dsp.compressor.makeupDb : 0}
              min={-6}
              max={18}
              step={0.5}
              defaultValue={0}
              unit="dB"
              size={52}
              accent="emerald"
              disabled={locked || !dsp.compressor.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  compressor: { ...prev.compressor, makeupDb: next },
                }))
              }
            />
          </div>
        </div>

        {/* 5. MASTER SAFETY LIMITER & BUS SPLITTER */}
        <div className="rounded-xl border border-amber-500/35 bg-[#0A111F] p-4 space-y-3">
          <div className="flex items-center justify-between border-b border-slate-800 pb-2">
            <span className="font-mono text-xs font-black uppercase text-amber-300">
              5 · Master Safety Limiter
            </span>
            <ConsolePushButton
              label={dsp.limiter.enabled ? 'LIMITER ON' : 'OFF'}
              active={dsp.limiter.enabled}
              tone="amber"
              disabled={locked}
              onClick={() =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  limiter: { ...prev.limiter, enabled: !prev.limiter.enabled },
                }))
              }
            />
          </div>
          <div className="flex items-center justify-around pt-1">
            <RotaryKnob
              label="CEILING"
              value={Number.isFinite(dsp.limiter.ceilingDb) ? dsp.limiter.ceilingDb : -1}
              min={-12}
              max={0}
              step={0.2}
              defaultValue={-1}
              unit="dB"
              size={54}
              accent="red"
              disabled={locked || !dsp.limiter.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  limiter: { ...prev.limiter, ceilingDb: next },
                }))
              }
            />
            <RotaryKnob
              label="RELEASE"
              value={Number.isFinite(dsp.limiter.releaseMs) ? dsp.limiter.releaseMs : 80}
              min={10}
              max={500}
              step={10}
              defaultValue={80}
              unit="ms"
              size={54}
              accent="amber"
              disabled={locked || !dsp.limiter.enabled}
              onChange={(next) =>
                onUpdateDsp((prev) => ({
                  ...prev,
                  limiter: { ...prev.limiter, releaseMs: next },
                }))
              }
            />
          </div>
          <div className="px-2.5 py-1.5 rounded bg-indigo-950/40 border border-indigo-500/30 font-mono text-[9.5px] text-indigo-200 text-center">
            Clean Master Bus splits identically to <strong>{zones.length} Independent Outputs</strong> ➔ Stage 3 (20-Band EQ)
          </div>
        </div>
      </div>
    </div>
  );
};
