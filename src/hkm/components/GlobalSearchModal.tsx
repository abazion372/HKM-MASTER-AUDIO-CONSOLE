import React, { useMemo, useState } from 'react';
import { Search, GitBranch, ArrowRight, X } from 'lucide-react';
import type { InputChannel, ModuleId, SpeakerZone } from '../types/audio.ts';

interface GlobalSearchModalProps {
  open: boolean;
  onClose: () => void;
  channels: InputChannel[];
  zones: SpeakerZone[];
  onNavigateModule: (mod: ModuleId) => void;
  onOpenSignalJourney: (channelId: string) => void;
}

const WORKSPACE_LIST: { id: ModuleId; label: string; group: string }[] = [
  { id: 'flow', label: 'Master Signal Flow Overview', group: 'Signal Flow' },
  { id: 'input', label: 'Stage 1 · Audio Inputs & Preamp', group: 'Signal Flow' },
  { id: 'mixing', label: 'Stage 2 · Mixing Console', group: 'Signal Flow' },
  { id: 'dsp', label: 'Stage 3 · Main DSP Processor', group: 'Signal Flow' },
  { id: 'eq', label: 'Stage 4 · Per-Output Parametric EQ', group: 'Signal Flow' },
  { id: 'crossover', label: 'Stage 5 · Per-Output Crossover (HPF/LPF)', group: 'Signal Flow' },
  { id: 'amplifier', label: 'Stage 6 · Per-Output Power Amplifiers', group: 'Signal Flow' },
  { id: 'speakers', label: 'Stage 7 · Speakers & Traceable Patchbay', group: 'Signal Flow' },
  { id: 'feedback', label: 'Feedback Analyzer & Ring-Out (RTA)', group: 'Utilities' },
  { id: 'acoustics', label: 'Room Acoustics & RT60', group: 'Utilities' },
  { id: 'livestream', label: 'Livestream & OBS Sync', group: 'Utilities' },
  { id: 'soundcheck', label: 'Automated Soundcheck', group: 'Utilities' },
  { id: 'presets', label: 'Service Presets & Snapshots', group: 'Utilities' },
  { id: 'ai-engineer', label: 'AI Sound Engineer', group: 'Utilities' },
  { id: 'midi', label: 'MIDI & Keyboard Mapping', group: 'Utilities' },
  { id: 'hardware', label: 'Hardware & Audio Diagnostics', group: 'Utilities' },
  { id: 'recorder', label: 'Multitrack Live Service Recorder', group: 'Utilities' },
];

