'use client';

import React, { useMemo } from 'react';
import { Activity, ArrowRight, Copy, RotateCcw } from 'lucide-react';
import type { EqBand, EqFilterType, OutputRailTelemetry, SpeakerZone } from '../types/audio.ts';
import { createDefaultOutputEqBands, normalizeSpeakerZone } from '../utils/outputRailDefaults.ts';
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

const BAND_COLORS = ['#38bdf8', '#10b981', '#f59e0b', '#a855f7', '#f43f5e'];
const GRID_FREQS = [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000];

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
  const bw = Math.max(0.25, 1.4 / Math.max(0.25, band.q));
  return band.gainDb * Math.exp(-(octDist * octDist) / (2 * bw * bw));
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
  const activeZone = useMemo(() => {
    const found = zones.find((z) => z.id === selectedZoneId) ?? zones[0];
    return found ? normalizeSpeakerZone(found) : null;
  }, [zones, selectedZoneId]);

  const svgWidth = 1160;
  const svgHeight = 200;

  const responsePath = useMemo(() => {
    if (!activeZone) return '';
    const bands = activeZone.eqBands || [];
    const pts: string[] = [];
    const steps = 140;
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
    <div className="h-full overflow-y-auto p-4 space-y-4 bg-[#060B14]">
      {/* Stage 4 Header */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 rounded-xl border border-emerald-500/40 bg-[#081715]">
        <div className="flex items-center gap-2.5">
          <Activity className="w-5 h-5 text-emerald-400" />
          <div>
            <div className="font-mono text-[10px] font-bold uppercase tracking-widest text-emerald-300">
              STAGE 4 OF 7 · INDEPENDENT PARAMETRIC EQ PER OUTPUT
            </div>
            <h2 className="font-mono text-base font-black text-white">
              {activeZone.name} — 5-Band Parametric Equalizer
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
            FLAT
          </button>
          <div className="flex items-center gap-1 bg-[#0B1220] border border-slate-700 rounded-lg px-2 py-1">
            <Copy className="w-3 h-3 text-slate-400" />
            <select
              aria-label="Copy EQ curve to another output"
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
            Stage 5: Crossover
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
              className={`p-2.5 rounded-xl border font-mono text-left transition-all cursor-pointer ${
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
                  {z.eqEnabled ? `${activeCuts} BANDS` : 'BYPASS'}
                </span>
              </div>
              <div className="text-xs font-bold text-white truncate mt-0.5">{z.name}</div>
              <div className="text-[9px] text-slate-400 mt-0.5">
                {engineRunning && zTele && Number.isFinite(zTele.rmsDb)
                  ? `OUT ${zTele.rmsDb.toFixed(1)} dBFS`
                  : z.role.toUpperCase()}
              </div>
            </button>
          );
        })}
      </div>

      {/* Interactive Parametric EQ Curve Display */}
      <div className="rounded-xl border border-emerald-500/30 bg-[#050C0D] p-3">
        <div className="flex items-center justify-between font-mono text-[10px] text-slate-400 mb-2 px-1">
          <span>FREQUENCY RESPONSE (20 Hz — 20 kHz · ±18 dB)</span>
          <span className="text-emerald-300 font-bold">
            {engineRunning && rt && Number.isFinite(rt.rmsDb)
              ? `LIVE RAIL: ${rt.rmsDb.toFixed(1)} dBFS`
              : activeZone.name}
          </span>
        </div>
        <svg viewBox={`0 0 ${svgWidth} ${svgHeight}`} className="w-full h-52 rounded-lg bg-[#03080A] border border-slate-800">
          {/* Horizontal dB grid lines */}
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
                <text x={6} y={y - 3} fill="#64748b" fontSize="9" fontFamily="monospace">
                  {db > 0 ? `+${db}` : db} dB
                </text>
              </g>
            );
          })}

          {/* Vertical frequency grid lines */}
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

          {/* Filled EQ Curve */}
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
                strokeWidth={2.6}
              />
            </>
          )}

          {/* Band Control Handle Dots */}
          {bands.map((b, idx) => {
            const cx = freqToX(b.frequency, svgWidth);
            const cy = gainToY(activeZone.eqEnabled && b.enabled ? b.gainDb : 0, svgHeight);
            const color = BAND_COLORS[idx % BAND_COLORS.length];
            return (
              <g key={b.id}>
                <circle
                  cx={cx}
                  cy={cy}
                  r={8}
                  fill="#050B10"
                  stroke={b.enabled && activeZone.eqEnabled ? color : '#475569'}
                  strokeWidth={2.2}
                />
                <text
                  x={cx}
                  y={cy + 3}
                  textAnchor="middle"
                  fill="#f8fafc"
                  fontSize="9"
                  fontWeight="bold"
                  fontFamily="monospace"
                >
                  {idx + 1}
                </text>
              </g>
            );
          })}
        </svg>
      </div>

      {/* 5 Hardware Parametric Band Strips */}
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-3">
        {bands.map((band, idx) => {
          const color = BAND_COLORS[idx % BAND_COLORS.length];
          return (
            <div
              key={band.id}
              className="rounded-xl border border-slate-800 bg-[#0A111E] p-3 flex flex-col gap-3"
            >
              <div className="flex items-center justify-between border-b border-slate-800 pb-2">
                <div className="flex items-center gap-1.5 font-mono text-[11px] font-black text-white">
                  <span
                    className="w-2.5 h-2.5 rounded-full"
                    style={{ backgroundColor: color }}
                  />
                  <span>
                    B{idx + 1} · {band.label}
                  </span>
                </div>
                <ConsolePushButton
                  label={band.enabled ? 'ON' : 'OFF'}
                  active={band.enabled}
                  tone="emerald"
                  disabled={locked || !activeZone.eqEnabled}
                  onClick={() => updateBand(idx, { enabled: !band.enabled })}
                />
              </div>

              <select
                aria-label={`Band ${idx + 1} filter type`}
                disabled={locked || !activeZone.eqEnabled || !band.enabled}
                value={band.type}
                onChange={(e) => updateBand(idx, { type: e.target.value as EqFilterType })}
                className="w-full bg-[#060A12] border border-slate-700 rounded px-2 py-1 font-mono text-[10px] text-emerald-200 focus:outline-none focus:border-emerald-400"
              >
                <option value="lowshelf">Low Shelf</option>
                <option value="peaking">Parametric Bell</option>
                <option value="highshelf">High Shelf</option>
              </select>

              <div className="grid grid-cols-3 gap-1 place-items-center">
                <RotaryKnob
                  label="FREQ"
                  value={band.frequency}
                  min={20}
                  max={20000}
                  step={band.frequency < 200 ? 5 : band.frequency < 1000 ? 10 : 50}
                  defaultValue={[80, 250, 1000, 3500, 10000][idx % 5]}
                  size={44}
                  accent="sky"
                  disabled={locked || !activeZone.eqEnabled || !band.enabled}
                  formatValue={(v) => (v >= 1000 ? `${(v / 1000).toFixed(1)}k` : `${Math.round(v)}`)}
                  onChange={(next) => updateBand(idx, { frequency: next })}
                />
                <RotaryKnob
                  label="GAIN"
                  value={band.gainDb}
                  min={-18}
                  max={18}
                  step={0.5}
                  defaultValue={0}
                  unit="dB"
                  size={44}
                  accent="emerald"
                  disabled={locked || !activeZone.eqEnabled || !band.enabled}
                  onChange={(next) => updateBand(idx, { gainDb: next })}
                />
                <RotaryKnob
                  label="Q"
                  value={band.q}
                  min={0.3}
                  max={10}
                  step={0.1}
                  defaultValue={1.0}
                  size={44}
                  accent="amber"
                  disabled={locked || !activeZone.eqEnabled || !band.enabled}
                  formatValue={(v) => v.toFixed(1)}
                  onChange={(next) => updateBand(idx, { q: next })}
                />
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
};
