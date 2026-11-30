'use client';

import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  Cable,
  CheckCircle2,
  Plus,
  RefreshCw,
  Sliders,
  Trash2,
  Unplug,
  Volume2,
  VolumeX,
  Wand2,
  X,
} from 'lucide-react';
import type { AudioOutputDevice, SpeakerZone } from '../types/audio';
import type { OutputJackEndpoint } from '../utils/jackTopology';
import { buildAutoJackAssignments } from '../utils/jackTopology';

export interface TraceableOutputPatchbayProps {
  zones: SpeakerZone[];
  outputDevices: AudioOutputDevice[];
  outputJackEndpoints?: OutputJackEndpoint[];
  preferredOutputDeviceId?: string;
  preferredStreamOutputDeviceId?: string;
  onSelectOutputDevice?: (deviceId: string) => void;
  onSelectStreamOutputDevice?: (deviceId: string) => void;
  onUpdateZone?: (zoneId: string, patch: Partial<SpeakerZone>) => void;
  onAddZone?: (name?: string, role?: SpeakerZone['role']) => void;
  onRemoveZone?: (zoneId: string) => void;
  onScanAudioDevices?: () => void | Promise<unknown>;
  engineRunning?: boolean;
}

interface WireConnection {
  id: string;
  sourceId: string;
  sourceLabel: string;
  targetId: string;
  targetLabel: string;
  color: string;
  isLive: boolean;
  onDisconnect: () => void;
}

interface Point {
  x: number;
  y: number;
}

const SPEAKER_ROLE_OPTIONS: { value: SpeakerZone['role']; label: string }[] = [
  { value: 'main-lr', label: 'Main Speakers' },
  { value: 'sub', label: 'Subwoofers' },
  { value: 'midrange', label: 'Midrange Speakers' },
  { value: 'rear-fill', label: 'Fill Speakers' },
  { value: 'delay', label: 'Delay Speakers' },
  { value: 'center', label: 'Center Cluster' },
  { value: 'stage-monitor', label: 'Stage Monitor' },
  { value: 'overflow', label: 'Overflow / Aux' },
];

function getRoleColor(role: SpeakerZone['role']): string {
  switch (role) {
    case 'main-lr':
      return '#38bdf8'; // sky-400
    case 'sub':
      return '#f59e0b'; // amber-500
    case 'midrange':
      return '#10b981'; // emerald-500
    case 'rear-fill':
      return '#a855f7'; // purple-500
    case 'delay':
      return '#f43f5e'; // rose-500
    case 'center':
      return '#fb923c'; // orange-400
    case 'stage-monitor':
      return '#14b8a6'; // teal-500
    case 'overflow':
      return '#ec4899'; // pink-500
    default:
      return '#38bdf8';
  }
}

