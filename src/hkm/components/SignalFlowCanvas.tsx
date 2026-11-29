'use client';

import React from 'react';
import {
  Activity,
  ArrowRight,
  Cable,
  Cpu,
  Disc,
  GitBranch,
  Guitar,
  Mic,
  MoreHorizontal,
  Plus,
  Sliders,
  Speaker,
  Volume2,
  VolumeX,
  Zap,
} from 'lucide-react';
import type {
  DspConfig,
  InputChannel,
  ModuleId,
  OutputRailTelemetry,
  SignalTelemetry,
  SpeakerZone,
} from '../types/audio.ts';
import type { OutputJackEndpoint } from '../utils/jackTopology.ts';
import { normalizeSpeakerZone } from '../utils/outputRailDefaults.ts';

export interface SignalFlowCanvasProps {
  channels: InputChannel[];
  dsp: DspConfig;
  zones: SpeakerZone[];
  outputDevices: MediaDeviceInfo[];
  outputJackEndpoints: OutputJackEndpoint[];
  telemetry: SignalTelemetry;
  outputRailTelemetry: Record<string, OutputRailTelemetry>;
  engineRunning: boolean;
  onJumpToStage: (stage: ModuleId, outputZoneId?: string) => void;
  onUpdateZone: (zoneId: string, patch: Partial<SpeakerZone>) => void;
  onAddZone: (name?: string, role?: SpeakerZone['role']) => void;
}

function classifyInputCategory(ch: InputChannel): 'mic' | 'instrument' | 'media' | 'line' | 'additional' {
  if (ch.inputCategory) return ch.inputCategory;
  if (ch.inputMode === 'inst') return 'instrument';
  if (ch.inputMode === 'line') return 'line';
  const r = `${ch.role} ${ch.name}`.toLowerCase();
  if (r.includes('vocal') || r.includes('mic') || r.includes('pastor') || r.includes('speech') || r.includes('choir')) {
    return 'mic';
  }
  if (r.includes('guitar') || r.includes('bass') || r.includes('keys') || r.includes('piano') || r.includes('drum')) {
    return 'instrument';
  }
  if (r.includes('media') || r.includes('usb') || r.includes('bluetooth') || r.includes('playback') || r.includes('desktop')) {
    return 'media';
  }
  if (r.includes('line') || r.includes('aux')) return 'line';
  return 'additional';
}

function formatFreq(hz: number): string {
  if (!Number.isFinite(hz)) return '—';
  return hz >= 1000 ? `${(hz / 1000).toFixed(hz % 1000 === 0 ? 0 : 1)}k` : `${Math.round(hz)}`;
}

function renderMiniEqPolyline(zone: SpeakerZone): string {
  const z = normalizeSpeakerZone(zone);
  const bands = z.eqBands || [];
  if (!z.eqEnabled || bands.length === 0) {
    return '4,14 68,14';
  }
  const pts: string[] = [];
  for (let i = 0; i < 17; i++) {
    const t = i / 16;
    const freq = 20 * Math.pow(1000, t);
    let gainSum = 0;
    for (const b of bands) {
      if (!b.enabled || Math.abs(b.gainDb) < 0.05) continue;
      const dist = Math.abs(Math.log2(freq / Math.max(20, b.frequency)));
      if (b.type === 'lowshelf') {
        const w = 1 / (1 + Math.pow(freq / Math.max(20, b.frequency), 2));
        gainSum += b.gainDb * w;
      } else if (b.type === 'highshelf') {
        const w = 1 / (1 + Math.pow(Math.max(20, b.frequency) / freq, 2));
        gainSum += b.gainDb * w;
      } else {
        const bw = Math.max(0.35, 1.5 / Math.max(0.3, b.q));
        gainSum += b.gainDb * Math.exp(-(dist * dist) / (2 * bw * bw));
      }
    }
    const clamped = Math.max(-12, Math.min(12, gainSum));
    const x = 4 + t * 64;
    const y = 14 - (clamped / 12) * 11;
    pts.push(`${x.toFixed(1)},${y.toFixed(1)}`);
  }
  return pts.join(' ');
}

