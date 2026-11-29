import React, { useMemo, useState } from 'react';
import { Cable, Power, Sparkles, Unplug } from 'lucide-react';
import type { SpeakerZone } from '../types/audio.ts';
import type { OutputJackEndpoint } from '../utils/jackTopology.ts';

interface RealWireAmpPatchbayProps {
  zones: SpeakerZone[];
  onUpdateZone: (id: string, patch: Partial<SpeakerZone>) => void;
  onAddZone?: (name?: string, role?: SpeakerZone['role']) => void;
  outputDevices: MediaDeviceInfo[];
  outputJackEndpoints: OutputJackEndpoint[];
  preferredOutputDeviceId: string;
  onSelectOutputDevice?: (deviceId: string) => void;
}

interface PhysicalSocket {
  socketId: string;
  kind: 'jack' | 'device';
  label: string;
  sublabel: string;
  colorHex: string;
  deviceId: string;
  jackId?: string;
}

const ROLE_DSP_DEFAULTS: Record<
  SpeakerZone['role'],
  { tag: string; crossoverHz: number; crossoverSlope: SpeakerZone['crossoverSlope']; color: string }
> = {
  'main-lr': { tag: 'TOP 80Hz HPF', crossoverHz: 80, crossoverSlope: 'LR24', color: '#10B981' },
  'sub': { tag: 'SUB 80Hz LPF', crossoverHz: 80, crossoverSlope: 'LR24', color: '#F59E0B' },
  'stage-monitor': { tag: 'MON 100Hz HPF', crossoverHz: 100, crossoverSlope: 'LR24', color: '#38BDF8' },
  'rear-fill': { tag: 'REAR 80Hz + DLY', crossoverHz: 80, crossoverSlope: 'LR24', color: '#A78BFA' },
  'center': { tag: 'CTR 100Hz HPF', crossoverHz: 100, crossoverSlope: 'LR24', color: '#FB923C' },
  'overflow': { tag: 'FULL RANGE', crossoverHz: 80, crossoverSlope: 'None', color: '#94A3B8' },
};

