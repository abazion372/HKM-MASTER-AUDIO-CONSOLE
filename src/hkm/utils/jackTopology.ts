/**
 * Verified Windows output-connector metadata. A connector is routable only
 * when the native Device Topology API reports it for the exact current render
 * endpoint and its channel mapping fits the endpoint's reported stream.
 * Device channel counts alone do not prove a physical jack exists. Colors,
 * connector types, and locations are displayed only when reported by Windows.
 */
import type { SpeakerZone } from '../types/audio.ts';

/** Common labels for channel pairs identified by their exact Windows mask. */
export type NamedJackSlot = 'front-lr' | 'rear-lr' | 'center-lfe' | 'side-lr';

/**
 * Any routable jack slot: the four named HDA slots plus generated `aux-N`
 * pairs (aux-1 = channels 8/9, aux-2 = 10/11, …) for >8-channel pro cards.
 */
export type OutputJackSlot = NamedJackSlot | `aux-${number}` | `channels-${number}-${number}`;

export interface OutputJackEndpoint {
  /** `${parentDeviceId}::jack::${slot}` — stable, persisted on SpeakerZone.outputJackId. */
  jackId: string;
  parentDeviceId: string;
  parentDeviceLabel: string;
  slot: OutputJackSlot;
  /** Label derived from the reported speaker-channel map, not a speaker model. */
  label: string;
  jackColorName: string;
  jackColorHex: string;
  /** Stream channel indices inside the parent endpoint (WAVEFORMATEXTENSIBLE order). */
  channelIndices: [number, number];
  /** Native endpoint channel count, displayed as `${channelCount}-CH`. */
  layout: string;
  /** Total interleaved channels of the parent endpoint (6, 8, 10 … 32). */
  channelCount: number;
  connected?: boolean;
  connectorType?: string;
  location?: string;
}

export interface VerifiedJackDescription {
  endpointId: string;
  channel: number;
  channelMask: number;
  channelCount: number;
  colorRgb: number;
  isConnected: boolean;
  connectorType: string;
  location: string;
}

interface SlotDef {
  label: string;
}

const SLOT_DEFS: Record<NamedJackSlot, SlotDef> = {
  'front-lr': {
    label: 'FRONT L/R',
  },
  'center-lfe': {
    label: 'CENTER/SUB',
  },
  'rear-lr': {
    label: 'REAR L/R',
  },
  'side-lr': {
    label: 'SIDE L/R',
  },
};

/** `aux-N` slot ids are 1-based: aux-1 = channels 8/9, aux-2 = 10/11, … */
const AUX_SLOT_PATTERN = /^aux-([1-9]\d*)$/;
const CHANNEL_PAIR_PATTERN = /^channels-(\d+)-(\d+)$/;

function isNamedSlot(slot: string): slot is NamedJackSlot {
  return slot === 'front-lr' || slot === 'rear-lr' || slot === 'center-lfe' || slot === 'side-lr';
}

/** Parse an `aux-N` slot id into its 1-based N (null when not a valid aux id). */
function parseAuxSlotNumber(slot: string): number | null {
  const match = AUX_SLOT_PATTERN.exec(slot);
  return match ? Number.parseInt(match[1], 10) : null;
}

function channelPairSlot(start: number, channelMask: number): OutputJackSlot {
  switch (channelMask >>> 0) {
    case 0x00000003: return 'front-lr';
    case 0x0000000c: return 'center-lfe';
    case 0x00000030: return 'rear-lr';
    case 0x00000600: return 'side-lr';
    default:
      return start >= 8 && start % 2 === 0
        ? `aux-${(start - 6) / 2}`
        : `channels-${start}-${start + 1}`;
  }
}

function auxSlotLabel(n: number): string {
  return `AUX ${n} L/R`;
}

/** First stream channel index of the `aux-N` pair (aux-1 starts at channel 8). */
function auxChannelBase(n: number): number {
  return 2 * n + 6;
}

/** Preserve the exact native IKsJackDescription colour (0x00RRGGBB). */
export function nativeColorToCss(colorRgb: number): { colorName: string; colorHex: string } {
  const colorHex = `#${(colorRgb >>> 0).toString(16).slice(-6).padStart(6, '0').toUpperCase()}`;
  return { colorName: colorHex, colorHex };
}


export function makeJackId(deviceId: string, slot: OutputJackSlot): string {
  return `${deviceId}::jack::${slot}`;
}

export function parseJackId(jackId?: string | null): { deviceId: string; slot: OutputJackSlot } | null {
  if (!jackId) return null;
  const parts = jackId.split('::jack::');
  if (parts.length !== 2) return null;
  const slot = parts[1];
  // Named speaker-pair slots, generated high-channel pairs, and explicit
  // channel pairs remain stable in saved route IDs.
  if (isNamedSlot(slot)) return { deviceId: parts[0], slot };
  const auxN = parseAuxSlotNumber(slot);
  if (auxN !== null) return { deviceId: parts[0], slot: `aux-${auxN}` };
  const pair = CHANNEL_PAIR_PATTERN.exec(slot);
  if (pair && Number(pair[2]) === Number(pair[1]) + 1) {
    return { deviceId: parts[0], slot: `channels-${Number(pair[1])}-${Number(pair[2])}` };
  }
  return null;
}

