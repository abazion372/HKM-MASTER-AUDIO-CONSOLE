'use client';

import React from 'react';
import {
  Activity,
  Cpu,
  GitBranch,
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
  label: string;
  sub: string;
  icon: React.FC<{ className?: string }>;
  accentClass: string;
  activeBorder: string;
  activeBg: string;
}

const PIPELINE_STAGES: StageItem[] = [
  {
    id: 'mixing',
    label: 'MIXER',
    sub: 'Console + FX',
    icon: Sliders,
    accentClass: 'text-cyan-300',
    activeBorder: 'border-cyan-400',
    activeBg: 'bg-gradient-to-r from-cyan-600/35 to-sky-700/45 shadow-[0_0_16px_rgba(34,211,238,0.35)]',
  },
  {
    id: 'dsp',
    label: 'DSP',
    sub: 'Main Bus',
    icon: Cpu,
    accentClass: 'text-indigo-300',
    activeBorder: 'border-indigo-400',
    activeBg: 'bg-gradient-to-r from-indigo-600/35 to-blue-700/45 shadow-[0_0_16px_rgba(129,140,248,0.35)]',
  },
  {
    id: 'eq',
    label: 'OUTPUT EQ',
    sub: '20-Band PEQ',
    icon: Activity,
    accentClass: 'text-emerald-300',
    activeBorder: 'border-emerald-400',
    activeBg: 'bg-gradient-to-r from-emerald-600/35 to-teal-700/45 shadow-[0_0_16px_rgba(16,185,129,0.35)]',
  },
  {
    id: 'crossover',
    label: 'CROSSOVER',
    sub: 'HPF / LPF',
    icon: GitBranch,
    accentClass: 'text-amber-300',
    activeBorder: 'border-amber-400',
    activeBg: 'bg-gradient-to-r from-amber-600/35 to-orange-700/45 shadow-[0_0_16px_rgba(245,158,11,0.35)]',
  },
  {
    id: 'amplifier',
    label: 'AMPLIFIERS',
    sub: 'Power Amp',
    icon: Zap,
    accentClass: 'text-violet-300',
    activeBorder: 'border-violet-400',
    activeBg: 'bg-gradient-to-r from-violet-600/35 to-purple-700/45 shadow-[0_0_16px_rgba(167,139,250,0.35)]',
  },
  {
    id: 'speakers',
    label: 'PATCHBAY',
    sub: 'Output routing',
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
      aria-label="Console modules"
      className="shrink-0 px-3 py-2 bg-[#070B12] border-t border-[#263246] flex items-center gap-2 overflow-x-auto"
    >
      {/* Physical-console style module bank */}
      <div className="flex-1 min-w-0 grid grid-cols-6 gap-1.5">
        {PIPELINE_STAGES.map((stage) => {
          const Icon = stage.icon;
          const isActive = activeModule === stage.id;
          return (
            <button
              key={stage.id}
              type="button"
              role="tab"
              aria-selected={isActive}
              onClick={() => onSelectModule(stage.id)}
              className={`group relative flex items-center gap-2 px-3 py-2 rounded-md border font-mono transition-all cursor-pointer min-w-[120px] ${
                isActive
                  ? `${stage.activeBg} ${stage.activeBorder} bg-[#111D2E] text-white shadow-inner`
                  : 'border-[#202B3B] bg-[#0B111B] text-slate-400 hover:bg-[#121C2A] hover:text-slate-100 hover:border-slate-500/60'
              }`}
              title={`${stage.label} · ${stage.sub}`}
            >
              <Icon className={`w-4 h-4 shrink-0 ${isActive ? 'text-white' : stage.accentClass}`} />
              <div className="flex flex-col items-start leading-tight min-w-0">
                <span className="text-[10px] font-black tracking-[0.12em] truncate">{stage.label}</span>
                <span className="text-[8.5px] text-slate-500 group-hover:text-slate-300 truncate">
                  {['eq', 'crossover', 'amplifier'].includes(stage.id) ? `${outputCount} RAILS` : stage.sub}
                </span>
              </div>
              <span className={`ml-auto w-1.5 h-1.5 rounded-full shrink-0 ${engineRunning ? 'bg-emerald-400' : 'bg-slate-700'} ${engineRunning && isActive ? 'shadow-[0_0_6px_rgba(52,211,153,0.9)]' : ''}`} />
            </button>
          );
        })}
      </div>
    </nav>
  );
};