export const RealWireAmpPatchbay: React.FC<RealWireAmpPatchbayProps> = ({
  zones,
  onUpdateZone,
  outputDevices,
  outputJackEndpoints,
  preferredOutputDeviceId,
  onSelectOutputDevice,
}) => {
  const [selectedBusId, setSelectedBusId] = useState<string | null>(zones[0]?.id ?? null);
  const [rigNotice, setRigNotice] = useState<string | null>(null);

  const sockets = useMemo<PhysicalSocket[]>(() => {
    const list: PhysicalSocket[] = [];
    for (const jack of outputJackEndpoints) {
      list.push({
        socketId: `jack:${jack.jackId}`,
        kind: 'jack',
        label: `${jack.label} (${jack.jackColorName} Jack)`,
        sublabel: `CH ${jack.channelIndices[0]}/${jack.channelIndices[1]} · ${jack.parentDeviceLabel}`,
        colorHex: jack.jackColorHex,
        deviceId: jack.parentDeviceId,
        jackId: jack.jackId,
      });
    }
    outputDevices.forEach((dev, idx) => {
      if (!dev.deviceId) return;
      list.push({
        socketId: `dev:${dev.deviceId}`,
        kind: 'device',
        label: dev.label || `Audio Output ${idx + 1}`,
        sublabel: dev.deviceId === preferredOutputDeviceId ? 'Primary Monitor / PA Port' : 'Physical Amplifier Port',
        colorHex: dev.deviceId === preferredOutputDeviceId ? '#10B981' : '#38BDF8',
        deviceId: dev.deviceId,
      });
    });
    return list;
  }, [outputDevices, outputJackEndpoints, preferredOutputDeviceId]);

  const resolveSocketForZone = (z: SpeakerZone): PhysicalSocket | null => {
    if (z.outputJackId) {
      return sockets.find((s) => s.jackId === z.outputJackId) ?? null;
    }
    if (z.hardwareOutputId) {
      return sockets.find((s) => s.kind === 'device' && s.deviceId === z.hardwareOutputId) ?? null;
    }
    return null;
  };

  const handlePlugCable = (socket: PhysicalSocket) => {
    const targetZone = zones.find((z) => z.id === selectedBusId) ?? zones[0];
    if (!targetZone) return;

    const dspPreset = ROLE_DSP_DEFAULTS[targetZone.role];
    if (socket.kind === 'jack' && socket.jackId) {
      // Clear any other zone on the same discrete jack so each jack stays 1:1
      for (const other of zones) {
        if (other.id !== targetZone.id && other.outputJackId === socket.jackId) {
          onUpdateZone(other.id, { outputJackId: undefined });
        }
      }
      onUpdateZone(targetZone.id, {
        outputJackId: socket.jackId,
        hardwareOutputId: socket.deviceId,
        hardwareOutput: socket.label,
        crossoverHz: dspPreset.crossoverHz,
        crossoverSlope: dspPreset.crossoverSlope,
        mute: false,
      });
    } else {
      onUpdateZone(targetZone.id, {
        outputJackId: undefined,
        hardwareOutputId: socket.deviceId,
        hardwareOutput: socket.label,
        crossoverHz: dspPreset.crossoverHz,
        crossoverSlope: dspPreset.crossoverSlope,
        mute: false,
      });
    }
    setRigNotice(`WIRED: ${targetZone.name} → ${socket.label} (${dspPreset.tag})`);
    window.setTimeout(() => setRigNotice(null), 4000);
  };

  const handleApplyQuickRig = (preset: 'mon-pa' | 'tops-sub' | 'full-rig') => {
    if (sockets.length === 0) return;

    const realDevices = outputDevices.filter((d) => d.deviceId && d.deviceId !== 'default');
    const monZone = zones.find((z) => z.role === 'stage-monitor') ?? zones[1];
    const mainZone = zones.find((z) => z.role === 'main-lr') ?? zones[0];
    const subZone = zones.find((z) => z.role === 'sub') ?? zones[2];
    const rearZone = zones.find((z) => z.role === 'rear-fill' || z.role === 'overflow') ?? zones[3];

    if (preset === 'mon-pa') {
      const monDev = realDevices[0] ?? outputDevices[0];
      const paDev = realDevices[1] ?? realDevices[0] ?? outputDevices[0];
      if (monDev && onSelectOutputDevice) onSelectOutputDevice(monDev.deviceId);
      if (monZone && monDev) {
        onUpdateZone(monZone.id, {
          outputJackId: undefined,
          hardwareOutputId: monDev.deviceId,
          hardwareOutput: monDev.label || 'Monitor Out',
          crossoverHz: 100,
          crossoverSlope: 'LR24',
          mute: false,
        });
      }
      if (mainZone && paDev) {
        onUpdateZone(mainZone.id, {
          outputJackId: undefined,
          hardwareOutputId: paDev.deviceId,
          hardwareOutput: paDev.label || 'Main PA Out',
          crossoverHz: 80,
          crossoverSlope: 'None',
          mute: false,
        });
      }
      setRigNotice('WIRED: Monitor on Output 1 + Main PA on Output 2 (both active)');
    } else if (preset === 'tops-sub') {
      const frontJack = outputJackEndpoints.find((j) => j.slot === 'front-lr');
      const subJack = outputJackEndpoints.find((j) => j.slot === 'center-lfe');
      if (frontJack && subJack) {
        if (mainZone) {
          onUpdateZone(mainZone.id, {
            outputJackId: frontJack.jackId,
            hardwareOutputId: frontJack.parentDeviceId,
            hardwareOutput: `${frontJack.label} (Green)`,
            crossoverHz: 80,
            crossoverSlope: 'LR24',
            mute: false,
          });
        }
        if (subZone) {
          onUpdateZone(subZone.id, {
            role: 'sub',
            outputJackId: subJack.jackId,
            hardwareOutputId: subJack.parentDeviceId,
            hardwareOutput: `${subJack.label} (Orange)`,
            crossoverHz: 80,
            crossoverSlope: 'LR24',
            mute: false,
          });
        }
      } else {
        const devA = realDevices[0] ?? outputDevices[0];
        const devB = realDevices[1] ?? devA;
        if (mainZone && devA) {
          onUpdateZone(mainZone.id, {
            outputJackId: undefined,
            hardwareOutputId: devA.deviceId,
            hardwareOutput: devA.label || 'Main Tops',
            crossoverHz: 80,
            crossoverSlope: 'LR24',
            mute: false,
          });
        }
        if (subZone && devB) {
          onUpdateZone(subZone.id, {
            role: 'sub',
            outputJackId: undefined,
            hardwareOutputId: devB.deviceId,
            hardwareOutput: devB.label || 'Subwoofer',
            crossoverHz: 80,
            crossoverSlope: 'LR24',
            mute: false,
          });
        }
      }
      setRigNotice('WIRED: 2.1 System — Tops high-passed @ 80Hz + Sub low-passed @ 80Hz');
    } else {
      // Full Church Rig: distribute across PCIe jacks if present, otherwise round-robin physical outputs
      const orderedZones = [mainZone, subZone, rearZone, monZone].filter((z): z is SpeakerZone => Boolean(z));
      if (outputJackEndpoints.length >= 3) {
        const jackOrder = ['front-lr', 'center-lfe', 'rear-lr', 'side-lr'] as const;
        orderedZones.forEach((z, i) => {
          const jack = outputJackEndpoints.find((j) => j.slot === jackOrder[i]);
          if (jack) {
            const def = ROLE_DSP_DEFAULTS[z.role];
            onUpdateZone(z.id, {
              outputJackId: jack.jackId,
              hardwareOutputId: jack.parentDeviceId,
              hardwareOutput: `${jack.label} (${jack.jackColorName})`,
              crossoverHz: def.crossoverHz,
              crossoverSlope: def.crossoverSlope,
              mute: false,
            });
          }
        });
      } else {
        orderedZones.forEach((z, i) => {
          const dev = realDevices[i % Math.max(1, realDevices.length)] ?? outputDevices[0];
          if (dev) {
            const def = ROLE_DSP_DEFAULTS[z.role];
            onUpdateZone(z.id, {
              outputJackId: undefined,
              hardwareOutputId: dev.deviceId,
              hardwareOutput: dev.label || `Amp ${i + 1}`,
              crossoverHz: def.crossoverHz,
              crossoverSlope: def.crossoverSlope,
              mute: false,
            });
          }
        });
      }
      setRigNotice('WIRED: Full Church Rig — all amplifiers active with role crossovers');
    }
    window.setTimeout(() => setRigNotice(null), 4500);
  };

  return (
    <div className="relative rounded-xl hw-deck p-4 space-y-3">
      <span className="hw-screw top-2 left-2" aria-hidden="true" />
      <span className="hw-screw top-2 right-2" aria-hidden="true" />

      {/* Header + 1-Click Quick Rig Presets */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800 pb-2.5 px-3">
        <div className="flex items-center gap-2">
          <Cable className="w-4 h-4 text-emerald-400" />
          <div>
            <h3 className="font-display text-sm font-bold text-white">
              REAL-WIRE AMP PATCHBAY (3-STEP VISUAL WIRING)
            </h3>
            <p className="font-mono text-[10px] text-slate-400">
              1. Pick a Quick Rig OR click a Console Amp Bus → 2. Click any Physical Output Socket to plug the wire
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[10px]">
          <button
            type="button"
            onClick={() => handleApplyQuickRig('mon-pa')}
            className="px-2.5 py-1 rounded hw-key !bg-none !bg-sky-500/20 !border-sky-400/50 !text-sky-200 font-bold flex items-center gap-1 cursor-pointer"
          >
            <Sparkles className="w-3 h-3" />
            1. MON + MAIN PA
          </button>
          <button
            type="button"
            onClick={() => handleApplyQuickRig('tops-sub')}
            className="px-2.5 py-1 rounded hw-key !bg-none !bg-amber-500/20 !border-amber-400/50 !text-amber-200 font-bold flex items-center gap-1 cursor-pointer"
          >
            <Sparkles className="w-3 h-3" />
            2. 2.1 TOPS + SUB
          </button>
          <button
            type="button"
            onClick={() => handleApplyQuickRig('full-rig')}
            className="px-2.5 py-1 rounded hw-key !bg-none !bg-emerald-500/20 !border-emerald-400/50 !text-emerald-200 font-bold flex items-center gap-1 cursor-pointer"
          >
            <Sparkles className="w-3 h-3" />
            3. FULL CHURCH RIG
          </button>
        </div>
      </div>

      {rigNotice && (
        <div className="px-3 py-1.5 rounded border border-emerald-500/50 bg-emerald-950/50 text-emerald-200 font-mono text-[10.5px] flex items-center gap-2">
          <span className="hw-lamp" data-on="green" style={{ width: 6, height: 6 }} aria-hidden="true" />
          <span>{rigNotice}</span>
        </div>
      )}

      {/* 3-Column Visual Wire Patchbay: Console Buses | Virtual Cables | Physical Output Sockets */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-3 items-start">
        {/* LEFT: Console Amp Buses */}
        <div className="lg:col-span-5 space-y-1.5">
          <div className="font-mono text-[9.5px] font-bold uppercase tracking-wider hw-engraved px-1">
            STEP 1 · CONSOLE AMP BUSES (SELECT TO WIRE)
          </div>
          {zones.map((z) => {
            const isSel = selectedBusId === z.id;
            const plugged = resolveSocketForZone(z);
            const dspInfo = ROLE_DSP_DEFAULTS[z.role];
            return (
              <div
                key={`wire-bus-${z.id}`}
                onClick={() => setSelectedBusId(z.id)}
                className={`p-2 rounded-lg border transition cursor-pointer space-y-1.5 ${
                  isSel
                    ? 'border-sky-400 bg-[#111E30] shadow-[0_0_12px_rgba(56,189,248,0.2)]'
                    : 'border-slate-800 bg-[#090D14] hover:border-slate-600'
                }`}
              >
                <div className="flex items-center justify-between gap-2 font-mono">
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className="w-2.5 h-2.5 rounded-full shrink-0 border border-white/30"
                      style={{ backgroundColor: dspInfo.color }}
                    />
                    <span className="text-xs font-bold text-white truncate">{z.name}</span>
                    <span className="px-1.5 py-0.5 rounded bg-[#05080D] border border-slate-700 text-[8.5px] text-sky-300 shrink-0">
                      {z.role === 'sub'
                        ? `LPF ${z.crossoverHz}Hz`
                        : z.crossoverSlope === 'None'
                          ? 'FULL'
                          : `HPF ${z.crossoverHz}Hz`}
                    </span>
                  </div>

                  <div className="flex items-center gap-1 shrink-0">
                    {plugged && (
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          onUpdateZone(z.id, { outputJackId: undefined, hardwareOutputId: undefined, hardwareOutput: 'Unplugged' });
                        }}
                        title="Unplug wire"
                        className="p-1 rounded border border-slate-700 text-slate-400 hover:text-rose-300"
                      >
                        <Unplug className="w-3 h-3" />
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        onUpdateZone(z.id, { mute: !z.mute });
                      }}
                      className={`px-2 py-0.5 rounded text-[9px] font-bold border flex items-center gap-1 cursor-pointer ${
                        z.mute
                          ? 'bg-rose-950/50 border-rose-500/50 text-rose-300'
                          : 'bg-emerald-500/20 border-emerald-400/60 text-emerald-300'
                      }`}
                    >
                      <Power className="w-2.5 h-2.5" />
                      {z.mute ? 'OFF' : 'ON'}
                    </button>
                  </div>
                </div>

                {/* Inline Level + Wire Readout */}
                <div className="flex items-center gap-2 font-mono text-[9px]">
                  <input
                    type="range"
                    min={-24}
                    max={6}
                    step={0.5}
                    value={z.levelDb}
                    onClick={(e) => e.stopPropagation()}
                    onChange={(e) => onUpdateZone(z.id, { levelDb: Number(e.target.value) })}
                    className="w-24 studio-slider"
                    aria-label={`${z.name} Amp Level`}
                  />
                  <span className="text-slate-300 tabular-nums w-12">
                    {z.levelDb > 0 ? `+${z.levelDb.toFixed(1)}` : z.levelDb.toFixed(1)}dB
                  </span>
                  <span className="truncate text-emerald-300/90 flex-1 text-right">
                    {plugged ? `→ ${plugged.label}` : '⚡ Click a port on right →'}
                  </span>
                </div>
              </div>
            );
          })}
        </div>

        {/* MIDDLE: Live Patch Cable Visualizer */}
        <div className="lg:col-span-2 hidden lg:flex flex-col items-center justify-center py-4">
          <div className="w-full h-[240px] rounded-lg border border-slate-800/80 bg-[#05080D] p-2 flex flex-col items-center justify-center">
            <svg viewBox="0 0 120 220" className="w-full h-full">
              {zones.slice(0, 6).map((z, idx) => {
                const plugged = resolveSocketForZone(z);
                const y1 = 22 + idx * 34;
                const sockIdx = plugged ? Math.min(5, sockets.findIndex((s) => s.socketId === plugged.socketId)) : idx;
                const y2 = 22 + Math.max(0, sockIdx) * 34;
                const color = ROLE_DSP_DEFAULTS[z.role].color;
                return (
                  <g key={`cable-${z.id}`}>
                    <circle cx={10} cy={y1} r={4} fill={plugged && !z.mute ? color : '#334155'} />
                    {plugged ? (
                      <path
                        d={`M 14 ${y1} C 55 ${y1}, 65 ${y2}, 106 ${y2}`}
                        fill="none"
                        stroke={z.mute ? '#475569' : color}
                        strokeWidth={z.mute ? 1.5 : 3}
                        strokeDasharray={z.mute ? '4 3' : undefined}
                        opacity={z.mute ? 0.45 : 0.9}
                      />
                    ) : (
                      <line
                        x1={14}
                        y1={y1}
                        x2={50}
                        y2={y1}
                        stroke="#334155"
                        strokeWidth={1.5}
                        strokeDasharray="3 3"
                      />
                    )}
                    <circle cx={110} cy={y2} r={4} fill={plugged && !z.mute ? color : '#1E293B'} />
                  </g>
                );
              })}
            </svg>
            <span className="font-mono text-[8px] text-slate-500 uppercase tracking-wider mt-1">
              LIVE PATCH HARNESS
            </span>
          </div>
        </div>

        {/* RIGHT: Physical Output Sockets & PCIe Jacks */}
        <div className="lg:col-span-5 space-y-1.5">
          <div className="font-mono text-[9.5px] font-bold uppercase tracking-wider hw-engraved px-1">
            STEP 2 · PHYSICAL AMP SOCKETS (CLICK TO PLUG WIRE)
          </div>
          <div className="space-y-1.5 max-h-[300px] overflow-y-auto pr-0.5">
            {sockets.length === 0 ? (
              <div className="p-4 rounded-lg border border-dashed border-slate-700 bg-[#070A10] text-center font-mono text-[10px] text-slate-400">
                No output ports found. Click SCAN above to detect your soundcard outputs.
              </div>
            ) : (
              sockets.map((sock) => {
                const wiredZones = zones.filter((z) =>
                  sock.kind === 'jack'
                    ? z.outputJackId === sock.jackId
                    : !z.outputJackId && z.hardwareOutputId === sock.deviceId
                );
                const isWired = wiredZones.length > 0;
                return (
                  <button
                    key={sock.socketId}
                    type="button"
                    onClick={() => handlePlugCable(sock)}
                    className={`w-full p-2 rounded-lg border text-left transition flex items-center justify-between gap-2 cursor-pointer font-mono ${
                      isWired
                        ? 'border-emerald-500/60 bg-[#0A1814]'
                        : 'border-slate-800 bg-[#090D14] hover:border-sky-400/70 hover:bg-[#0D1724]'
                    }`}
                  >
                    <div className="flex items-center gap-2 min-w-0">
                      <span
                        className="w-3.5 h-3.5 rounded-full border-2 border-white/30 shrink-0"
                        style={{ backgroundColor: sock.colorHex }}
                      />
                      <div className="min-w-0">
                        <div className="text-[10.5px] font-bold text-white truncate">{sock.label}</div>
                        <div className="text-[8.5px] text-slate-400 truncate">{sock.sublabel}</div>
                      </div>
                    </div>

                    <div className="shrink-0 text-right">
                      {isWired ? (
                        <span className="px-2 py-0.5 rounded bg-emerald-500/20 border border-emerald-400/50 text-emerald-300 text-[9px] font-bold">
                          ● {wiredZones.map((w) => w.name).join(', ')}
                        </span>
                      ) : (
                        <span className="px-2 py-0.5 rounded bg-slate-800 border border-slate-700 text-sky-300 text-[9px] font-bold">
                          PLUG WIRE
                        </span>
                      )}
                    </div>
                  </button>
                );
              })
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