export const TraceableOutputPatchbay: React.FC<TraceableOutputPatchbayProps> = ({
  zones,
  outputDevices,
  outputJackEndpoints = [],
  preferredOutputDeviceId = '',
  preferredStreamOutputDeviceId = '',
  onSelectOutputDevice,
  onSelectStreamOutputDevice,
  onUpdateZone,
  onAddZone,
  onRemoveZone,
  onScanAudioDevices,
  engineRunning = false,
}) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const sourceSocketRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const targetSocketRefs = useRef<Record<string, HTMLButtonElement | null>>({});

  const [armedSourceId, setArmedSourceId] = useState<string | null>(null);
  const [hoveredWireId, setHoveredWireId] = useState<string | null>(null);
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const [coords, setCoords] = useState<Record<string, { start: Point; end: Point }>>({});
  const [routeNotice, setRouteNotice] = useState<string | null>(null);
  const availableOutputDevices = useMemo(
    () => outputDevices.filter((device) => device.deviceId && device.deviceId !== 'default' && device.deviceId !== 'communications'),
    [outputDevices]
  );

  const setSourceRef = useCallback(
    (id: string) => (el: HTMLButtonElement | null) => {
      sourceSocketRefs.current[id] = el;
    },
    []
  );

  const setTargetRef = useCallback(
    (id: string) => (el: HTMLButtonElement | null) => {
      targetSocketRefs.current[id] = el;
    },
    []
  );

  // Resolve human-readable target labels
  const getDeviceLabel = useCallback(
    (deviceId: string) => {
      if (!deviceId) {
        return outputDevices.find((device) => device.isDefault)?.label || 'OS default route';
      }
      const found = outputDevices.find((d) => d.deviceId === deviceId);
      return found?.label || 'Unavailable endpoint';
    },
    [outputDevices]
  );

  const activeEndpointId = preferredOutputDeviceId || outputDevices.find((device) => device.isDefault)?.deviceId || '';
  const mainZoneId =
    zones.find((zone) => zone.role === 'main-lr' && zone.hardwareOutputId === activeEndpointId)?.id ||
    zones.find((zone) => zone.role === 'main-lr')?.id ||
    zones.find((zone) => zone.hardwareOutputId === activeEndpointId)?.id ||
    zones[0]?.id;

  // Build canonical list of active wires (single source of truth)
  const wires = useMemo<WireConnection[]>(() => {
    const list: WireConnection[] = [];
    const claimedJackIds = new Set<string>();
    const claimedDeviceIds = new Set<string>();

    // 1. Main PA bus follows the selected endpoint or OS default route.
    const masterTarget = preferredOutputDeviceId ? `dev:${preferredOutputDeviceId}` : 'dev:__default__';
    list.push({
      id: 'wire:bus:master',
      sourceId: 'bus:master',
      sourceLabel: '1 · MAIN PA BUS',
      targetId: masterTarget,
      targetLabel: getDeviceLabel(preferredOutputDeviceId),
      color: '#10b981', // emerald-500
      isLive: engineRunning && (preferredOutputDeviceId
        ? outputDevices.some((device) => device.deviceId === preferredOutputDeviceId)
        : outputDevices.some((device) => device.isDefault)),
      onDisconnect: () => onSelectOutputDevice?.(''),
    });

    // 2. Dedicated Stream / OBS Bus -> Physical Device (optional)
    if (preferredStreamOutputDeviceId) {
      list.push({
        id: 'wire:bus:stream',
        sourceId: 'bus:stream',
        sourceLabel: '2 · STREAM / OBS BUS',
        targetId: `dev:${preferredStreamOutputDeviceId}`,
        targetLabel: getDeviceLabel(preferredStreamOutputDeviceId),
        color: '#06b6d4', // cyan-500
        isLive: engineRunning && outputDevices.some((device) => device.deviceId === preferredStreamOutputDeviceId),
        onDisconnect: () => onSelectStreamOutputDevice?.(''),
      });
    }

    // 3. Speaker Zones -> Discrete PCIe Jack OR Physical Output Device
    for (const z of zones) {
      if (z.outputJackId) {
        const jack = outputJackEndpoints.find((j) => j.jackId === z.outputJackId);
        const duplicateJack = claimedJackIds.has(z.outputJackId);
        claimedJackIds.add(z.outputJackId);
        list.push({
          id: `wire:zone:${z.id}`,
          sourceId: `zone:${z.id}`,
          sourceLabel: z.name,
          targetId: `jack:${z.outputJackId}`,
      targetLabel: jack ? `${jack.label} (${jack.jackColorName})` : 'Unavailable physical jack',
          color: getRoleColor(z.role),
          isLive: engineRunning && !z.mute && Boolean(jack) && jack?.connected !== false &&
            !duplicateJack && jack?.parentDeviceId === activeEndpointId,
          onDisconnect: () =>
            onUpdateZone?.(z.id, {
              outputJackId: undefined,
              hardwareOutputId: undefined,
              hardwareOutput: 'Follows Main PA',
            }),
        });
      } else if (z.hardwareOutputId) {
        const duplicateDevice = claimedDeviceIds.has(z.hardwareOutputId);
        claimedDeviceIds.add(z.hardwareOutputId);
        const isPrimaryEndpoint = z.hardwareOutputId === activeEndpointId;
        list.push({
          id: `wire:zone:${z.id}`,
          sourceId: `zone:${z.id}`,
          sourceLabel: z.name,
          targetId: `dev:${z.hardwareOutputId}`,
          targetLabel: getDeviceLabel(z.hardwareOutputId),
          color: getRoleColor(z.role),
          isLive: engineRunning && !z.mute && !duplicateDevice &&
            outputDevices.some((device) => device.deviceId === z.hardwareOutputId) &&
            (!isPrimaryEndpoint || z.id === mainZoneId),
          onDisconnect: () =>
            onUpdateZone?.(z.id, {
              outputJackId: undefined,
              hardwareOutputId: undefined,
              hardwareOutput: 'Follows Main PA',
            }),
        });
      }
    }

    return list;
  }, [
    activeEndpointId,
    engineRunning,
    getDeviceLabel,
    onSelectOutputDevice,
    onSelectStreamOutputDevice,
    onUpdateZone,
    outputJackEndpoints,
    outputDevices,
    mainZoneId,
    preferredOutputDeviceId,
    preferredStreamOutputDeviceId,
    zones,
  ]);

  // Measure exact socket center coordinates relative to containerRef
  const recalculateCoords = useCallback(() => {
    const container = containerRef.current;
    if (!container) return;
    const containerRect = container.getBoundingClientRect();
    const next: Record<string, { start: Point; end: Point }> = {};

    for (const w of wires) {
      const srcEl = sourceSocketRefs.current[w.sourceId];
      const dstEl = targetSocketRefs.current[w.targetId];
      if (!srcEl || !dstEl) continue;
      const srcRect = srcEl.getBoundingClientRect();
      const dstRect = dstEl.getBoundingClientRect();
      next[w.id] = {
        start: {
          x: srcRect.left + srcRect.width / 2 - containerRect.left,
          y: srcRect.top + srcRect.height / 2 - containerRect.top,
        },
        end: {
          x: dstRect.left + dstRect.width / 2 - containerRect.left,
          y: dstRect.top + dstRect.height / 2 - containerRect.top,
        },
      };
    }
    setCoords(next);
  }, [wires]);

  useLayoutEffect(() => {
    recalculateCoords();
  }, [recalculateCoords, zones.length, outputDevices.length, outputJackEndpoints.length]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const ro = new ResizeObserver(() => recalculateCoords());
    ro.observe(container);
    window.addEventListener('resize', recalculateCoords);
    return () => {
      ro.disconnect();
      window.removeEventListener('resize', recalculateCoords);
    };
  }, [recalculateCoords]);

  // Handle connecting an armed source to a destination target
  const handleConnectTarget = (targetType: 'device' | 'jack', targetId: string, label: string, parentDeviceId?: string) => {
    if (!armedSourceId) return;

    if (targetId !== '__default__') {
      const available = targetType === 'jack'
        ? outputJackEndpoints.some((jack) => jack.jackId === targetId)
        : outputDevices.some((device) => device.deviceId === targetId);
      if (!available) {
        setRouteNotice('That endpoint is no longer available. Scan outputs and choose a detected destination.');
        setArmedSourceId(null);
        return;
      }
    }

    if (armedSourceId === 'bus:master') {
      if (targetType === 'jack') return; // Master bus routes to a whole physical device
      onSelectOutputDevice?.(targetId === '__default__' ? '' : targetId);
      setArmedSourceId(null);
      return;
    }

    if (armedSourceId === 'bus:stream') {
      if (targetType === 'jack') return; // Stream bus routes to a whole physical device
      onSelectStreamOutputDevice?.(targetId === '__default__' ? '' : targetId);
      setArmedSourceId(null);
      return;
    }

    if (armedSourceId.startsWith('zone:')) {
      const zoneId = armedSourceId.slice('zone:'.length);
      if (targetType === 'jack') {
        const occupied = zones.find((zone) => zone.id !== zoneId && zone.outputJackId === targetId);
        if (occupied) {
          setRouteNotice(`${label} is already assigned to ${occupied.name}. Disconnect it there before reassigning.`);
          setArmedSourceId(null);
          return;
        }
        onUpdateZone?.(zoneId, {
          outputJackId: targetId,
          hardwareOutputId: parentDeviceId || undefined,
          hardwareOutput: label,
        });
      } else {
        const occupied = targetId !== '__default__'
          ? zones.find((zone) => zone.id !== zoneId && !zone.outputJackId && zone.hardwareOutputId === targetId)
          : undefined;
        if (occupied) {
          setRouteNotice(`${label} already carries ${occupied.name}. A stereo endpoint can serve one independent zone.`);
          setArmedSourceId(null);
          return;
        }
        onUpdateZone?.(zoneId, {
          outputJackId: undefined,
          hardwareOutputId: targetId === '__default__' ? undefined : targetId,
          hardwareOutput: targetId === '__default__' ? 'Follows Main PA' : label,
        });
      }
      setArmedSourceId(null);
    }
  };

  // Auto-assign only role-matched jack pairs on the currently selected or
  // OS-default endpoint. It never changes the master/stream endpoint or
  // distributes zones across arbitrary devices.
  const handleAutoPatch = () => {
    const selectedEndpointId = preferredOutputDeviceId || outputDevices.find((device) => device.isDefault)?.deviceId;
    const availableJacks = outputJackEndpoints.filter((jack) => jack.parentDeviceId === selectedEndpointId);
    if (!availableJacks.length) {
      setRouteNotice('No physical jack map is available for the active endpoint. Existing assignments were left unchanged.');
      return;
    }
    const assignments = buildAutoJackAssignments(zones, availableJacks);
    if (!assignments.length) {
      setRouteNotice('No unassigned speaker zones match the detected jack pairs.');
      return;
    }
    assignments.forEach(({ zoneId, patch }) => {
      const jack = availableJacks.find((item) => item.jackId === patch.outputJackId);
      onUpdateZone?.(zoneId, {
        ...patch,
        hardwareOutputId: jack?.parentDeviceId,
        hardwareOutput: jack ? `${jack.label} (${jack.jackColorName})` : undefined,
      });
    });
    setRouteNotice(`Assigned ${assignments.length} unassigned zone(s) to detected jack pairs.`);
    setArmedSourceId(null);
  };

  const handleClearAll = () => {
    onSelectOutputDevice?.('');
    onSelectStreamOutputDevice?.('');
    zones.forEach((z) => {
      onUpdateZone?.(z.id, {
        outputJackId: undefined,
        hardwareOutputId: undefined,
        hardwareOutput: 'Follows Main PA',
      });
    });
    setRouteNotice('All manual zone assignments and bus overrides were cleared.');
    setArmedSourceId(null);
  };

  const activeTraceWire = useMemo(() => {
    if (hoveredWireId) return wires.find((w) => w.id === hoveredWireId) || null;
    if (hoveredNodeId) {
      return wires.find((w) => w.sourceId === hoveredNodeId || w.targetId === hoveredNodeId) || null;
    }
    return null;
  }, [hoveredWireId, hoveredNodeId, wires]);

  const armedLabel = useMemo(() => {
    if (!armedSourceId) return null;
    if (armedSourceId === 'bus:master') return '1 · MAIN PA BUS';
    if (armedSourceId === 'bus:stream') return '2 · STREAM / OBS BUS';
    if (armedSourceId.startsWith('zone:')) {
      const z = zones.find((item) => `zone:${item.id}` === armedSourceId);
      return z?.name || 'Speaker Zone';
    }
    return null;
  }, [armedSourceId, zones]);

  const desktopBridge =
    typeof window !== 'undefined'
      ? (window as unknown as { hkmDesktop?: { openSoundControlPanel?: () => Promise<unknown> } }).hkmDesktop
      : undefined;

  return (
    <div className="p-4 rounded-xl border border-violet-500/30 bg-[#080C14] space-y-3">
      {/* Inline SVG flow keyframes */}
      <style>{`
        @keyframes hkmWireFlow {
          from { stroke-dashoffset: 24; }
          to { stroke-dashoffset: 0; }
        }
        .hkm-wire-flow {
          animation: hkmWireFlow 0.9s linear infinite;
        }
      `}</style>

      {/* Header + Action Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Cable className="w-4 h-4 text-violet-400" />
          <h3 className="font-mono text-xs font-bold uppercase tracking-wider text-violet-200">
            TRACEABLE OUTPUT WIRING PATCHBAY
          </h3>
          <span className="font-mono text-[10px] px-2 py-0.5 rounded bg-emerald-950/60 border border-emerald-500/30 text-emerald-300">
            ROUTES · {wires.filter((wire) => wire.isLive).length} LIVE / {wires.length} STORED
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            onClick={handleAutoPatch}
            title="Assign only unassigned zones to role-matched jack pairs on the active endpoint"
            className="flex items-center gap-1 px-2.5 py-1 rounded bg-emerald-600/20 hover:bg-emerald-600/30 border border-emerald-500/40 text-emerald-200 font-mono text-[10px] font-bold cursor-pointer"
          >
            <Wand2 className="w-3 h-3" />
            ROLE ASSIGN
          </button>
          <button
            type="button"
            onClick={handleClearAll}
            title="Reset all wires to System Default"
            className="flex items-center gap-1 px-2 py-1 rounded bg-slate-800/80 hover:bg-rose-950/50 border border-slate-700 hover:border-rose-500/40 text-slate-300 hover:text-rose-200 font-mono text-[10px] font-bold cursor-pointer"
          >
            <Unplug className="w-3 h-3" />
            CLEAR WIRES
          </button>
          {onScanAudioDevices && (
            <button
              type="button"
              onClick={onScanAudioDevices}
              className="flex items-center gap-1 px-2 py-1 rounded bg-[#0E1420] hover:bg-slate-800 border border-slate-700 text-cyan-300 font-mono text-[10px] font-bold cursor-pointer"
            >
              <RefreshCw className="w-3 h-3" />
              SCAN PORTS
            </button>
          )}
          {desktopBridge?.openSoundControlPanel && (
            <button
              type="button"
              onClick={() => void desktopBridge.openSoundControlPanel?.()}
              className="flex items-center gap-1 px-2 py-1 rounded bg-[#0E1420] hover:bg-slate-800 border border-amber-500/30 text-amber-300 font-mono text-[10px] font-bold cursor-pointer"
              title="Open Windows sound settings for the selected playback endpoint"
            >
              <Sliders className="w-3 h-3" />
              WINDOWS SOUND SETUP
            </button>
          )}
          {onAddZone && (
            <button
              type="button"
              onClick={() => onAddZone()}
              className="flex items-center gap-1 px-2.5 py-1 rounded bg-violet-600 hover:bg-violet-500 text-white font-mono text-[10px] font-bold cursor-pointer"
            >
              <Plus className="w-3 h-3" />
              ADD ZONE
            </button>
          )}
        </div>
      </div>

      {/* Beginner Guidance / Live Trace Bar */}
      <div
        className={`px-3 py-2 rounded-lg border font-mono text-[11px] flex flex-wrap items-center justify-between gap-2 transition-colors ${
          armedSourceId
            ? 'bg-amber-950/35 border-amber-500/60 text-amber-200'
            : activeTraceWire
              ? 'bg-sky-950/35 border-sky-500/50 text-sky-200'
              : 'bg-[#0B101B] border-slate-800 text-slate-400'
        }`}
      >
        {armedSourceId ? (
          <>
            <div className="flex items-center gap-2">
              <span className="w-2 h-2 rounded-full bg-amber-400 shadow-[0_0_6px_rgba(251,191,36,0.8)]" />
              <span>
                <strong className="text-amber-300">PATCH TARGET:</strong> Choose a detected{' '}
                <strong className="text-white">playback endpoint</strong>
                {armedSourceId.startsWith('zone:') ? ' or verified jack pair' : ''} for{' '}
                <strong className="text-white">{armedLabel}</strong>.
              </span>
            </div>
            <button
              type="button"
              onClick={() => setArmedSourceId(null)}
              className="px-2 py-0.5 rounded bg-slate-900 border border-slate-700 text-slate-300 hover:text-white text-[10px] cursor-pointer"
            >
              Cancel
            </button>
          </>
        ) : activeTraceWire ? (
          <div className="flex items-center gap-2">
            <span
              className="w-2.5 h-2.5 rounded-full"
              style={{ backgroundColor: activeTraceWire.color }}
            />
            <span>
              <strong className="text-white">SIGNAL TRACE:</strong>{' '}
              <span className="text-white font-bold">{activeTraceWire.sourceLabel}</span>
              {'  ➔  '}
              <span className="text-emerald-300 font-bold">{activeTraceWire.targetLabel}</span>
            </span>
          </div>
        ) : (
          <div className="flex items-center gap-2">
            <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
            <span>
              <strong className="text-slate-200">PATCHBAY:</strong>{' '}
              Select a source to trace its route. Destinations are limited to OS-enumerated endpoints and driver-reported jack maps.
            </span>
          </div>
        )}
        {routeNotice && (
          <span role="status" className="text-[10px] text-cyan-200">{routeNotice}</span>
        )}
      </div>

      {/* Main 3-Zone Patchbay: Sources (Left) | SVG Bezier Cables (Center) | Hardware Ports (Right) */}
      <div
        ref={containerRef}
        className="relative grid grid-cols-1 lg:grid-cols-12 gap-4 items-start pt-1"
      >
        {/* SVG Overlay Layer (Desktop / lg+) */}
        <svg
          className="hidden lg:block absolute inset-0 w-full h-full pointer-events-none z-10 overflow-visible"
          aria-hidden="true"
        >
          <defs>
            <filter id="hkm-wire-glow" x="-20%" y="-20%" width="140%" height="140%">
              <feGaussianBlur stdDeviation="2.5" result="blur" />
              <feMerge>
                <feMergeNode in="blur" />
                <feMergeNode in="SourceGraphic" />
              </feMerge>
            </filter>
          </defs>
          {wires.map((w) => {
            const pt = coords[w.id];
            if (!pt) return null;
            const dx = Math.max(48, (pt.end.x - pt.start.x) * 0.5);
            const pathD = `M ${pt.start.x} ${pt.start.y} C ${pt.start.x + dx} ${pt.start.y}, ${pt.end.x - dx} ${pt.end.y}, ${pt.end.x} ${pt.end.y}`;

            const isFocused =
              hoveredWireId === w.id ||
              hoveredNodeId === w.sourceId ||
              hoveredNodeId === w.targetId ||
              armedSourceId === w.sourceId;
            const somethingHovered = Boolean(hoveredWireId || hoveredNodeId);
            const opacity = somethingHovered ? (isFocused ? 1 : 0.14) : 0.88;
            const strokeWidth = isFocused ? 4 : 2.75;

            const midX = (pt.start.x + pt.end.x) / 2;
            const midY = (pt.start.y + pt.end.y) / 2;
            const canUnplug = w.id !== 'wire:bus:master' || Boolean(preferredOutputDeviceId);

            return (
              <g
                key={w.id}
                style={{ opacity, transition: 'opacity 150ms ease' }}
                className="pointer-events-auto"
                onMouseEnter={() => setHoveredWireId(w.id)}
                onMouseLeave={() => setHoveredWireId((prev) => (prev === w.id ? null : prev))}
              >
                {/* Invisible wide hit target for easy hover */}
                <path d={pathD} fill="none" stroke="transparent" strokeWidth={14} className="cursor-pointer" />
                {/* Glow underlay when focused */}
                {isFocused && (
                  <path
                    d={pathD}
                    fill="none"
                    stroke={w.color}
                    strokeWidth={7}
                    strokeOpacity={0.28}
                    filter="url(#hkm-wire-glow)"
                  />
                )}
                {/* Main Cable */}
                <path
                  d={pathD}
                  fill="none"
                  stroke={w.color}
                  strokeWidth={strokeWidth}
                  strokeLinecap="round"
                />
                {/* Live Signal Flow Dashes — animate ONLY while hovered/focused to keep WebView2 GPU at 0% idle */}
                {w.isLive && (
                  <path
                    d={pathD}
                    fill="none"
                    stroke="#ffffff"
                    strokeOpacity={isFocused ? 0.65 : 0.35}
                    strokeWidth={1.6}
                    strokeDasharray="5 7"
                    className={isFocused ? 'hkm-wire-flow' : undefined}
                  />
                )}
                {/* Midpoint Unplug Button */}
                {canUnplug && isFocused && (
                  <g
                    transform={`translate(${midX}, ${midY})`}
                    onClick={(e) => {
                      e.stopPropagation();
                      w.onDisconnect();
                    }}
                    className="cursor-pointer"
                  >
                    <circle r={9} fill="#0F172A" stroke={w.color} strokeWidth={1.5} />
                    <path
                      d="M -3 -3 L 3 3 M 3 -3 L -3 3"
                      stroke="#f8fafc"
                      strokeWidth={1.6}
                      strokeLinecap="round"
                    />
                  </g>
                )}
              </g>
            );
          })}
        </svg>

        {/* LEFT COLUMN: Console Output Buses & Speaker Zones */}
        <div className="lg:col-span-5 space-y-2 relative z-20">
          <div className="font-mono text-[10px] font-bold uppercase tracking-wider text-slate-400 px-1">
            CONSOLE OUTPUT BUSES & ZONES (SOURCES)
          </div>

          {/* 1. MAIN PA BUS */}
          <div
            onMouseEnter={() => setHoveredNodeId('bus:master')}
            onMouseLeave={() => setHoveredNodeId((prev) => (prev === 'bus:master' ? null : prev))}
            className={`flex items-center justify-between gap-2 p-2.5 rounded-lg border transition-colors ${
              armedSourceId === 'bus:master'
                ? 'border-amber-400 bg-amber-950/30'
                : 'border-emerald-500/40 bg-emerald-950/20 hover:border-emerald-400/70'
            }`}
          >
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 font-mono text-[11px] font-bold text-emerald-300">
                <span className="w-2 h-2 rounded-full bg-emerald-400" />
                1 · MAIN PA BUS
              </div>
              <div className="font-mono text-[10px] text-slate-400 truncate pl-3.5">
                ➔ {getDeviceLabel(preferredOutputDeviceId)}
              </div>
            </div>
            <button
              ref={setSourceRef('bus:master')}
              type="button"
              onClick={() => setArmedSourceId((prev) => (prev === 'bus:master' ? null : 'bus:master'))}
              title="Click to wire Main PA Bus to a hardware output"
              className={`shrink-0 flex items-center gap-1.5 px-2.5 py-1 rounded-full border font-mono text-[10px] font-bold cursor-pointer transition-all ${
                armedSourceId === 'bus:master'
                  ? 'bg-amber-500 text-slate-950 border-amber-300 shadow-[0_0_12px_rgba(245,158,11,0.6)]'
                  : 'bg-[#091018] text-emerald-300 border-emerald-500/50 hover:border-emerald-300'
              }`}
            >
              <span>{armedSourceId === 'bus:master' ? 'ARMED' : 'WIRE'}</span>
              <span className="w-2.5 h-2.5 rounded-full bg-emerald-400 border border-white/60" />
            </button>
          </div>

          {/* 2. STREAM / OBS BUS */}
          <div
            onMouseEnter={() => setHoveredNodeId('bus:stream')}
            onMouseLeave={() => setHoveredNodeId((prev) => (prev === 'bus:stream' ? null : prev))}
            className={`flex items-center justify-between gap-2 p-2.5 rounded-lg border transition-colors ${
              armedSourceId === 'bus:stream'
                ? 'border-amber-400 bg-amber-950/30'
                : 'border-cyan-500/35 bg-cyan-950/15 hover:border-cyan-400/70'
            }`}
          >
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 font-mono text-[11px] font-bold text-cyan-300">
                <span className="w-2 h-2 rounded-full bg-cyan-400" />
                2 · STREAM / OBS BUS
              </div>
              <div className="font-mono text-[10px] text-slate-400 truncate pl-3.5">
                {preferredStreamOutputDeviceId
                  ? `➔ ${getDeviceLabel(preferredStreamOutputDeviceId)}`
                  : 'Not wired (optional)'}
              </div>
            </div>
            <div className="flex items-center gap-1 shrink-0">
              {preferredStreamOutputDeviceId && (
                <button
                  type="button"
                  onClick={() => onSelectStreamOutputDevice?.('')}
                  title="Unplug Stream / OBS wire"
                  className="p-1 rounded text-slate-400 hover:text-rose-400 hover:bg-rose-950/40 cursor-pointer"
                >
                  <X className="w-3 h-3" />
                </button>
              )}
              <button
                ref={setSourceRef('bus:stream')}
                type="button"
                onClick={() => setArmedSourceId((prev) => (prev === 'bus:stream' ? null : 'bus:stream'))}
                title="Click to wire Stream / OBS Bus to a hardware output"
                className={`flex items-center gap-1.5 px-2.5 py-1 rounded-full border font-mono text-[10px] font-bold cursor-pointer transition-all ${
                  armedSourceId === 'bus:stream'
                    ? 'bg-amber-500 text-slate-950 border-amber-300 shadow-[0_0_12px_rgba(245,158,11,0.6)]'
                    : 'bg-[#091018] text-cyan-300 border-cyan-500/50 hover:border-cyan-300'
                }`}
              >
                <span>{armedSourceId === 'bus:stream' ? 'ARMED' : 'WIRE'}</span>
                <span className="w-2.5 h-2.5 rounded-full bg-cyan-400 border border-white/60" />
              </button>
            </div>
          </div>

          {/* 3. SPEAKER ZONES */}
          <div className="space-y-1.5 max-h-[340px] overflow-y-auto pr-1">
            {zones.map((z) => {
              const sourceId = `zone:${z.id}`;
              const color = getRoleColor(z.role);
              const isArmed = armedSourceId === sourceId;
              const isWired = Boolean(z.outputJackId || z.hardwareOutputId);
              const wiredLabel = z.outputJackId
                ? outputJackEndpoints.find((j) => j.jackId === z.outputJackId)?.label || 'Unavailable physical jack'
                : z.hardwareOutputId
                  ? getDeviceLabel(z.hardwareOutputId)
                  : z.id === mainZoneId
                    ? `Follows Main PA · ${getDeviceLabel(preferredOutputDeviceId)}`
                    : 'Unpatched · Meter only';

              return (
                <div
                  key={z.id}
                  onMouseEnter={() => setHoveredNodeId(sourceId)}
                  onMouseLeave={() => setHoveredNodeId((prev) => (prev === sourceId ? null : prev))}
                  className={`p-2 rounded-lg border transition-colors ${
                    isArmed
                      ? 'border-amber-400 bg-amber-950/30'
                      : 'border-slate-800 bg-[#0D121F] hover:border-slate-600'
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 min-w-0 flex-1">
                      <button
                        type="button"
                        onClick={() => onUpdateZone?.(z.id, { mute: !z.mute })}
                        title={z.mute ? 'Unmute Zone' : 'Mute Zone'}
                        className={`p-1 rounded cursor-pointer ${
                          z.mute ? 'text-rose-400 bg-rose-950/40' : 'text-emerald-400 bg-emerald-950/30'
                        }`}
                      >
                        {z.mute ? <VolumeX className="w-3 h-3" /> : <Volume2 className="w-3 h-3" />}
                      </button>
                      <input
                        type="text"
                        value={z.name}
                        onChange={(e) => onUpdateZone?.(z.id, { name: e.target.value })}
                        aria-label={`Speaker Zone ${z.name} Name`}
                        className="w-28 bg-[#070A10] border border-slate-700 rounded px-1.5 py-0.5 text-white font-mono text-[11px] focus:outline-none focus:border-violet-400"
                      />
                      <select
                        aria-label={`Speaker Zone ${z.name} Role`}
                        value={z.role}
                        onChange={(e) =>
                          onUpdateZone?.(z.id, { role: e.target.value as SpeakerZone['role'] })
                        }
                        className="bg-[#070A10] border border-slate-700 rounded px-1 py-0.5 text-violet-200 font-mono text-[10px] focus:outline-none focus:border-violet-400"
                      >
                        {SPEAKER_ROLE_OPTIONS.map((r) => (
                          <option key={r.value} value={r.value}>
                            {r.label}
                          </option>
                        ))}
                      </select>
                    </div>

                    <div className="flex items-center gap-1 shrink-0">
                      {isWired && (
                        <button
                          type="button"
                          onClick={() =>
                            onUpdateZone?.(z.id, {
                              outputJackId: undefined,
                              hardwareOutputId: undefined,
                              hardwareOutput: 'Follows Main PA',
                            })
                          }
                          title="Unplug Zone Wire"
                          className="p-1 rounded text-slate-400 hover:text-rose-400 hover:bg-rose-950/40 cursor-pointer"
                        >
                          <X className="w-3 h-3" />
                        </button>
                      )}
                      {onRemoveZone && zones.length > 1 && (
                        <button
                          type="button"
                          onClick={() => onRemoveZone(z.id)}
                          title="Remove Speaker Zone"
                          className="p-1 rounded text-slate-500 hover:text-rose-400 hover:bg-rose-950/40 cursor-pointer"
                        >
                          <Trash2 className="w-3 h-3" />
                        </button>
                      )}
                      <button
                        ref={setSourceRef(sourceId)}
                        type="button"
                        onClick={() => setArmedSourceId((prev) => (prev === sourceId ? null : sourceId))}
                        title={`Wire ${z.name} to a physical speaker port or jack`}
                        className={`flex items-center gap-1.5 px-2.5 py-1 rounded-full border font-mono text-[10px] font-bold cursor-pointer transition-all ${
                          isArmed
                            ? 'bg-amber-500 text-slate-950 border-amber-300 shadow-[0_0_12px_rgba(245,158,11,0.6)]'
                            : 'bg-[#091018] text-slate-200 border-slate-600 hover:border-violet-400'
                        }`}
                      >
                        <span>{isArmed ? 'ARMED' : 'WIRE'}</span>
                        <span
                          className="w-2.5 h-2.5 rounded-full border border-white/60"
                          style={{ backgroundColor: color }}
                        />
                      </button>
                    </div>
                  </div>
                  <div className="font-mono text-[10px] text-slate-400 truncate pl-7 pt-1">
                    ➔ {wiredLabel}
                  </div>
                </div>
              );
            })}
          </div>
        </div>

        {/* CENTER SPACER FOR SVG WIRES (lg+) */}
        <div className="hidden lg:flex lg:col-span-2 flex-col items-center justify-center self-stretch min-h-[180px] pointer-events-none">
          <div className="px-2 py-1 rounded bg-[#0A0F1A]/80 border border-slate-800/80 font-mono text-[9px] text-slate-500 uppercase tracking-widest">
            PATCH CORDS
          </div>
        </div>

        {/* RIGHT COLUMN: Physical Hardware Output Ports & Discrete PCIe Jacks */}
        <div className="lg:col-span-5 space-y-2 relative z-20">
          <div className="font-mono text-[10px] font-bold uppercase tracking-wider text-slate-400 px-1">
            DETECTED PLAYBACK DESTINATIONS
          </div>

          {/* Windows-verified physical connectors (zone targets) */}
          {outputJackEndpoints.length > 0 && (
            <div className="space-y-1.5 pb-1">
              <div className="font-mono text-[9.5px] uppercase tracking-wider text-amber-300/80 px-1">
                Verified Output Connectors (Zones)
              </div>
              {outputJackEndpoints.map((jack) => {
                const targetId = `jack:${jack.jackId}`;
                const canAcceptArmed = Boolean(armedSourceId && armedSourceId.startsWith('zone:'));
                const connectedWires = wires.filter((w) => w.targetId === targetId);
                const occupiedByOtherZone = connectedWires.some((wire) => wire.sourceId !== armedSourceId);

                return (
                  <div
                    key={jack.jackId}
                    onMouseEnter={() => setHoveredNodeId(targetId)}
                    onMouseLeave={() => setHoveredNodeId((prev) => (prev === targetId ? null : prev))}
                    className={`flex items-center justify-between gap-2 p-2 rounded-lg border transition-all ${
                      canAcceptArmed
                        ? 'border-amber-400/70 bg-amber-950/20 hover:bg-amber-950/40'
                        : connectedWires.length > 0
                          ? 'border-slate-700 bg-[#0D1322]'
                          : 'border-slate-800/80 bg-[#0A0F1A]'
                    }`}
                  >
                    <button
                      ref={setTargetRef(targetId)}
                      type="button"
                      disabled={Boolean(armedSourceId && !canAcceptArmed) || (canAcceptArmed && occupiedByOtherZone)}
                      onClick={() =>
                        handleConnectTarget(
                          'jack',
                          jack.jackId,
                          `${jack.label} (${jack.jackColorName})`,
                          jack.parentDeviceId
                        )
                      }
                      className={`shrink-0 flex items-center gap-1.5 px-2.5 py-1 rounded-full border font-mono text-[10px] font-bold transition-all ${
                        canAcceptArmed
                          ? 'bg-amber-500 text-slate-950 border-amber-300 cursor-pointer shadow-[0_0_10px_rgba(245,158,11,0.45)]'
                          : armedSourceId
                            ? 'bg-slate-900 text-slate-600 border-slate-800 cursor-not-allowed'
                            : 'bg-[#091018] text-slate-300 border-slate-700'
                      }`}
                    >
                      <span
                        className="w-2.5 h-2.5 rounded-full border border-white/60"
                        style={{ backgroundColor: jack.jackColorHex }}
                      />
                      <span>{canAcceptArmed ? 'CONNECT' : 'JACK'}</span>
                    </button>

                    <div className="min-w-0 flex-1 text-right">
                      <div className="font-mono text-[11px] font-bold text-slate-100 truncate">
                        {jack.label}{' '}
                        <span className="text-[9.5px] text-slate-400">[{jack.jackColorName}]</span>
                      </div>
                      <div className="font-mono text-[9.5px] text-slate-400 truncate">
                        Ch {jack.channelIndices[0] + 1}-{jack.channelIndices[1] + 1} · {jack.parentDeviceLabel}
                        {jack.connectorType ? ` · ${jack.connectorType}` : ''}
                        {jack.location ? ` · ${jack.location}` : ''}
                        {jack.connected === false ? ' · no plug detect' : ''}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {/* Physical System Output Devices */}
          <div className="space-y-1.5 max-h-[340px] overflow-y-auto pr-1">
            <div className="font-mono text-[9.5px] uppercase tracking-wider text-cyan-300/80 px-1">
              Playback Endpoints
            </div>

            {/* System Default Port */}
            {(() => {
              const targetId = 'dev:__default__';
              const canAcceptArmed = Boolean(armedSourceId);
              const connectedWires = wires.filter((w) => w.targetId === targetId);
              return (
                <div
                  onMouseEnter={() => setHoveredNodeId(targetId)}
                  onMouseLeave={() => setHoveredNodeId((prev) => (prev === targetId ? null : prev))}
                  className={`flex items-center justify-between gap-2 p-2 rounded-lg border transition-all ${
                    canAcceptArmed
                      ? 'border-emerald-400/70 bg-emerald-950/20 hover:bg-emerald-950/35'
                      : connectedWires.length > 0
                        ? 'border-emerald-500/40 bg-[#0D1420]'
                        : 'border-slate-800 bg-[#0A0F1A]'
                  }`}
                >
                  <button
                    ref={setTargetRef(targetId)}
                    type="button"
                    onClick={() => handleConnectTarget('device', '__default__', 'OS default route')}
                    className={`shrink-0 flex items-center gap-1.5 px-2.5 py-1 rounded-full border font-mono text-[10px] font-bold transition-all ${
                      canAcceptArmed
                        ? 'bg-emerald-500 text-slate-950 border-emerald-300 cursor-pointer shadow-[0_0_10px_rgba(16,185,129,0.45)]'
                        : 'bg-[#091018] text-emerald-300 border-emerald-500/40'
                    }`}
                  >
                    <span className="w-2.5 h-2.5 rounded-full bg-emerald-400 border border-white/60" />
                    <span>{canAcceptArmed ? 'CONNECT' : 'PORT'}</span>
                  </button>
                  <div className="min-w-0 flex-1 text-right">
                    <div className="font-mono text-[11px] font-bold text-slate-100 truncate">
                      {outputDevices.find((device) => device.isDefault)?.label || 'OS default route'}
                    </div>
                    <div className="font-mono text-[9.5px] text-slate-400 truncate">
                      OS default playback route · {connectedWires.length} source(s)
                    </div>
                  </div>
                </div>
              );
            })()}

            {availableOutputDevices.map((dev, idx) => {
              const targetId = `dev:${dev.deviceId}`;
              const label = dev.label || 'Unnamed playback endpoint';
              const canAcceptArmed = Boolean(armedSourceId);
              const connectedWires = wires.filter((w) => w.targetId === targetId);
              const occupiedByOtherZone = connectedWires.some((wire) => wire.sourceId.startsWith('zone:') && wire.sourceId !== armedSourceId);

              return (
                <div
                  key={`${dev.deviceId}-${idx}`}
                  onMouseEnter={() => setHoveredNodeId(targetId)}
                  onMouseLeave={() => setHoveredNodeId((prev) => (prev === targetId ? null : prev))}
                  className={`flex items-center justify-between gap-2 p-2 rounded-lg border transition-all ${
                    canAcceptArmed
                      ? 'border-cyan-400/70 bg-cyan-950/20 hover:bg-cyan-950/35'
                      : connectedWires.length > 0
                        ? 'border-cyan-500/40 bg-[#0D1420]'
                        : 'border-slate-800 bg-[#0A0F1A]'
                  }`}
                >
                  <button
                    ref={setTargetRef(targetId)}
                    type="button"
                    disabled={Boolean(armedSourceId?.startsWith('zone:') && occupiedByOtherZone)}
                    onClick={() => handleConnectTarget('device', dev.deviceId, label)}
                    className={`shrink-0 flex items-center gap-1.5 px-2.5 py-1 rounded-full border font-mono text-[10px] font-bold transition-all ${
                      canAcceptArmed
                        ? 'bg-cyan-400 text-slate-950 border-cyan-200 cursor-pointer shadow-[0_0_10px_rgba(34,211,238,0.45)]'
                        : 'bg-[#091018] text-cyan-300 border-cyan-500/40'
                    }`}
                  >
                    <span className="w-2.5 h-2.5 rounded-full bg-cyan-400 border border-white/60" />
                    <span>{canAcceptArmed ? 'CONNECT' : 'PORT'}</span>
                  </button>
                  <div className="min-w-0 flex-1 text-right">
                    <div className="font-mono text-[11px] font-bold text-slate-100 truncate">
                      {label}
                    </div>
                    <div className="font-mono text-[9.5px] text-slate-400 truncate">
                      {connectedWires.length > 0
                      ? `Wired: ${connectedWires.map((w) => w.sourceLabel).join(', ')}`
                        : 'Available hardware port'}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </div>
    </div>
  );
};