export const SignalFlowCanvas: React.FC<SignalFlowCanvasProps> = ({
  channels,
  dsp,
  zones,
  outputDevices,
  outputJackEndpoints,
  telemetry,
  outputRailTelemetry,
  engineRunning,
  onJumpToStage,
  onUpdateZone,
  onAddZone,
}) => {
  const inputGroups = [
    { key: 'mic' as const, label: 'Microphones', sub: 'Vocal / Speech', icon: Mic, color: 'text-sky-300' },
    { key: 'instrument' as const, label: 'Instruments', sub: 'Guitar, Bass, Keys', icon: Guitar, color: 'text-amber-300' },
    { key: 'media' as const, label: 'Media Player', sub: 'USB / Bluetooth / PC', icon: Disc, color: 'text-emerald-300' },
    { key: 'line' as const, label: 'Line In', sub: 'Other Sources', icon: Cable, color: 'text-cyan-300' },
    { key: 'additional' as const, label: 'Additional Inputs', sub: 'Aux / Extra Strips', icon: MoreHorizontal, color: 'text-violet-300' },
  ];

  const activeChannelsCount = channels.filter((c) => !c.mute).length;
  const masterRms = Number.isFinite(telemetry.postRmsDb) ? telemetry.postRmsDb : -96;
  const masterMeterPct = engineRunning
    ? Math.max(0, Math.min(100, ((masterRms + 60) / 60) * 100))
    : 0;

  return (
    <div className="h-full overflow-y-auto p-3.5 space-y-3 bg-[#060B14]">
      {/* Title Banner */}
      <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 rounded-xl border border-sky-500/30 bg-gradient-to-r from-[#0A1830] via-[#0B1E3D] to-[#0A1830]">
        <div>
          <h1 className="font-mono text-sm font-black uppercase tracking-widest text-white">
            Professional Sound System Signal Flow
          </h1>
          <p className="font-mono text-[10.5px] text-sky-300/90">
            From Input to {zones.length} Independent Outputs · Click any hardware rack unit to open its live controls
          </p>
        </div>
        <div className="flex items-center gap-2 font-mono text-[10px]">
          <span
            className={`px-2.5 py-1 rounded-full border font-bold flex items-center gap-1.5 ${
              engineRunning
                ? 'border-emerald-500/50 bg-emerald-950/50 text-emerald-300'
                : 'border-slate-700 bg-slate-900 text-slate-400'
            }`}
          >
            <span
              className={`w-2 h-2 rounded-full ${
                engineRunning ? 'bg-emerald-400 animate-pulse' : 'bg-slate-600'
              }`}
            />
            {engineRunning ? `LIVE · ${masterRms.toFixed(1)} dBFS` : 'ENGINE STANDBY'}
          </span>
          <button
            type="button"
            onClick={() => onAddZone(`Output ${zones.length + 1} (Aux)`, 'overflow')}
            className="flex items-center gap-1 px-2.5 py-1 rounded bg-sky-600 hover:bg-sky-500 text-white font-bold cursor-pointer"
          >
            <Plus className="w-3.5 h-3.5" />
            ADD OUTPUT
          </button>
        </div>
      </div>

      {/* Main Horizontal Real-World Signal Blueprint */}
      <div className="grid grid-cols-1 xl:grid-cols-12 gap-3 items-stretch">
        {/* LEFT BLOCK (Cols 1-5): Stage 1 Input -> Stage 2 Mixing Console -> Stage 3 Main DSP */}
        <div className="xl:col-span-5 grid grid-cols-1 md:grid-cols-3 gap-2.5 items-stretch">
          {/* AUDIO INPUTS (opens unified Stage 1 Mixing & Inputs) */}
          <div className="rounded-xl border border-sky-500/35 bg-[#091120] p-2.5 flex flex-col justify-between gap-2">
            <button
              type="button"
              onClick={() => onJumpToStage('mixing')}
              className="w-full py-1.5 px-2 rounded-lg bg-gradient-to-r from-blue-600 to-sky-600 hover:from-blue-500 hover:to-sky-500 text-white font-mono text-[10.5px] font-black uppercase tracking-wider cursor-pointer text-center"
            >
              Audio Inputs
            </button>
            <div className="space-y-1.5 flex-1 flex flex-col justify-center">
              {inputGroups.map((grp) => {
                const Icon = grp.icon;
                const count = channels.filter((c) => classifyInputCategory(c) === grp.key).length;
                const activeCount = channels.filter(
                  (c) => classifyInputCategory(c) === grp.key && !c.mute
                ).length;
                return (
                  <button
                    key={grp.key}
                    type="button"
                    onClick={() => onJumpToStage('mixing')}
                    className="w-full flex items-center justify-between gap-1.5 p-2 rounded-lg border border-slate-800 bg-[#0D182C] hover:border-sky-400/60 hover:bg-[#11223E] transition-colors cursor-pointer text-left"
                  >
                    <div className="flex items-center gap-2 min-w-0">
                      <Icon className={`w-4 h-4 shrink-0 ${grp.color}`} />
                      <div className="min-w-0">
                        <div className="font-mono text-[10px] font-bold text-white truncate">
                          {grp.label}
                        </div>
                        <div className="font-mono text-[8.5px] text-slate-400 truncate">
                          {grp.sub}
                        </div>
                      </div>
                    </div>
                    <span
                      className={`px-1.5 py-0.5 rounded font-mono text-[9px] font-bold shrink-0 ${
                        activeCount > 0
                          ? 'bg-emerald-950/70 text-emerald-300 border border-emerald-500/40'
                          : 'bg-slate-900 text-slate-500 border border-slate-800'
                      }`}
                    >
                      {count}
                    </span>
                  </button>
                );
              })}
            </div>
            <div className="font-mono text-[9px] text-center text-sky-300/80 uppercase">
              {channels.length} Inputs Ready ➔
            </div>
          </div>

          {/* STAGE 2: MIXING CONSOLE */}
          <button
            type="button"
            onClick={() => onJumpToStage('mixing')}
            className="rounded-xl border border-cyan-500/35 bg-[#091120] hover:border-cyan-400 hover:bg-[#0D192E] p-2.5 flex flex-col justify-between gap-2 transition-all cursor-pointer text-left group"
          >
            <div className="w-full py-1.5 px-2 rounded-lg bg-gradient-to-r from-cyan-600 to-blue-600 text-white font-mono text-[10.5px] font-black uppercase tracking-wider text-center">
              1 · Mixing Console
            </div>

            {/* Hardware Mixer Faceplate Mini-Graphic */}
            <div className="flex-1 rounded-lg border border-slate-700/80 bg-[#060A11] p-2.5 flex flex-col justify-between gap-2">
              <div className="flex items-center justify-between font-mono text-[9px] text-cyan-300">
                <span className="flex items-center gap-1 font-bold">
                  <Sliders className="w-3 h-3" />
                  DIGITAL DECK
                </span>
                <span>{activeChannelsCount}/{channels.length} ON</span>
              </div>

              {/* Mini Fader Bank Visual */}
              <div className="grid grid-cols-6 gap-1.5 py-2 items-end h-28">
                {channels.slice(0, 6).map((ch) => {
                  const fader = typeof ch.faderDb === 'number' && Number.isFinite(ch.faderDb) ? ch.faderDb : 0;
                  const pct = Math.max(8, Math.min(92, ((fader + 48) / 58) * 100));
                  return (
                    <div key={ch.id} className="h-full flex flex-col items-center justify-end gap-1">
                      <div className="relative w-2 flex-1 rounded-full bg-slate-900 border border-slate-800">
                        <div
                          className={`absolute left-1/2 -translate-x-1/2 w-3.5 h-2 rounded-xs ${
                            ch.mute ? 'bg-rose-500/70' : 'bg-sky-400'
                          }`}
                          style={{ bottom: `calc(${pct}% - 4px)` }}
                        />
                      </div>
                      <span className="font-mono text-[7.5px] text-slate-500">{ch.index}</span>
                    </div>
                  );
                })}
              </div>

              {/* Master Sum VU Bar */}
              <div className="space-y-1">
                <div className="flex justify-between font-mono text-[8.5px] text-slate-400">
                  <span>MASTER BUS</span>
                  <span className="text-emerald-300 font-bold">
                    {engineRunning ? `${masterRms.toFixed(1)} dB` : 'IDLE'}
                  </span>
                </div>
                <div className="h-2 rounded-full bg-slate-900 border border-slate-800 overflow-hidden">
                  <div
                    className="h-full bg-gradient-to-r from-emerald-500 via-amber-400 to-rose-500 transition-all duration-100"
                    style={{ width: `${masterMeterPct}%` }}
                  />
                </div>
              </div>
            </div>

            <div className="font-mono text-[9px] text-center text-cyan-300/80 uppercase group-hover:text-cyan-200">
              Open Mixer Deck ➔
            </div>
          </button>

          {/* STAGE 3: MAIN DSP PROCESSOR */}
          <button
            type="button"
            onClick={() => onJumpToStage('dsp')}
            className="rounded-xl border border-indigo-500/35 bg-[#091120] hover:border-indigo-400 hover:bg-[#0F1730] p-2.5 flex flex-col justify-between gap-2 transition-all cursor-pointer text-left group"
          >
            <div className="w-full py-1.5 px-2 rounded-lg bg-gradient-to-r from-indigo-600 to-blue-600 text-white font-mono text-[10.5px] font-black uppercase tracking-wider text-center">
              2 · Main DSP
            </div>

            {/* 2U Hardware DSP Rack Unit */}
            <div className="flex-1 rounded-lg border border-slate-700/80 bg-[#060A11] p-2.5 flex flex-col justify-between gap-2">
              <div className="flex items-center justify-between font-mono text-[9px] text-indigo-300">
                <span className="flex items-center gap-1 font-bold">
                  <Cpu className="w-3 h-3" />
                  SIGNAL MGMT
                </span>
                <span className={dsp.bypassed ? 'text-amber-400 font-bold' : 'text-emerald-400 font-bold'}>
                  {dsp.bypassed ? 'BYPASS' : 'ACTIVE'}
                </span>
              </div>

              {/* Blue Rack LCD Display */}
              <div className="rounded border border-sky-500/40 bg-[#061830] p-2 font-mono text-[9px] space-y-1">
                <div className="flex justify-between text-sky-200">
                  <span>IN TRIM</span>
                  <span className="font-bold">
                    {dsp.inputTrimDb >= 0 ? '+' : ''}
                    {(Number.isFinite(dsp.inputTrimDb) ? dsp.inputTrimDb : 0).toFixed(1)} dB
                  </span>
                </div>
                <div className="flex justify-between text-sky-200">
                  <span>GATE</span>
                  <span className={dsp.gate.enabled ? 'text-emerald-300 font-bold' : 'text-slate-500'}>
                    {dsp.gate.enabled ? `${dsp.gate.thresholdDb} dB` : 'OFF'}
                  </span>
                </div>
                <div className="flex justify-between text-sky-200">
                  <span>BUS COMP</span>
                  <span className={dsp.compressor.enabled ? 'text-emerald-300 font-bold' : 'text-slate-500'}>
                    {dsp.compressor.enabled ? `${dsp.compressor.ratio}:1` : 'OFF'}
                  </span>
                </div>
                <div className="flex justify-between text-sky-200">
                  <span>LIMITER</span>
                  <span className={dsp.limiter.enabled ? 'text-amber-300 font-bold' : 'text-slate-500'}>
                    {dsp.limiter.enabled ? `${dsp.limiter.ceilingDb} dB` : 'OFF'}
                  </span>
                </div>
                <div className="flex justify-between text-sky-200">
                  <span>FEEDBACK</span>
                  <span className={telemetry.feedbackRisk.detected ? 'text-rose-400 font-bold animate-pulse' : 'text-emerald-400'}>
                    {telemetry.feedbackRisk.detected
                      ? `${Math.round(telemetry.feedbackRisk.frequencyHz || 0)} Hz!`
                      : 'CLEAR'}
                  </span>
                </div>
              </div>

              <div className="text-center font-mono text-[8.5px] text-slate-400 border-t border-slate-800 pt-1.5">
                Splits cleanly to {zones.length} outputs ➔
              </div>
            </div>

            <div className="font-mono text-[9px] text-center text-indigo-300/80 uppercase group-hover:text-indigo-200">
              Open Main DSP ➔
            </div>
          </button>
        </div>

        {/* RIGHT BLOCK (Cols 6-12): Parallel Independent Output Rails (Stages 4, 5, 6, 7) */}
        <div className="xl:col-span-7 rounded-xl border border-slate-800 bg-[#080E1A] p-3 flex flex-col gap-2">
          {/* Column Rack Headers (Color-Coded to Reference Diagram) */}
          <div className="hidden md:grid grid-cols-12 gap-2 font-mono text-[10px] font-black uppercase tracking-wider text-center">
            <div className="col-span-2 py-1 rounded bg-blue-950/60 border border-blue-500/40 text-blue-200">
              Output Bus
            </div>
            <div className="col-span-3 py-1 rounded bg-emerald-950/60 border border-emerald-500/50 text-emerald-200">
              3 · 20-Band EQ
            </div>
            <div className="col-span-2 py-1 rounded bg-amber-950/60 border border-amber-500/50 text-amber-200">
              4 · Crossover
            </div>
            <div className="col-span-3 py-1 rounded bg-violet-950/60 border border-violet-500/50 text-violet-200">
              5 · Amplifier
            </div>
            <div className="col-span-2 py-1 rounded bg-sky-950/60 border border-sky-500/50 text-sky-200">
              6 · Speaker
            </div>
          </div>

          {/* Independent Output Rows */}
          <div className="space-y-2 flex-1">
            {zones.map((rawZone, idx) => {
              const z = normalizeSpeakerZone(rawZone);
              const xover = z.crossover!;
              const amp = z.amp!;
              const rt = outputRailTelemetry[z.id];
              const rmsDb = engineRunning && rt && Number.isFinite(rt.rmsDb) ? rt.rmsDb : -96;
              const meterPct = engineRunning
                ? Math.max(0, Math.min(100, ((rmsDb + 60) / 60) * 100))
                : 0;
              const eqActiveCount = (z.eqBands || []).filter(
                (b) => b.enabled && Math.abs(b.gainDb) >= 0.1
              ).length;
              const wiredName = z.outputJackId
                ? outputJackEndpoints.find((j) => j.jackId === z.outputJackId)?.label || z.hardwareOutput
                : z.hardwareOutputId
                  ? outputDevices.find((d) => d.deviceId === z.hardwareOutputId)?.label || z.hardwareOutput
                  : 'Default Out';

              return (
                <div
                  key={z.id}
                  className="grid grid-cols-1 md:grid-cols-12 gap-2 items-center p-2 rounded-lg border border-slate-800/90 bg-[#0B1322] hover:border-slate-700 transition-colors"
                >
                  {/* Output Bus Pill */}
                  <div className="md:col-span-2 flex items-center justify-between gap-1.5 px-2 py-1.5 rounded bg-gradient-to-r from-blue-950/80 to-sky-950/50 border border-blue-500/40">
                    <div className="min-w-0">
                      <div className="font-mono text-[10px] font-black text-white truncate">
                        OUT {idx + 1}
                      </div>
                      <div className="font-mono text-[8.5px] text-sky-300 truncate">{z.name}</div>
                    </div>
                    <button
                      type="button"
                      onClick={() => onUpdateZone(z.id, { mute: !z.mute })}
                      title={z.mute ? 'Unmute Output' : 'Mute Output'}
                      className={`p-1 rounded cursor-pointer shrink-0 ${
                        z.mute ? 'bg-rose-950/70 text-rose-300' : 'bg-emerald-950/60 text-emerald-300'
                      }`}
                    >
                      {z.mute ? <VolumeX className="w-3 h-3" /> : <Volume2 className="w-3 h-3" />}
                    </button>
                  </div>

                  {/* Stage 4: Parametric EQ Mini-Rack */}
                  <button
                    type="button"
                    onClick={() => onJumpToStage('eq', z.id)}
                    className="md:col-span-3 flex items-center justify-between gap-2 px-2 py-1.5 rounded border border-emerald-500/35 bg-[#071514] hover:border-emerald-400 hover:bg-[#0B221F] transition-all cursor-pointer text-left"
                    title={`Open Stage 4 Parametric EQ for ${z.name}`}
                  >
                    <svg viewBox="0 0 72 28" className="w-16 h-7 shrink-0 rounded bg-[#040B0A] border border-emerald-900/60">
                      <line x1="2" y1="14" x2="70" y2="14" stroke="#1e293b" strokeWidth="1" />
                      <polyline
                        fill="none"
                        stroke={z.eqEnabled ? '#10b981' : '#64748b'}
                        strokeWidth="1.8"
                        points={renderMiniEqPolyline(z)}
                      />
                    </svg>
                    <div className="min-w-0 flex-1 font-mono">
                      <div className="flex items-center gap-1 text-[9.5px] font-bold text-emerald-300">
                        <Activity className="w-3 h-3 shrink-0" />
                        <span>{z.eqEnabled ? '20-BAND PEQ' : 'EQ BYPASS'}</span>
                      </div>
                      <div className="text-[8.5px] text-slate-400 truncate">
                        {eqActiveCount > 0 ? `${eqActiveCount} active cuts/boosts` : 'Flat response'}
                      </div>
                    </div>
                  </button>

                  {/* Stage 5: Crossover Mini-Rack */}
                  <button
                    type="button"
                    onClick={() => onJumpToStage('crossover', z.id)}
                    className="md:col-span-2 px-2 py-1.5 rounded border border-amber-500/35 bg-[#171107] hover:border-amber-400 hover:bg-[#241A09] transition-all cursor-pointer text-left font-mono"
                    title={`Open Stage 5 Crossover (HPF/LPF) for ${z.name}`}
                  >
                    <div className="flex items-center justify-between text-[9px] font-bold text-amber-300">
                      <span className="flex items-center gap-1">
                        <GitBranch className="w-3 h-3" />
                        {xover.enabled ? xover.hpfSlope : 'THRU'}
                      </span>
                    </div>
                    <div className="text-[8.5px] text-slate-200 truncate mt-0.5">
                      {!xover.enabled
                        ? 'Full Range'
                        : xover.hpfEnabled && xover.lpfEnabled
                          ? `${formatFreq(xover.hpfHz)}–${formatFreq(xover.lpfHz)}Hz`
                          : xover.hpfEnabled
                            ? `HPF ${formatFreq(xover.hpfHz)}Hz`
                            : xover.lpfEnabled
                              ? `LPF ${formatFreq(xover.lpfHz)}Hz`
                              : 'Full Range'}
                    </div>
                  </button>

                  {/* Stage 6: Power Amplifier Mini-Rack */}
                  <button
                    type="button"
                    onClick={() => onJumpToStage('amplifier', z.id)}
                    className="md:col-span-3 px-2 py-1.5 rounded border border-violet-500/35 bg-[#120B1F] hover:border-violet-400 hover:bg-[#1C1130] transition-all cursor-pointer text-left font-mono space-y-1"
                    title={`Open Stage 6 Power Amplifier for ${z.name}`}
                  >
                    <div className="flex items-center justify-between text-[9px]">
                      <span className="flex items-center gap-1 font-bold text-violet-300">
                        <Zap className="w-3 h-3" />
                        {amp.standby ? 'STBY' : `${z.levelDb >= 0 ? '+' : ''}${z.levelDb.toFixed(1)}dB`}
                      </span>
                      <span className="text-[8px] text-slate-400">
                        {z.delayMs > 0 ? `${z.delayMs.toFixed(1)}ms · ` : ''}
                        LIM {amp.limiterCeilingDb.toFixed(0)}dB
                      </span>
                    </div>
                    <div className="h-1.5 w-full rounded-full bg-slate-950 border border-slate-800 overflow-hidden">
                      <div
                        className={`h-full transition-all duration-100 ${
                          rt?.clipping
                            ? 'bg-rose-500'
                            : 'bg-gradient-to-r from-emerald-400 via-amber-400 to-rose-500'
                        }`}
                        style={{ width: `${z.mute || amp.standby ? 0 : meterPct}%` }}
                      />
                    </div>
                  </button>

                  {/* Stage 7: Speaker Destination */}
                  <button
                    type="button"
                    onClick={() => onJumpToStage('speakers', z.id)}
                    className="md:col-span-2 flex items-center justify-between gap-1 px-2 py-1.5 rounded border border-sky-500/35 bg-[#081524] hover:border-sky-400 hover:bg-[#0D2138] transition-all cursor-pointer text-left font-mono"
                    title={`Open Stage 7 Speakers Traceable Patchbay for ${z.name}`}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1 text-[9px] font-bold text-sky-200 truncate">
                        <Speaker className="w-3 h-3 text-sky-400 shrink-0" />
                        <span className="truncate">{wiredName}</span>
                      </div>
                      <div className="text-[8px] text-slate-400 truncate uppercase">{z.role}</div>
                    </div>
                    <ArrowRight className="w-3 h-3 text-sky-400 shrink-0" />
                  </button>
                </div>
              );
            })}
          </div>
        </div>
      </div>
    </div>
  );
};
