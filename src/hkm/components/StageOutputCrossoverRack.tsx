'use client';

import React, { useMemo } from 'react';
import { ArrowRight, GitBranch } from 'lucide-react';
import type {
  CrossoverSlopeType,
  OutputCrossoverConfig,
  SpeakerZone,
} from '../types/audio.ts';
import { CROSSOVER_SLOPES, normalizeSpeakerZone } from '../utils/outputRailDefaults.ts';
import { ConsolePushButton, RotaryKnob } from './StudioControls.tsx';

export interface StageOutputCrossoverRackProps {
  zones: SpeakerZone[];
  selectedZoneId: string;
  onSelectZone: (id: string) => void;
  onUpdateZone: (id: string, patch: Partial<SpeakerZone>) => void;
  locked: boolean;
  onNextStage: () => void;
}

const RAIL_COLORS = ['#38bdf8', '#f59e0b', '#10b981', '#a855f7', '#f43f5e', '#22d3ee'];
const GRID_FREQS = [20, 40, 80, 120, 250, 500, 1000, 2500, 5000, 10000, 20000];

function freqToX(freq: number, width: number): number {
  const minLog = Math.log10(20);
  const maxLog = Math.log10(20000);
  const clamped = Math.max(20, Math.min(20000, freq));
  return ((Math.log10(clamped) - minLog) / (maxLog - minLog)) * width;
}

/** Slope steepness (dB/oct) of the full engine crossover library. */
const SLOPE_ORDER_DB: Record<CrossoverSlopeType, number> = {
  BW6: 6, LR12: 12, BW12: 12, BS12: 12, BW18: 18, BS18: 18,
  LR24: 24, BW24: 24, BS24: 24, LR36: 36, BW36: 36, BS36: 36,
  LR48: 48, BW48: 48, BS48: 48,
};

function sectionDb(kind: 'highpass' | 'lowpass', slope: CrossoverSlopeType, freq: number, cutoff: number): number {
  const ratio = kind === 'lowpass' ? freq / cutoff : cutoff / freq;
  // Generalized n-th order magnitude model (n = slope order / 6 dB/oct).
  const n = Math.max(1, Math.round((SLOPE_ORDER_DB[slope] || 24) / 6));
  const rn = Math.pow(ratio, n);
  const r2n = rn * rn;
  return kind === 'lowpass'
    ? -10 * Math.log10(1 + r2n)
    : 10 * Math.log10(Math.max(1e-12, r2n / (1 + r2n)));
}

function evalCrossoverDb(xover: OutputCrossoverConfig, freq: number): number {
  if (!xover.enabled) return 0;
  if (xover.hpfEnabled && xover.lpfEnabled && xover.hpfHz >= xover.lpfHz) return -36;
  let magDb = 0;
  if (xover.hpfEnabled) {
    const fc = Math.max(20, xover.hpfHz);
    magDb += sectionDb('highpass', xover.hpfSlope, freq, fc);
  }
  if (xover.lpfEnabled) {
    const fc = Math.max(40, xover.lpfHz);
    magDb += sectionDb('lowpass', xover.lpfSlope, freq, fc);
  }
  return Math.max(-36, Math.min(0, magDb));
}

function formatHz(hz: number): string {
  return hz >= 1000 ? `${(hz / 1000).toFixed(hz % 1000 === 0 ? 0 : 1)} kHz` : `${Math.round(hz)} Hz`;
}