export const GlobalSearchModal: React.FC<GlobalSearchModalProps> = ({
  open,
  onClose,
  channels,
  zones,
  onNavigateModule,
  onOpenSignalJourney,
}) => {
  const [query, setQuery] = useState('');

  const results = useMemo(() => {
    const q = query.trim().toLowerCase();
    const items: {
      id: string;
      kind: string;
      title: string;
      subtitle: string;
      onOpen: () => void;
      onTrace?: () => void;
    }[] = [];

    WORKSPACE_LIST.forEach((ws) => {
      items.push({
        id: `ws-${ws.id}`,
        kind: 'Module',
        title: ws.label,
        subtitle: ws.group,
        onOpen: () => {
          onNavigateModule(ws.id);
          onClose();
        },
      });
    });

    channels.forEach((ch) => {
      const gainDb = typeof ch.gainDb === 'number' && Number.isFinite(ch.gainDb) ? ch.gainDb : 0;
      const faderDb = typeof ch.faderDb === 'number' && Number.isFinite(ch.faderDb) ? ch.faderDb : 0;
      items.push({
        id: ch.id,
        kind: 'Channel',
        title: `CH ${String(ch.index).padStart(2, '0')} · ${ch.name}`,
        subtitle: `${ch.role} · Gain +${gainDb}dB · Fader ${faderDb.toFixed(1)}dB`,
        onOpen: () => {
          onNavigateModule('mixing');
          onClose();
        },
        onTrace: () => {
          onClose();
          onOpenSignalJourney(ch.id);
        },
      });
    });

    zones.forEach((z) => {
      const delayMs = typeof z.delayMs === 'number' && Number.isFinite(z.delayMs) ? z.delayMs : 0;
      const levelDb = typeof z.levelDb === 'number' && Number.isFinite(z.levelDb) ? z.levelDb : 0;
      items.push({
        id: z.id,
        kind: 'Speaker Zone',
        title: z.name,
        subtitle: `Delay ${delayMs.toFixed(1)} ms · Level ${levelDb.toFixed(1)} dB`,
        onOpen: () => {
          onNavigateModule('speakers');
          onClose();
        },
      });
    });

    if (!q) return items.slice(0, 14);
    return items.filter(
      (i) =>
        i.title.toLowerCase().includes(q) ||
        i.subtitle.toLowerCase().includes(q) ||
        i.kind.toLowerCase().includes(q)
    );
  }, [query, channels, zones, onNavigateModule, onOpenSignalJourney, onClose]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 bg-black/75 backdrop-blur-xs flex items-start justify-center pt-16 p-4"
      role="dialog"
      aria-modal="true"
      aria-label="Global Command & Patch Search"
      onClick={onClose}
    >
      <div
        className="w-full max-w-2xl rounded-xl border border-sky-500/40 bg-[#0A0F18] shadow-2xl overflow-hidden"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="px-4 py-3 bg-[#0D1320] border-b border-slate-800 flex items-center gap-3">
          <Search className="w-4 h-4 text-sky-400 shrink-0" />
          <input
            autoFocus
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search channels, modules, speaker zones, or signal paths… (Ctrl+K)"
            className="w-full bg-transparent text-sm text-slate-100 placeholder:text-slate-500 focus:outline-none"
          />
          <button
            type="button"
            onClick={onClose}
            className="p-1 rounded hover:bg-slate-800 text-slate-400 cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="max-h-96 overflow-y-auto divide-y divide-slate-800/70">
          {results.length === 0 ? (
            <div
              className="p-6 flex items-center justify-center gap-2 text-xs font-mono text-slate-500 uppercase tracking-wider"
              title="No matching channels, modules, or speaker zones."
            >
              <span
                aria-hidden="true"
                className="hw-lamp"
                style={{ width: 6, height: 6 }}
              />
              No Match
            </div>
          ) : (
            results.map((item) => (
              <div
                key={item.id}
                className="px-4 py-2.5 flex items-center justify-between gap-3 hover:bg-sky-500/10 transition"
              >
                <button
                  type="button"
                  onClick={item.onOpen}
                  className="flex-1 text-left min-w-0 cursor-pointer"
                >
                  <div className="flex items-center gap-2">
                    <span className="px-1.5 py-0.5 rounded bg-slate-800 text-sky-300 font-mono text-[9px] font-bold uppercase">
                      {item.kind}
                    </span>
                    <span className="text-xs font-semibold text-white truncate">{item.title}</span>
                  </div>
                  <div className="text-[11px] font-mono text-slate-400 truncate mt-0.5">
                    {item.subtitle}
                  </div>
                </button>

                <div className="flex items-center gap-1.5 shrink-0">
                  {item.onTrace && (
                    <button
                      type="button"
                      onClick={item.onTrace}
                      title="Trace signal journey"
                      className="px-2 py-1 rounded border hw-key !bg-none !bg-emerald-500/15 !border-emerald-500/40 !text-emerald-300 hover:!bg-emerald-500/30 font-mono text-[10px] font-bold flex items-center gap-1 cursor-pointer"
                    >
                      <GitBranch className="w-3 h-3" />
                      Trace
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={item.onOpen}
                    title="Open"
                    className="p-1.5 rounded border hw-key !text-slate-300 cursor-pointer"
                  >
                    <ArrowRight className="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
