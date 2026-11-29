'use client';

import React from 'react';
import {
  Activity,
  AudioWaveform,
  Cpu,
  GitBranch,
  LayoutGrid,
  Sliders,
  Speaker,
  Zap,
} from 'lucide-react';
import type { ModuleId } from '../types/audio.ts';

export interface SignalFlowPipelineBarProps {
  activeModule: ModuleId;
  onSelectModule: (mod: ModuleId) => void;
  engineRunning: boolean;
  outputCount: number;
}

interface StageItem {
  id: ModuleId;
  step: number;
  label: string;
  sub: string;
  icon: React.FC<{ className?: string }>;
  accentClass: string;
  activeBorder: string;
  activeBg: string;
}

const PIPELINE_STAGES: StageItem[] = [
  {
    id: 'input',
    step: 1,
    label: 'Input',
    sub: 'Sources',
    icon: AudioWaveform,
    accentClass: 'text-sky-300',
    activeBorder: 'border-sky-400',
    activeBg: 'bg-gradient-to-r from-sky-600/35 to-blue-700/45 shadow-[0_0_16px_rgba(56,189,248,0.35)]',
  },
  {
    id: 'mixing',
    step: 2,
    label: 'Mixing',
    sub: 'Console',
    icon: Sliders,
    accentClass: 'text-cyan-300',
    activeBorder: 'border-cyan-400',
    activeBg: 'bg-gradient-to-r from-cyan-600/35 to-sky-700/45 shadow-[0_0_16px_rgba(34,211,238,0.35)]',
  },
  {
    id: 'dsp',
    step: 3,
    label: 'DSP Processing',
    sub: 'Main Bus',
    icon: Cpu,
    accentClass: 'text-indigo-300',
    activeBorder: 'border-indigo-400',
    activeBg: 'bg-gradient-to-r from-indigo-600/35 to-blue-700/45 shadow-[0_0_16px_rgba(129,140,248,0.35)]',
  },
  {
    id: 'eq',
    step: 4,
    label: 'Equalization',
    sub: 'Per-Out EQ',
    icon: Activity,
    accentClass: 'text-emerald-300',
    activeBorder: 'border-emerald-400',
    activeBg: 'bg-gradient-to-r from-emerald-600/35 to-teal-700/45 shadow-[0_0_16px_rgba(16,185,129,0.35)]',
  },
  {
    id: 'crossover',
    step: 5,
    label: 'Crossover',
    sub: 'HPF / LPF',
    icon: GitBranch,
    accentClass: 'text-amber-300',
    activeBorder: 'border-amber-400',
    activeBg: 'bg-gradient-to-r from-amber-600/35 to-orange-700/45 shadow-[0_0_16px_rgba(245,158,11,0.35)]',
  },
  {
    id: 'amplifier',
    step: 6,
    label: 'Amplification',
    sub: 'Power Amp',
    icon: Zap,
    accentClass: 'text-violet-300',
    activeBorder: 'border-violet-400',
    activeBg: 'bg-gradient-to-r from-violet-600/35 to-purple-700/45 shadow-[0_0_16px_rgba(167,139,250,0.35)]',
  },
  {
    id: 'speakers',
    step: 7,
    label: 'Speakers',
    sub: 'Patch Wiring',
    icon: Speaker,
    accentClass: 'text-sky-200',
    activeBorder: 'border-sky-300',
    activeBg: 'bg-gradient-to-r from-blue-600/40 to-sky-700/45 shadow-[0_0_16px_rgba(56,189,248,0.4)]',
  },
];

export const SignalFlowPipelineBar: React.FC<SignalFlowPipelineBarProps> = ({
  activeModule,
  onSelectModule,
  engineRunning,
  outputCount,
}) => {
  return (
    <nav
      aria-label="7-Stage Real-World Audio Signal Flow Navigation"
      className="shrink-0 px-2.5 py-1.5 bg-[#060A12] border-t border-[#1D2B40] flex items-center gap-1.5 overflow-x-auto"
    >
      {/* Master Signal Flow Home Blueprint */}
      <button
        type="button"
        onClick={() => onSelectModule('flow')}
        className={`shrink-0 flex items-center gap-1.5 px-3 py-2 rounded-md border font-mono text-[10.5px] font-bold uppercase tracking-wider cursor-pointer transition-all ${
          activeModule === 'flow'
            ? 'border-sky-400 bg-sky-600/30 text-white shadow-[0_0_14px_rgba(56,189,248,0.35)]'
            : 'border-[#22324A] bg-[#0B1220] text-slate-300 hover:border-sky-500/50 hover:text-white'
        }`}
      >
        <LayoutGrid className="w-3.5 h-3.5 text-sky-400" />
        <span>Signal Flow</span>
      </button>

      {/* 7-Stage Interlocking Chevron Rail */}
      <div className="flex-1 min-w-0 grid grid-cols-7 gap-1">
        {PIPELINE_STAGES.map((stage, idx) => {
          const Icon = stage.icon;
          const isActive = activeModule === stage.id;
          return (
            <button
              key={stage.id}
              type="button"
              onClick={() => onSelectModule(stage.id)}
              style={{
                clipPath:
                  idx === 0
                    ? 'polygon(0% 0%, calc(100% - 10px) 0%, 100% 50%, calc(100% - 10px) 100%, 0% 100%)'
                    : idx === PIPELINE_STAGES.length - 1
                      ? 'polygon(0% 0%, 100% 0%, 100% 100%, 0% 100%, 10px 50%)'
                      : 'polygon(0% 0%, calc(100% - 10px) 0%, 100% 50%, calc(100% - 10px) 100%, 0% 100%, 10px 50%)',
              }}
              className={`group relative flex items-center justify-center gap-1.5 px-3 py-1.5 border font-mono transition-all cursor-pointer min-w-[115px] ${
                isActive
                  ? `${stage.activeBg} ${stage.activeBorder} text-white`
                  : 'border-[#1B2B42] bg-[#0B1424] text-slate-300 hover:bg-[#11203A] hover:text-white hover:border-sky-500/40'
              }`}
              title={`Stage ${stage.step}: ${stage.label} (${stage.sub})`}
            >
              <span
                className={`w-4 h-4 rounded-full flex items-center justify-center text-[9px] font-black shrink-0 ${
                  isActive ? 'bg-white/20 text-white' : 'bg-slate-900/90 text-slate-400'
                }`}
              >
                {stage.step}
              </span>
              <Icon className={`w-3.5 h-3.5 shrink-0 ${isActive ? 'text-white' : stage.accentClass}`} />
              <div className="flex flex-col items-start leading-tight min-w-0">
                <span className="text-[10px] font-bold tracking-wide truncate">{stage.label}</span>
                <span className="text-[8.5px] text-slate-400 group-hover:text-slate-200 truncate">
                  {stage.step >= 4 ? `${outputCount}× ${stage.sub}` : stage.sub}
                </span>
              </div>
              {engineRunning && isActive && (
                <span className="w-1.5 h-1.5 rounded-full bg-emerald-400 animate-pulse shrink-0" />
              )}
            </button>
          );
        })}
      </div>
    </nav>
  );
};