export const StageOutputCrossoverRack: React.FC<StageOutputCrossoverRackProps> = ({
  zones,
  selectedZoneId,
  onSelectZone,
  onUpdateZone,
  locked,
  onNextStage,
}) => {
  const normalizedZones = useMemo(() => zones.map(normalizeSpeakerZone), [zones]);
  const activeZone = useMemo(
    () => normalizedZones.find((z) => z.id === selectedZoneId) ?? normalizedZones[0] ?? null,
    [normalizedZones, selectedZoneId]
  );

  const svgWidth = 1160;
  const svgHeight = 195;

  const curves = useMemo(() => {
    return normalizedZones.map((z, idx) => {
      const pts: string[] = [];
      const steps = 140;
      for (let i = 0; i <= steps; i++) {
        const t = i / steps;
        const f = 20 * Math.pow(1000, t);
        const db = evalCrossoverDb(z.crossover!, f);
        const x = t * svgWidth;
        const y = 18 + (-db / 36) * (svgHeight - 36);
        pts.push(`${i === 0 ? 'M' : 'L'} ${x.toFixed(1)} ${y.toFixed(1)}`);
      }
      return {
        zoneId: z.id,
        name: z.name,
        color: RAIL_COLORS[idx % RAIL_COLORS.length],
        d: pts.join(' '),
      };
    });
  }, [normalizedZones]);

  if (!activeZone) return null;
  const xover = activeZone.crossover!;
  const invalidPassband =
    xover.enabled && xover.hpfEnabled && xover.lpfEnabled && xover.hpfHz >= xover.lpfHz;

  const patchCrossover = (patch: Partial<OutputCrossoverConfig>) => {
    const next: OutputCrossoverConfig = { ...xover, ...patch };
    if (next.hpfEnabled && next.lpfEnabled && next.hpfHz >= next.lpfHz) {
      if ('hpfHz' in patch || 'hpfEnabled' in patch) {
        next.hpfHz = Math.max(20, next.lpfHz - 5);
      } else {
        next.lpfHz = Math.min(20000, next.hpfHz + 5);
      }
    }
    onUpdateZone(activeZone.id, {
      crossover: next,
      crossoverHz: activeZone.role === 'sub' ? next.lpfHz : next.hpfHz,
      crossoverSlope: !next.enabled ? 'None' : next.hpfSlope,
    });
  };

  return (
    <div className="h-full overflow-y-auto p-4 space-y-4 bg-[#060B14]">
      {/* Crossover module header */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 rounded-xl border border-amber-500/40 bg-[#171107]">
        <div className="flex items-center gap-2.5">
          <GitBranch className="w-5 h-5 text-amber-400" />
          <div>
            <div className="font-mono text-[10px] font-bold uppercase tracking-widest text-amber-300">
              OUTPUT CROSSOVER · HPF / LPF PER RAIL
            </div>
            <h2 className="font-mono text-base font-black text-white">
              {activeZone.name} — High-Pass & Low-Pass Acoustic Band Splitting
            </h2>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 font-mono text-[10.5px]">
          <ConsolePushButton
            label={xover.enabled ? 'CROSSOVER ON' : 'FULL RANGE (THRU)'}
            active={xover.enabled}
            tone="amber"
            disabled={locked}
            onClick={() => patchCrossover({ enabled: !xover.enabled })}
          />
          <button
            type="button"
            onClick={onNextStage}
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white font-bold cursor-pointer"
          >
              NEXT: AMPLIFIERS
            <ArrowRight className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {invalidPassband && (
        <div role="alert" className="rounded-lg border border-rose-500/60 bg-rose-950/40 px-3 py-2 font-mono text-[11px] text-rose-200">
          HPF must be below LPF. This saved rail is muted until the crossover range is corrected.
        </div>
      )}

      {/* Composite Multi-Output Crossover Graph */}
      <div className="rounded-xl border border-amber-500/30 bg-[#0A0805] p-3">
        <div className="flex flex-wrap items-center justify-between gap-2 font-mono text-[10px] text-slate-400 mb-2 px-1">
          <span>OUTPUT FILTER RESPONSE · ELECTRICAL MODEL (20 Hz — 20 kHz)</span>
          <div className="flex flex-wrap items-center gap-3">
            {curves.map((c) => (
              <button
                key={c.zoneId}
                type="button"
                onClick={() => onSelectZone(c.zoneId)}
                className={`flex items-center gap-1 cursor-pointer ${
                  c.zoneId === activeZone.id ? 'text-white font-black' : 'text-slate-400 hover:text-slate-200'
                }`}
              >
                <span className="w-2.5 h-2.5 rounded-full" style={{ backgroundColor: c.color }} />
                <span>{c.name}</span>
              </button>
            ))}
          </div>
        </div>

        <svg viewBox={`0 0 ${svgWidth} ${svgHeight}`} className="w-full h-48 rounded-lg bg-[#050609] border border-slate-800">
          {[0, -6, -12, -24, -36].map((db) => {
            const y = 18 + (-db / 36) * (svgHeight - 36);
            return (
              <g key={db}>
                <line x1={0} y1={y} x2={svgWidth} y2={y} stroke="#161d29" strokeWidth={1} />
                <text x={5} y={y - 3} fill="#64748b" fontSize="9" fontFamily="monospace">
                  {db} dB
                </text>
              </g>
            );
          })}
          {GRID_FREQS.map((f) => {
            const x = freqToX(f, svgWidth);
            return (
              <g key={f}>
                <line x1={x} y1={0} x2={x} y2={svgHeight} stroke="#161d29" strokeWidth={1} />
                <text x={x + 3} y={svgHeight - 4} fill="#64748b" fontSize="9" fontFamily="monospace">
                  {f >= 1000 ? `${f / 1000}k` : f}
                </text>
              </g>
            );
          })}

          {curves.map((c) => {
            const isSelected = c.zoneId === activeZone.id;
            return (
              <path
                key={c.zoneId}
                d={c.d}
                fill="none"
                stroke={c.color}
                strokeWidth={isSelected ? 3.2 : 1.5}
                strokeOpacity={isSelected ? 1 : 0.35}
              />
            );
          })}
        </svg>
        <p className="px-1 pt-2 text-[10px] text-slate-500">
          Electrical filter curves do not predict a loudspeaker’s acoustic response. Start from the manufacturer’s crossover limits, then verify polarity, delay, and summed response with measurement.
        </p>
      </div>

      {/* Output Rail Selector Strip */}
      <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-5 gap-2">
        {normalizedZones.map((z, idx) => {
          const isSelected = z.id === activeZone.id;
          const color = RAIL_COLORS[idx % RAIL_COLORS.length];
          const cx = z.crossover!;
          return (
            <button
              key={z.id}
              type="button"
              onClick={() => onSelectZone(z.id)}
              className={`p-2.5 rounded-xl border font-mono text-left transition-all cursor-pointer ${
                isSelected
                  ? 'border-amber-400 bg-amber-950/35 shadow-[0_0_16px_rgba(245,158,11,0.2)]'
                  : 'border-slate-800 bg-[#0A111E] hover:border-slate-600'
              }`}
            >
              <div className="flex items-center justify-between text-[10px]">
                <span className="font-black flex items-center gap-1.5" style={{ color }}>
                  <span className="w-2 h-2 rounded-full" style={{ backgroundColor: color }} />
                  OUT {idx + 1}
                </span>
                <span className="text-[8.5px] text-slate-400">{cx.enabled ? cx.hpfSlope : 'THRU'}</span>
              </div>
              <div className="text-xs font-bold text-white truncate mt-0.5">{z.name}</div>
              <div className="text-[9px] text-amber-200/80 truncate mt-0.5">
                {!cx.enabled
                  ? 'Full Range'
                  : cx.hpfEnabled && cx.lpfEnabled
                    ? `${formatHz(cx.hpfHz)} – ${formatHz(cx.lpfHz)}`
                    : cx.hpfEnabled
                      ? `HPF ${formatHz(cx.hpfHz)}`
                      : cx.lpfEnabled
                        ? `LPF ${formatHz(cx.lpfHz)}`
                        : 'Full Range'}
              </div>
            </button>
          );
        })}
      </div>

      {/* Active Output Dual-Filter Hardware Crossover Panel (HPF + LPF + Quick Templates) */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-3.5">
        {/* HIGH-PASS FILTER (HPF) */}
        <div className="lg:col-span-4 rounded-xl border border-amber-500/35 bg-[#0A111F] p-4 space-y-3">
          <div className="flex items-center justify-between border-b border-slate-800 pb-2">
            <div>
              <div className="font-mono text-xs font-black text-amber-300">HIGH-PASS FILTER (HPF)</div>
              <div className="font-mono text-[9.5px] text-slate-400">Removes frequencies below cutoff</div>
            </div>
            <ConsolePushButton
              label={xover.hpfEnabled ? 'HPF ON' : 'OFF'}
              active={xover.enabled && xover.hpfEnabled}
              tone="amber"
              disabled={locked || !xover.enabled}
              onClick={() => patchCrossover({ hpfEnabled: !xover.hpfEnabled })}
            />
          </div>

          <div className="flex items-center justify-around pt-1">
            <RotaryKnob
              label="HPF CUTOFF"
              value={xover.hpfHz}
              min={21}
              max={12000}
              step={xover.hpfHz < 200 ? 5 : 25}
              defaultValue={90}
              size={64}
              accent="amber"
              disabled={locked || !xover.enabled || !xover.hpfEnabled}
              formatValue={(v) => formatHz(v)}
              onChange={(next) => patchCrossover({ hpfHz: next })}
            />
            <div className="space-y-1.5 font-mono">
              <div className="text-[9.5px] text-slate-400 uppercase">Filter Slope (all real)</div>
              <div className="grid grid-cols-3 gap-1 max-h-40 overflow-y-auto pr-1">
                {CROSSOVER_SLOPES.map((s) => (
                  <button
                    key={s.value}
                    type="button"
                    disabled={locked || !xover.enabled || !xover.hpfEnabled}
                    onClick={() => patchCrossover({ hpfSlope: s.value })}
                    className={`py-1 rounded border text-[9px] font-bold cursor-pointer disabled:opacity-40 ${
                      xover.hpfSlope === s.value
                        ? 'bg-amber-500/30 border-amber-400 text-white'
                        : 'bg-[#060A12] border-slate-800 text-slate-400 hover:border-amber-400/50'
                    }`}
                  >
                    {s.value}
                  </button>
                ))}
              </div>
              {xover.hpfSlope === 'LR12' ? (
                <div className="text-[8.5px] leading-tight text-amber-300/90 border border-amber-500/40 bg-amber-500/10 rounded px-1.5 py-1">
                  LR12 (LR2) is NOT phase-coherent across a 2-way split — invert
                  polarity on the HIGH rail (Amp Rack) so both bands sum flat.
                </div>
              ) : null}
            </div>
          </div>
        </div>

        {/* LOW-PASS FILTER (LPF) */}
        <div className="lg:col-span-4 rounded-xl border border-sky-500/35 bg-[#0A111F] p-4 space-y-3">
          <div className="flex items-center justify-between border-b border-slate-800 pb-2">
            <div>
              <div className="font-mono text-xs font-black text-sky-300">LOW-PASS FILTER (LPF)</div>
              <div className="font-mono text-[9.5px] text-slate-400">Removes frequencies above cutoff</div>
            </div>
            <ConsolePushButton
              label={xover.lpfEnabled ? 'LPF ON' : 'OFF'}
              active={xover.enabled && xover.lpfEnabled}
              tone="sky"
              disabled={locked || !xover.enabled}
              onClick={() => patchCrossover({ lpfEnabled: !xover.lpfEnabled })}
            />
          </div>

          <div className="flex items-center justify-around pt-1">
            <RotaryKnob
              label="LPF CUTOFF"
              value={xover.lpfHz}
              min={40}
              max={20000}
              step={xover.lpfHz < 300 ? 5 : xover.lpfHz < 2000 ? 50 : 100}
              defaultValue={2500}
              size={64}
              accent="sky"
              disabled={locked || !xover.enabled || !xover.lpfEnabled}
              formatValue={(v) => formatHz(v)}
              onChange={(next) => patchCrossover({ lpfHz: next })}
            />
            <div className="space-y-1.5 font-mono">
              <div className="text-[9.5px] text-slate-400 uppercase">Filter Slope (all real)</div>
              <div className="grid grid-cols-3 gap-1 max-h-40 overflow-y-auto pr-1">
                {CROSSOVER_SLOPES.map((s) => (
                  <button
                    key={s.value}
                    type="button"
                    disabled={locked || !xover.enabled || !xover.lpfEnabled}
                    onClick={() => patchCrossover({ lpfSlope: s.value })}
                    className={`py-1 rounded border text-[9px] font-bold cursor-pointer disabled:opacity-40 ${
                      xover.lpfSlope === s.value
                        ? 'bg-sky-500/30 border-sky-400 text-white'
                        : 'bg-[#060A12] border-slate-800 text-slate-400 hover:border-sky-400/50'
                    }`}
                  >
                    {s.value}
                  </button>
                ))}
              </div>
              {xover.lpfSlope === 'LR12' ? (
                <div className="text-[8.5px] leading-tight text-sky-300/90 border border-sky-500/40 bg-sky-500/10 rounded px-1.5 py-1">
                  LR12 (LR2) is NOT phase-coherent across a 2-way split — invert
                  polarity on the HIGH rail (Amp Rack) so both bands sum flat.
                </div>
              ) : null}
            </div>
          </div>
        </div>

        {/* BEGINNER QUICK ROLE PRESETS */}
        <div className="lg:col-span-4 rounded-xl border border-slate-800 bg-[#0A111F] p-4 space-y-2.5 font-mono">
          <div className="text-xs font-black text-white border-b border-slate-800 pb-2">
            STARTING POINTS · VERIFY SPEAKER SPECS
          </div>
          <p className="text-[10px] text-slate-400">
            Apply a recalled starting curve to <strong>{activeZone.name}</strong>; verify against the speaker data and room measurement:
          </p>
          <div className="space-y-1.5">
            {(
              [
                {
                  label: 'Main PA Tops (HPF 90 Hz LR24)',
                  cfg: { enabled: true, hpfEnabled: true, hpfHz: 90, hpfSlope: 'LR24' as const, lpfEnabled: false, lpfHz: 18000, lpfSlope: 'LR24' as const },
                },
                {
                  label: 'Subwoofer (30 Hz – 90 Hz Band)',
                  cfg: { enabled: true, hpfEnabled: true, hpfHz: 30, hpfSlope: 'LR24' as const, lpfEnabled: true, lpfHz: 90, lpfSlope: 'LR24' as const },
                },
                {
                  label: 'Midrange Speakers (120 Hz – 2.5 kHz)',
                  cfg: { enabled: true, hpfEnabled: true, hpfHz: 120, hpfSlope: 'LR24' as const, lpfEnabled: true, lpfHz: 2500, lpfSlope: 'LR24' as const },
                },
                {
                  label: 'Fill / Delay Speakers (HPF 100 Hz)',
                  cfg: { enabled: true, hpfEnabled: true, hpfHz: 100, hpfSlope: 'LR24' as const, lpfEnabled: false, lpfHz: 18000, lpfSlope: 'LR24' as const },
                },
                {
                  label: 'Full Range (Bypass Crossover)',
                  cfg: { enabled: false, hpfEnabled: false, hpfHz: 20, hpfSlope: 'LR24' as const, lpfEnabled: false, lpfHz: 20000, lpfSlope: 'LR24' as const },
                },
              ]
            ).map((preset) => (
              <button
                key={preset.label}
                type="button"
                disabled={locked}
                onClick={() => patchCrossover(preset.cfg)}
                className="w-full text-left px-2.5 py-1.5 rounded-lg border border-slate-800 bg-[#070B14] hover:border-amber-400/60 hover:text-amber-200 text-[10px] text-slate-200 font-bold cursor-pointer disabled:opacity-40"
              >
                {preset.label}
              </button>
            ))}
          </div>
        </div>
      </div>
    </div>
  );
};
