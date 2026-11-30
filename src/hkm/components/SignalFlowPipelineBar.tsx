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
  step: number;
  label: string;
  sub: string;
  icon: React.FC<{ className?: string }>;
  accentClass: string;
  activeBorder: string;
  activeBg: string;
  inactiveBg: string;
}

const PIPELINE_STAGES: StageItem[] = [
  {
    id: 'mixing',
    step: 1,
    label: 'Mixing & Inputs',
    sub: 'Console + FX',
    icon: Sliders,
    accentClass: 'text-cyan-300',
    activeBorder: 'border-cyan-300',
    activeBg:
      'bg-gradient-to-r from-cyan-600/85 via-sky-600/80 to-cyan-700/85 shadow-[0_0_18px_rgba(34,211,238,0.45),inset_0_1px_0_rgba(255,255,255,0.35)]',
    inactiveBg:
      'bg-gradient-to-b from-[#162B42] to-[#0F1E30] border-[#2E547D] hover:from-[#1E3A59] hover:to-[#152942] hover:border-cyan-400/75',
  },
  {
    id: 'dsp',
    step: 2,
    label: 'DSP Processing',
    sub: 'Main Bus',
    icon: Cpu,
    accentClass: 'text-indigo-300',
    activeBorder: 'border-indigo-300',
    activeBg:
      'bg-gradient-to-r from-indigo-600/85 via-blue-600/80 to-indigo-700/85 shadow-[0_0_18px_rgba(129,140,248,0.45),inset_0_1px_0_rgba(255,255,255,0.35)]',
    inactiveBg:
      'bg-gradient-to-b from-[#1A2744] to-[#121C33] border-[#374F87] hover:from-[#24355C] hover:to-[#192645] hover:border-indigo-400/75',
  },
  {
    id: 'eq',
    step: 3,
    label: 'Equalization',
    sub: '20-Band PEQ',
    icon: Activity,
    accentClass: 'text-emerald-300',
    activeBorder: 'border-emerald-300',
    activeBg:
      'bg-gradient-to-r from-emerald-600/85 via-teal-600/80 to-emerald-700/85 shadow-[0_0_18px_rgba(16,185,129,0.45),inset_0_1px_0_rgba(255,255,255,0.35)]',
    inactiveBg:
      'bg-gradient-to-b from-[#142F30] to-[#0E2122] border-[#2B6460] hover:from-[#1B3F40] hover:to-[#132D2E] hover:border-emerald-400/75',
  },
  {
    id: 'crossover',
    step: 4,
    label: 'Crossover',
    sub: 'HPF / LPF',
    icon: GitBranch,
    accentClass: 'text-amber-300',
    activeBorder: 'border-amber-300',
    activeBg:
      'bg-gradient-to-r from-amber-600/85 via-orange-600/80 to-amber-700/85 shadow-[0_0_18px_rgba(245,158,11,0.45),inset_0_1px_0_rgba(255,255,255,0.35)]',
    inactiveBg:
      'bg-gradient-to-b from-[#2F2516] to-[#20190F] border-[#6E5328] hover:from-[#3F321E] hover:to-[#2C2214] hover:border-amber-400/75',
  },
  {
    id: 'amplifier',
    step: 5,
    label: 'Amplification',
    sub: 'Power Amp',
    icon: Zap,
    accentClass: 'text-violet-300',
    activeBorder: 'border-violet-300',
    activeBg:
      'bg-gradient-to-r from-violet-600/85 via-purple-600/80 to-violet-700/85 shadow-[0_0_18px_rgba(167,139,250,0.45),inset_0_1px_0_rgba(255,255,250,0.35)]',
    inactiveBg:
      'bg-gradient-to-b from-[#261D40] to-[#1A132D] border-[#54408C] hover:from-[#332756] hover:to-[#231A3D] hover:border-violet-400/75',
  },
  {
    id: 'speakers',
    step: 6,
    label: 'Speakers',
    sub: 'Patch Wiring',
    icon: Speaker,
    accentClass: 'text-sky-200',
    activeBorder: 'border-sky-300',
    activeBg:
      'bg-gradient-to-r from-blue-600/85 via-sky-600/80 to-blue-700/85 shadow-[0_0_18px_rgba(56,189,248,0.45),inset_0_1px_0_rgba(255,255,255,0.35)]',
    inactiveBg:
      'bg-gradient-to-b from-[#172D46] to-[#102033] border-[#335F8F] hover:from-[#203D5E] hover:to-[#162B44] hover:border-sky-400/75',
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
      aria-label="6-Stage Real-World Audio Signal Flow Navigation"
      className="shrink-0 px-2.5 py-1.5 bg-[#03060C] border-t-2 border-[#263B59] shadow-[0_-6px_18px_rgba(0,0,0,0.65)] flex items-center gap-1.5 overflow-x-auto"
    >
      {/* 6-Stage Interlocking High-Contrast Chevron Rail */}
      <div className="flex-1 min-w-0 grid grid-cols-6 gap-1.5">
        {PIPELINE_STAGES.map((stage, idx) => {
          const Icon = stage.icon;
          const isActive = activeModule === stage.id;
          return (
            <button
              key={stage.id}
              type="button"
              role="tab"
              aria-selected={isActive}
              onClick={() => onSelectModule(stage.id)}
              style={{
                clipPath:
                  idx === 0
                    ? 'polygon(0% 0%, calc(100% - 10px) 0%, 100% 50%, calc(100% - 10px) 100%, 0% 100%)'
                    : idx === PIPELINE_STAGES.length - 1
                      ? 'polygon(0% 0%, 100% 0%, 100% 100%, 0% 100%, 10px 50%)'
                      : 'polygon(0% 0%, calc(100% - 10px) 0%, 100% 50%, calc(100% - 10px) 100%, 0% 100%, 10px 50%)',
              }}
              className={`group relative flex items-center justify-center gap-2 px-3.5 py-2 border font-mono transition-all cursor-pointer min-w-[128px] ${
                isActive
                  ? `${stage.activeBg} ${stage.activeBorder} text-white`
                  : `${stage.inactiveBg} text-slate-100 hover:text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.1)]`
              }`}
              title={`Stage ${stage.step}: ${stage.label} (${stage.sub})`}
            >
              <span
                className={`w-4 h-4 rounded-full flex items-center justify-center text-[9px] font-black shrink-0 ${
                  isActive
                    ? 'bg-black/40 text-white ring-1 ring-white/50'
                    : 'bg-[#070D17]/90 text-slate-200 ring-1 ring-white/20 group-hover:ring-white/40'
                }`}
              >
                {stage.step}
              </span>
              <Icon className={`w-3.5 h-3.5 shrink-0 ${isActive ? 'text-white' : stage.accentClass}`} />
              <div className="flex flex-col items-start leading-tight min-w-0">
                <span className="text-[10.5px] font-bold tracking-wide truncate">{stage.label}</span>
                <span
                  className={`text-[8.5px] truncate ${
                    isActive ? 'text-white/90 font-semibold' : 'text-slate-300 group-hover:text-white'
                  }`}
                >
                  {stage.step >= 3 ? `${outputCount}× ${stage.sub}` : stage.sub}
                </span>
              </div>
              {engineRunning && isActive && (
                <span className="w-2 h-2 rounded-full bg-emerald-300 ring-2 ring-emerald-950/80 shadow-[0_0_8px_rgba(52,211,153,0.95)] shrink-0" />
              )}
            </button>
          );
        })}
      </div>
    </nav>
  );
};
