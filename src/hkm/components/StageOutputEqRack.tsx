'use client';

import React, { useMemo, useState } from 'react';
import { Activity, ArrowRight, Copy, RotateCcw } from 'lucide-react';
import type { EqBand, EqFilterType, OutputRailTelemetry, SpeakerZone } from '../types/audio.ts';
import {
  OUTPUT_EQ_20_FREQUENCIES,
  createDefaultOutputEqBands,
  formatEqBandLabel,
  normalizeSpeakerZone,
} from '../utils/outputRailDefaults.ts';
import { ConsolePushButton, RotaryKnob } from './StudioControls.tsx';

export interface StageOutputEqRackProps {
  zones: SpeakerZone[];
  selectedZoneId: string;
  onSelectZone: (id: string) => void;
  onUpdateZone: (id: string, patch: Partial<SpeakerZone>) => void;
  outputRailTelemetry: Record<string, OutputRailTelemetry>;
  engineRunning: boolean;
  locked: boolean;
  onNextStage: () => void;
}

const GRID_FREQS = [20, 31, 50, 80, 125, 250, 500, 1000, 2000, 4000, 8000, 16000, 20000];

function freqToX(freq: number, width: number): number {
  const minLog = Math.log10(20);
  const maxLog = Math.log10(20000);
  const clamped = Math.max(20, Math.min(20000, freq));
  return ((Math.log10(clamped) - minLog) / (maxLog - minLog)) * width;
}

function gainToY(gainDb: number, height: number): number {
  const clamped = Math.max(-18, Math.min(18, gainDb));
  return height / 2 - (clamped / 18) * (height / 2 - 14);
}

function evaluateBandGainDb(band: EqBand, freq: number): number {
  if (!band.enabled || Math.abs(band.gainDb) < 0.01) return 0;
  const f0 = Math.max(20, band.frequency);
  if (band.type === 'lowshelf') {
    const ratio = freq / f0;
    return band.gainDb / (1 + Math.pow(ratio, 2.2));
  }
  if (band.type === 'highshelf') {
    const ratio = f0 / freq;
    return band.gainDb / (1 + Math.pow(ratio, 2.2));
  }
  const octDist = Math.log2(freq / f0);
  const bw = Math.max(0.18, 1.4 / Math.max(0.25, band.q));
  return band.gainDb * Math.exp(-(octDist * octDist) / (2 * bw * bw));
}

function bandZoneColor(idx: number): string {
  if (idx < 4) return '#38bdf8'; // Sub / Low (31–125 Hz)
  if (idx < 9) return '#10b981'; // Low-Mid (180–700 Hz)
  if (idx < 14) return '#f59e0b'; // Mid / Presence (1k–4k Hz)
  return '#a855f7'; // Brilliance / Air (5.6k–20k Hz)
}