/**
 * Build jack routes only from Windows Device Topology descriptors whose
 * channel mask identifies one adjacent stereo pair. Mix-format channel counts
 * alone cannot prove that a physical connector exists or how it is wired.
 */
export function buildVerifiedJackEndpoints(
  parent: { deviceId: string; label: string; channelCount: number },
  descriptions: VerifiedJackDescription[],
  colorNameFor: (rgb: number) => { colorName: string; colorHex: string }
): OutputJackEndpoint[] {
  const byPair = new Map<string, VerifiedJackDescription>();
  for (const jack of descriptions) {
    if (
      jack.endpointId !== parent.deviceId ||
      jack.channelMask === 0 ||
      jack.channelCount !== 2 ||
      jack.channel < 0 ||
      jack.channel + 1 >= parent.channelCount
    ) continue;
    const key = `${jack.channel}-${jack.channel + 1}`;
    const previous = byPair.get(key);
    if (!previous || (!previous.isConnected && jack.isConnected)) byPair.set(key, jack);
  }

  return [...byPair.entries()].map(([pair, jack]) => {
    const [start, end] = pair.split('-').map(Number);
    const slot = channelPairSlot(start, jack.channelMask);
    const indices: [number, number] = [start, end];
    const standardLabel = isNamedSlot(slot)
      ? SLOT_DEFS[slot].label
      : parseAuxSlotNumber(slot) !== null
        ? auxSlotLabel(parseAuxSlotNumber(slot)!)
        : `CHANNELS ${start + 1}–${end + 1}`;
    const color = jack.colorRgb ? colorNameFor(jack.colorRgb) : { colorName: 'Unknown', colorHex: '#64748B' };
    return {
      jackId: makeJackId(parent.deviceId, slot),
      parentDeviceId: parent.deviceId,
      parentDeviceLabel: parent.label,
      slot,
      label: standardLabel,
      jackColorName: color.colorName,
      jackColorHex: color.colorHex,
      channelIndices: indices,
      layout: `${parent.channelCount}-CH`,
      channelCount: parent.channelCount,
      connected: jack.isConnected,
      connectorType: jack.connectorType,
      location: jack.location,
    };
  });
}

/** Optional role hints for explicitly requested assignment onto verified
 * physical channel pairs. They never create a socket or change bus outputs. */
export const ZONE_ROLE_DEFAULT_JACK: Partial<Record<SpeakerZone['role'], NamedJackSlot>> = {
  'main-lr': 'front-lr',
  'sub': 'center-lfe',
  'midrange': 'side-lr',
  'rear-fill': 'rear-lr',
  'delay': 'rear-lr',
  'overflow': 'rear-lr',
  'center': 'center-lfe',
  'stage-monitor': 'side-lr',
};

/**
 * Conflict-free role assignment. Existing routes win; unmatched zones and
 * channel pairs stay untouched.
 */
export function buildAutoJackAssignments(
  zones: SpeakerZone[],
  jacks: OutputJackEndpoint[]
): Array<{ zoneId: string; patch: Partial<SpeakerZone> }> {
  const patches: Array<{ zoneId: string; patch: Partial<SpeakerZone> }> = [];
  const takenSlots = new Set<OutputJackSlot>();

  // Slots already manually assigned win over auto-assignment.
  for (const zone of zones) {
    const parsed = parseJackId(zone.outputJackId);
    if (parsed && parsed.deviceId === (jacks[0]?.parentDeviceId ?? '')) {
      takenSlots.add(parsed.slot);
    }
  }

  for (const jack of jacks) {
    if (takenSlots.has(jack.slot)) continue;
    const candidate = zones.find(
      (z) =>
        ZONE_ROLE_DEFAULT_JACK[z.role] === jack.slot &&
        !z.hardwareOutputId &&
        !z.outputJackId
    );
    if (candidate) {
      takenSlots.add(jack.slot);
      if (candidate.outputJackId !== jack.jackId) {
        patches.push({ zoneId: candidate.id, patch: { outputJackId: jack.jackId } });
      }
    }
  }
  return patches;
}

/**
 * One zone per jack — the hard interlock. Zones later in the array lose.
 * Returns patches clearing conflicted zones (applied by the engine guard and
 * surfaced by the UI as an automatic swap).
 */
export function findJackConflicts(zones: SpeakerZone[]): SpeakerZone[] {
  const bySlot = new Map<string, SpeakerZone>();
  const losers: SpeakerZone[] = [];
  for (const zone of zones) {
    const parsed = parseJackId(zone.outputJackId);
    if (!parsed) continue;
    const key = `${parsed.deviceId}::${parsed.slot}`;
    const existing = bySlot.get(key);
    if (existing) {
      losers.push(zone);
    } else {
      bySlot.set(key, zone);
    }
  }
  return losers;
}