export const StageOutputEqRack: React.FC<StageOutputEqRackProps> = ({
  zones,
  selectedZoneId,
  onSelectZone,
  onUpdateZone,
  outputRailTelemetry,
  engineRunning,
  locked,
  onNextStage,
}) => {
  const [selectedBandIdx, setSelectedBandIdx] = useState<number>(9); // 1 kHz default

  const activeZone = useMemo(() => {
    const found = zones.find((z) => z.id === selectedZoneId) ?? zones[0];
    return found ? normalizeSpeakerZone(found) : null;
  }, [zones, selectedZoneId]);

  const svgWidth = 1160;
  const svgHeight = 190;

  const responsePath = useMemo(() => {
    if (!activeZone) return '';
    const bands = activeZone.eqBands || [];
    const pts: string[] = [];
    const steps = 180;
    for (let i = 0; i <= steps; i++) {
      const t = i / steps;
      const freq = 20 * Math.pow(1000, t);
      const totalGain =
        activeZone.eqEnabled === false
          ? 0
          : bands.reduce((acc, b) => acc + evaluateBandGainDb(b, freq), 0);
      const x = t * svgWidth;
      const y = gainToY(totalGain, svgHeight);
      pts.push(`${i === 0 ? 'M' : 'L'} ${x.toFixed(1)} ${y.toFixed(1)}`);
    }
    return pts.join(' ');
  }, [activeZone]);

  if (!activeZone) return null;

  const bands = activeZone.eqBands || [];
  const safeBandIdx = Math.min(Math.max(0, selectedBandIdx), Math.max(0, bands.length - 1));
  const selectedBand = bands[safeBandIdx];
  const rt = outputRailTelemetry[activeZone.id];

  const updateBand = (bandIndex: number, patch: Partial<EqBand>) => {
    const nextBands = bands.map((b, idx) => (idx === bandIndex ? { ...b, ...patch } : b));
    onUpdateZone(activeZone.id, { eqBands: nextBands });
  };

  const handleFlatten = () => {
    onUpdateZone(activeZone.id, { eqBands: createDefaultOutputEqBands(activeZone.id) });
  };

  const handleCopyToOutput = (targetId: string) => {
    if (!targetId || targetId === activeZone.id) return;
    const cloned = bands.map((b, idx) => ({
      ...b,
      id: `${targetId}-eq-${idx + 1}`,
    }));
    onUpdateZone(targetId, { eqEnabled: activeZone.eqEnabled, eqBands: cloned });
  };

  return (
    <div className="h-full overflow-y-auto p-3.5 space-y-3 bg-[#060B14]">
      {/* Stage Header */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 rounded-xl border border-emerald-500/40 bg-[#081715]">
        <div className="flex items-center gap-2.5">
          <Activity className="w-5 h-5 text-emerald-400" />
          <div>
            <div className="font-mono text-[10px] font-bold uppercase tracking-widest text-emerald-300">
              STAGE 3 OF 6 · 20-BAND PRECISION PARAMETRIC EQ PER OUTPUT
            </div>
            <h2 className="font-mono text-base font-black text-white">
              {activeZone.name} — 20-Band Surgical Equalizer
            </h2>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 font-mono text-[10.5px]">
          <ConsolePushButton
            label={activeZone.eqEnabled ? 'EQ ACTIVE' : 'EQ BYPASSED'}
            active={activeZone.eqEnabled !== false}
            tone="emerald"
            disabled={locked}
            onClick={() => onUpdateZone(activeZone.id, { eqEnabled: !activeZone.eqEnabled })}
          />
          <button
            type="button"
            disabled={locked}
            onClick={handleFlatten}
            className="flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-slate-700 bg-[#0B1220] hover:bg-slate-800 text-slate-200 font-bold cursor-pointer disabled:opacity-40"
          >
            <RotateCcw className="w-3.5 h-3.5" />
            FLAT ALL 20
          </button>
          <div className="flex items-center gap-1 bg-[#0B1220] border border-slate-700 rounded-lg px-2 py-1">
            <Copy className="w-3 h-3 text-slate-400" />
            <select
              aria-label="Copy 20-Band EQ curve to another output"
              value=""
              disabled={locked}
              onChange={(e) => handleCopyToOutput(e.target.value)}
              className="bg-transparent text-slate-200 text-[10px] font-bold focus:outline-none cursor-pointer"
            >
              <option value="" className="bg-slate-900">
                Copy EQ to…
              </option>
              {zones
                .filter((z) => z.id !== activeZone.id)
                .map((z) => (
                  <option key={z.id} value={z.id} className="bg-slate-900">
                    {z.name}
                  </option>
                ))}
            </select>
          </div>
          <button
            type="button"
            onClick={onNextStage}
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-amber-600 hover:bg-amber-500 text-white font-bold cursor-pointer"
          >
            Stage 4: Crossover
            <ArrowRight className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* Independent Output Rail Selector Strip */}
      <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-5 gap-2">
        {zones.map((raw, idx) => {
          const z = normalizeSpeakerZone(raw);
          const isSelected = z.id === activeZone.id;
          const activeCuts = (z.eqBands || []).filter(
            (b) => b.enabled && Math.abs(b.gainDb) >= 0.1
          ).length;
          const zTele = outputRailTelemetry[z.id];
          return (
            <button
              key={z.id}
              type="button"
              onClick={() => onSelectZone(z.id)}
              className={`p-2 rounded-xl border font-mono text-left transition-all cursor-pointer ${
                isSelected
                  ? 'border-emerald-400 bg-emerald-950/40 shadow-[0_0_16px_rgba(16,185,129,0.22)]'
                  : 'border-slate-800 bg-[#0A111E] hover:border-slate-600'
              }`}
            >
              <div className="flex items-center justify-between text-[10px]">
                <span className="font-black text-emerald-300">OUT {idx + 1}</span>
                <span
                  className={`px-1.5 py-0.5 rounded text-[8.5px] font-bold ${
                    z.eqEnabled ? 'bg-emerald-900/60 text-emerald-200' : 'bg-slate-900 text-slate-500'
                  }`}
                >
                  {z.eqEnabled ? `${activeCuts}/20 ACTIVE` : 'BYPASS'}
                </span>
              </div>
              <div className="text-xs font-bold text-white truncate mt-0.5">{z.name}</div>
              <div className="text-[9px] text-slate-400 mt-0.5">
                {engineRunning && zTele && Number.isFinite(zTele.rmsDb)
                  ? `LIVE ${zTele.rmsDb.toFixed(1)} dBFS`
                  : z.role.toUpperCase()}
              </div>
            </button>
          );
        })}
      </div>

      {/* 20-Band Interactive SVG Frequency Response Graph */}
      <div className="rounded-xl border border-emerald-500/30 bg-[#050C0D] p-2.5">
        <div className="flex items-center justify-between font-mono text-[10px] text-slate-400 mb-1.5 px-1">
          <span>20-BAND PRECISION CURVE (31 Hz — 20 kHz · ±18 dB · Click any node to fine-tune Q &amp; Freq)</span>
          <span className="text-emerald-300 font-bold">
            {engineRunning && rt && Number.isFinite(rt.rmsDb)
              ? `LIVE RAIL: ${rt.rmsDb.toFixed(1)} dBFS`
              : activeZone.name}
          </span>
        </div>
        <svg viewBox={`0 0 ${svgWidth} ${svgHeight}`} className="w-full h-44 rounded-lg bg-[#03080A] border border-slate-800">
          {[-12, -6, 0, 6, 12].map((db) => {
            const y = gainToY(db, svgHeight);
            return (
              <g key={db}>
                <line
                  x1={0}
                  y1={y}
                  x2={svgWidth}
                  y2={y}
                  stroke={db === 0 ? '#334155' : '#112028'}
                  strokeWidth={db === 0 ? 1.4 : 1}
                  strokeDasharray={db === 0 ? undefined : '4 4'}
                />
                <text x={6} y={y - 3} fill="#64748b" fontSize="9.5" fontFamily="monospace">
                  {db > 0 ? `+${db}` : db} dB
                </text>
              </g>
            );
          })}

          {GRID_FREQS.map((f) => {
            const x = freqToX(f, svgWidth);
            return (
              <g key={f}>
                <line x1={x} y1={0} x2={x} y2={svgHeight} stroke="#112028" strokeWidth={1} />
                <text x={x + 3} y={svgHeight - 4} fill="#64748b" fontSize="9" fontFamily="monospace">
                  {f >= 1000 ? `${f / 1000}k` : f}
                </text>
              </g>
            );
          })}

          {responsePath && (
            <>
              <path
                d={`${responsePath} L ${svgWidth} ${svgHeight / 2} L 0 ${svgHeight / 2} Z`}
                fill={activeZone.eqEnabled ? 'rgba(16, 185, 129, 0.16)' : 'rgba(100,116,139,0.08)'}
              />
              <path
                d={responsePath}
                fill="none"
                stroke={activeZone.eqEnabled ? '#10b981' : '#64748b'}
                strokeWidth={2.4}
              />
            </>
          )}

          {/* 20 Clickable Band Control Nodes */}
          {bands.map((b, idx) => {
            const cx = freqToX(b.frequency, svgWidth);
            const cy = gainToY(activeZone.eqEnabled && b.enabled ? b.gainDb : 0, svgHeight);
            const color = bandZoneColor(idx);
            const isSelected = idx === safeBandIdx;
            const isModified = Math.abs(b.gainDb) >= 0.1;
            return (
              <g
                key={b.id}
                onClick={() => setSelectedBandIdx(idx)}
                className="cursor-pointer"
              >
                {isSelected && (
                  <circle
                    cx={cx}
                    cy={cy}
                    r={12}
                    fill="none"
                    stroke={color}
                    strokeWidth={1.5}
                    strokeOpacity={0.6}
                  />
                )}
                <circle
                  cx={cx}
                  cy={cy}
                  r={isSelected ? 7.5 : isModified ? 6 : 4.5}
                  fill={isSelected ? color : '#050B10'}
                  stroke={b.enabled && activeZone.eqEnabled ? color : '#475569'}
                  strokeWidth={isSelected ? 2 : 1.6}
                />
                {isSelected && (
                  <text
                    x={cx}
                    y={cy + 3}
                    textAnchor="middle"
                    fill="#020617"
                    fontSize="8.5"
                    fontWeight="bold"
                    fontFamily="monospace"
                  >
                    {idx + 1}
                  </text>
                )}
              </g>
            );
          })}
        </svg>
      </div>

      {/* 20 Precision Vertical Hardware EQ Fader Strips */}
      <div className="rounded-xl border border-slate-800 bg-[#080E1A] p-3 overflow-x-auto">
        <div className="min-w-[920px] grid grid-cols-[repeat(20,minmax(0,1fr))] gap-1">
          {bands.map((band, idx) => {
            const isSelected = idx === safeBandIdx;
            const color = bandZoneColor(idx);
            const gain = Number.isFinite(band.gainDb) ? band.gainDb : 0;
            const pct = Math.max(2, Math.min(98, ((gain + 18) / 36) * 100));
            const isEdited = Math.abs(gain) >= 0.1;

            return (
              <div
                key={band.id}
                onClick={() => setSelectedBandIdx(idx)}
                onDoubleClick={() => {
                  if (!locked) updateBand(idx, { gainDb: 0 });
                }}
                title={`Band ${idx + 1} (${formatEqBandLabel(Math.round(band.frequency))} Hz) · Double-click to reset to 0 dB`}
                className={`rounded-lg border px-1 py-1.5 flex flex-col items-center gap-1.5 cursor-pointer transition-all ${
                  isSelected
                    ? 'border-emerald-400 bg-emerald-950/35 shadow-[0_0_12px_rgba(16,185,129,0.2)]'
                    : 'border-slate-800/80 bg-[#0A111E] hover:border-slate-600'
                }`}
              >
                {/* Gain Readout */}
                <span
                  className={`font-mono text-[8.5px] font-bold tabular-nums ${
                    !band.enabled
                      ? 'text-slate-600 line-through'
                      : isEdited
                        ? 'text-emerald-300'
                        : 'text-slate-400'
                  }`}
                >
                  {gain > 0 ? `+${gain.toFixed(1)}` : gain.toFixed(1)}
                </span>

                {/* Vertical Precision Fader Track */}
                <div className="relative h-28 w-5 flex items-center justify-center">
                  {/* Center 0 dB tick */}
                  <div className="absolute left-0 right-0 top-1/2 h-px bg-slate-600/70 pointer-events-none" />
                  <div className="hw-fader-slot h-full w-1 rounded-full" />
                  {/* Active Fill Bar from Center */}
                  <div
                    className="absolute w-1 rounded-full pointer-events-none"
                    style={{
                      backgroundColor: band.enabled && activeZone.eqEnabled ? color : '#475569',
                      bottom: gain >= 0 ? '50%' : `${pct}%`,
                      height: `${Math.abs(pct - 50)}%`,
                    }}
                  />
                  {/* Fader Cap */}
                  <div
                    className="w-4 h-2.5 rounded-xs border border-white/40 pointer-events-none shadow-sm"
                    style={{
                      position: 'absolute',
                      bottom: `calc(${pct}% - 5px)`,
                      backgroundColor: isSelected ? color : '#1e293b',
                    }}
                  />
                  <input
                    type="range"
                    aria-label={`Band ${idx + 1} (${formatEqBandLabel(Math.round(band.frequency))} Hz) gain`}
                    min={-18}
                    max={18}
                    step={0.5}
                    disabled={locked || !activeZone.eqEnabled || !band.enabled}
                    value={gain}
                    onChange={(e) => updateBand(idx, { gainDb: Number(e.target.value) })}
                    className="absolute inset-0 w-full h-full opacity-0 cursor-ns-resize"
                    style={{ writingMode: 'vertical-lr', direction: 'rtl' }}
                  />
                </div>

                {/* Frequency Label */}
                <span
                  className="font-mono text-[8.5px] font-black"
                  style={{ color: isSelected ? color : '#94a3b8' }}
                >
                  {formatEqBandLabel(Math.round(band.frequency))}
                </span>
              </div>
            );
          })}
        </div>
      </div>

      {/* Selected Band Surgical Parametric Inspector */}
      {selectedBand && (
        <div className="rounded-xl border border-emerald-500/35 bg-[#09121B] px-4 py-3 flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-center gap-3">
            <span
              className="px-2.5 py-1 rounded font-mono text-xs font-black text-slate-950"
              style={{ backgroundColor: bandZoneColor(safeBandIdx) }}
            >
              BAND {safeBandIdx + 1} / 20
            </span>
            <div>
              <div className="font-mono text-xs font-bold text-white">
                {formatEqBandLabel(Math.round(selectedBand.frequency))} Hz Parametric Fine-Tune
              </div>
              <div className="font-mono text-[9.5px] text-slate-400">
                Adjust exact center frequency, bandwidth (Q), and filter shape for Band {safeBandIdx + 1}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-4">
            <div className="flex items-center gap-2">
              <select
                aria-label={`Selected Band ${safeBandIdx + 1} filter type`}
                disabled={locked || !activeZone.eqEnabled || !selectedBand.enabled}
                value={selectedBand.type}
                onChange={(e) =>
                  updateBand(safeBandIdx, { type: e.target.value as EqFilterType })
                }
                className="bg-[#060A12] border border-slate-700 rounded px-2.5 py-1.5 font-mono text-[10.5px] text-emerald-200 focus:outline-none focus:border-emerald-400"
              >
                <option value="lowshelf">Low Shelf</option>
                <option value="peaking">Parametric Bell</option>
                <option value="highshelf">High Shelf</option>
              </select>
              <ConsolePushButton
                label={selectedBand.enabled ? 'BAND ON' : 'BAND OFF'}
                active={selectedBand.enabled}
                tone="emerald"
                disabled={locked || !activeZone.eqEnabled}
                onClick={() => updateBand(safeBandIdx, { enabled: !selectedBand.enabled })}
              />
            </div>

            <RotaryKnob
              label="FREQ"
              value={selectedBand.frequency}
              min={20}
              max={20000}
              step={selectedBand.frequency < 200 ? 1 : selectedBand.frequency < 1000 ? 5 : 25}
              defaultValue={OUTPUT_EQ_20_FREQUENCIES[safeBandIdx] ?? 1000}
              size={48}
              accent="sky"
              disabled={locked || !activeZone.eqEnabled || !selectedBand.enabled}
              formatValue={(v) => formatEqBandLabel(Math.round(v))}
              onChange={(next) => updateBand(safeBandIdx, { frequency: next })}
            />
            <RotaryKnob
              label="GAIN"
              value={selectedBand.gainDb}
              min={-18}
              max={18}
              step={0.1}
              defaultValue={0}
              unit="dB"
              size={48}
              accent="emerald"
              disabled={locked || !activeZone.eqEnabled || !selectedBand.enabled}
              onChange={(next) => updateBand(safeBandIdx, { gainDb: next })}
            />
            <RotaryKnob
              label="Q WIDTH"
              value={selectedBand.q}
              min={0.3}
              max={14}
              step={0.1}
              defaultValue={safeBandIdx === 0 || safeBandIdx === 19 ? 0.71 : 2.2}
              size={48}
              accent="amber"
              disabled={locked || !activeZone.eqEnabled || !selectedBand.enabled}
              formatValue={(v) => v.toFixed(1)}
              onChange={(next) => updateBand(safeBandIdx, { q: next })}
            />

            <button
              type="button"
              disabled={locked}
              onClick={() =>
                updateBand(safeBandIdx, {
                  frequency: OUTPUT_EQ_20_FREQUENCIES[safeBandIdx] ?? 1000,
                  gainDb: 0,
                  q: safeBandIdx === 0 || safeBandIdx === 19 ? 0.71 : 2.2,
                  enabled: true,
                })
              }
              className="px-2.5 py-1.5 rounded-lg border border-slate-700 bg-[#0B1220] hover:bg-slate-800 text-slate-300 font-mono text-[10px] font-bold cursor-pointer disabled:opacity-40"
            >
              RESET BAND
            </button>
          </div>
        </div>
      )}
    </div>
  );
};
