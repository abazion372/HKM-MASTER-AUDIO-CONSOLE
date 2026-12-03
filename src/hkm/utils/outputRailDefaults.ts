import type {
  CrossoverSlopeType,
  EqBand,
  OutputAmpConfig,
  OutputCrossoverConfig,
  SpeakerZone,
} from '../types/audio.ts';

/**
 * 20-Band Precision ISO-Spaced Parametric/Graphic EQ Frequencies (31 Hz – 20 kHz)
 * Band 1: Low Shelf | Bands 2–19: Parametric Bell | Band 20: High Shelf
 */
export const OUTPUT_EQ_20_FREQUENCIES = [
  31, 50, 80, 125, 180, 250, 350, 500, 700, 1000,
  1400, 2000, 2800, 4000, 5600, 8000, 10000, 12500, 16000, 20000,
] as const;

export function formatEqBandLabel(hz: number): string {
  if (hz >= 1000) {
    const khz = hz / 1000;
    return Number.isInteger(khz) ? `${khz}k` : `${khz.toFixed(1)}k`;
  }
  return `${hz}`;
}

export function createDefaultOutputEqBands(zoneIdPrefix = 'out'): EqBand[] {
  return OUTPUT_EQ_20_FREQUENCIES.map((freq, idx) => ({
    id: `${zoneIdPrefix}-eq-${idx + 1}`,
    label: formatEqBandLabel(freq),
    enabled: true,
    type:
      idx === 0
        ? 'lowshelf'
        : idx === OUTPUT_EQ_20_FREQUENCIES.length - 1
          ? 'highshelf'
          : 'peaking',
    frequency: freq,
    gainDb: 0,
    q: idx === 0 || idx === OUTPUT_EQ_20_FREQUENCIES.length - 1 ? 0.71 : 2.2,
  }));
}

export function createDefaultOutputCrossover(
  role: SpeakerZone['role'],
  legacyHz?: number,
  legacySlope?: SpeakerZone['crossoverSlope']
): OutputCrossoverConfig {
  const slope: CrossoverSlopeType = 'LR24';

  if (role === 'sub') {
    const lpf = typeof legacyHz === 'number' && legacyHz >= 45 && legacyHz <= 250 ? legacyHz : 90;
    return {
      enabled: true,
      hpfEnabled: true,
      hpfHz: 30,
      hpfSlope: 'LR24',
      lpfEnabled: true,
      lpfHz: lpf,
      lpfSlope: slope,
    };
  }

  if (role === 'midrange') {
    return {
      enabled: true,
      hpfEnabled: true,
      hpfHz: 120,
      hpfSlope: 'LR24',
      lpfEnabled: true,
      lpfHz: 2500,
      lpfSlope: 'LR24',
    };
  }

  const defaultHpf =
    role === 'main-lr' ? 90 : role === 'stage-monitor' ? 110 : 100;
  const hpf =
    typeof legacyHz === 'number' && legacyHz >= 30 && legacyHz <= 400 ? legacyHz : defaultHpf;

  const enableDefaultHpf =
    legacySlope !== 'None' && role !== 'main-lr';

  return {
    enabled: enableDefaultHpf,
    hpfEnabled: enableDefaultHpf,
    hpfHz: hpf,
    hpfSlope: slope,
    lpfEnabled: false,
    lpfHz: 18000,
    lpfSlope: 'LR24',
  };
}

/** All engine-real crossover slopes (6–48 dB/oct LR/BW/BS — see CrossoverSlopeType). */
export const CROSSOVER_SLOPES: { value: CrossoverSlopeType; label: string }[] = [
  { value: 'BW6', label: 'BW6 · 6 dB/oct' },
  { value: 'LR12', label: 'LR12 · 12 dB/oct' },
  { value: 'BW12', label: 'BW12 · 12 dB/oct' },
  { value: 'BS12', label: 'BS12 · 12 dB/oct' },
  { value: 'BW18', label: 'BW18 · 18 dB/oct' },
  { value: 'BS18', label: 'BS18 · 18 dB/oct' },
  { value: 'LR24', label: 'LR24 · 24 dB/oct' },
  { value: 'BW24', label: 'BW24 · 24 dB/oct' },
  { value: 'BS24', label: 'BS24 · 24 dB/oct' },
  { value: 'LR36', label: 'LR36 · 36 dB/oct' },
  { value: 'BW36', label: 'BW36 · 36 dB/oct' },
  { value: 'BS36', label: 'BS36 · 36 dB/oct' },
  { value: 'LR48', label: 'LR48 · 48 dB/oct' },
  { value: 'BW48', label: 'BW48 · 48 dB/oct' },
  { value: 'BS48', label: 'BS48 · 48 dB/oct' },
];

const isSlope = (v: unknown): v is CrossoverSlopeType =>
  CROSSOVER_SLOPES.some((s) => s.value === v);

export function createDefaultOutputAmp(limiterDb = -0.3): OutputAmpConfig {
  return {
    standby: false,
    limiterEnabled: true,
    limiterCeilingDb:
      typeof limiterDb === 'number' && Number.isFinite(limiterDb) ? limiterDb : -0.3,
    // Decoupled rail release (punch retune: never share the master limiter's
    // time constants — cascaded identical limiters audibly double-duck).
    limiterReleaseMs: 90,
  };
}

export function normalizeSpeakerZone(raw: SpeakerZone): SpeakerZone {
  const defaults20 = createDefaultOutputEqBands(raw.id);
  let eqBands: EqBand[];

  if (Array.isArray(raw.eqBands) && raw.eqBands.length >= 20) {
    eqBands = raw.eqBands.slice(0, 20).map((b, idx) => ({
      ...defaults20[idx],
      ...b,
      frequency:
        typeof b.frequency === 'number' && Number.isFinite(b.frequency)
          ? b.frequency
          : defaults20[idx].frequency,
      gainDb: typeof b.gainDb === 'number' && Number.isFinite(b.gainDb) ? b.gainDb : 0,
      q: typeof b.q === 'number' && Number.isFinite(b.q) ? b.q : defaults20[idx].q,
    }));
  } else if (Array.isArray(raw.eqBands) && raw.eqBands.length > 0) {
    // Seamlessly upgrade legacy 5-band sessions to 20 precision bands while preserving
    // any non-zero user cuts/boosts onto the nearest ISO band center.
    eqBands = defaults20.map((d) => ({ ...d }));
    for (const oldBand of raw.eqBands) {
      if (!oldBand || typeof oldBand.gainDb !== 'number' || Math.abs(oldBand.gainDb) < 0.05) {
        continue;
      }
      const targetFreq =
        typeof oldBand.frequency === 'number' && Number.isFinite(oldBand.frequency)
          ? oldBand.frequency
          : 1000;
      let nearestIdx = 0;
      let bestDist = Infinity;
      for (let i = 0; i < eqBands.length; i++) {
        const dist = Math.abs(Math.log2(eqBands[i].frequency / Math.max(20, targetFreq)));
        if (dist < bestDist) {
          bestDist = dist;
          nearestIdx = i;
        }
      }
      eqBands[nearestIdx] = {
        ...eqBands[nearestIdx],
        enabled: oldBand.enabled !== false,
        type: oldBand.type || eqBands[nearestIdx].type,
        frequency: targetFreq,
        gainDb: oldBand.gainDb,
        q: typeof oldBand.q === 'number' && Number.isFinite(oldBand.q) ? oldBand.q : eqBands[nearestIdx].q,
      };
    }
  } else {
    eqBands = defaults20;
  }

  const crossover: OutputCrossoverConfig = raw.crossover
    ? {
        enabled: raw.crossover.enabled !== false,
        hpfEnabled: Boolean(raw.crossover.hpfEnabled),
        hpfHz:
          typeof raw.crossover.hpfHz === 'number' && Number.isFinite(raw.crossover.hpfHz)
            ? raw.crossover.hpfHz
            : 90,
        // Preserve every engine-real slope on hydration (the old coercion rewrote
        // any non-LR12 slope — e.g. legacy BW18 — silently back to LR24).
        hpfSlope: isSlope(raw.crossover.hpfSlope) ? raw.crossover.hpfSlope : 'LR24',
        lpfEnabled: Boolean(raw.crossover.lpfEnabled),
        lpfHz:
          typeof raw.crossover.lpfHz === 'number' && Number.isFinite(raw.crossover.lpfHz)
            ? raw.crossover.lpfHz
            : 18000,
        lpfSlope: isSlope(raw.crossover.lpfSlope) ? raw.crossover.lpfSlope : 'LR24',
      }
    : createDefaultOutputCrossover(raw.role, raw.crossoverHz, raw.crossoverSlope);

  const amp: OutputAmpConfig = raw.amp
    ? {
        standby: Boolean(raw.amp.standby),
        limiterEnabled: raw.amp.limiterEnabled !== false,
        limiterCeilingDb:
          typeof raw.amp.limiterCeilingDb === 'number' &&
          Number.isFinite(raw.amp.limiterCeilingDb)
            ? raw.amp.limiterCeilingDb
            : typeof raw.limiterDb === 'number' && Number.isFinite(raw.limiterDb)
              ? raw.limiterDb
              : -0.3,
        limiterReleaseMs:
          typeof raw.amp.limiterReleaseMs === 'number' &&
          Number.isFinite(raw.amp.limiterReleaseMs)
            ? raw.amp.limiterReleaseMs
            : 90,
      }
    : createDefaultOutputAmp(raw.limiterDb);

  return {
    ...raw,
    levelDb: typeof raw.levelDb === 'number' && Number.isFinite(raw.levelDb) ? raw.levelDb : 0,
    delayMs: typeof raw.delayMs === 'number' && Number.isFinite(raw.delayMs) ? raw.delayMs : 0,
    limiterDb: amp.limiterCeilingDb,
    crossoverHz: raw.role === 'sub' ? crossover.lpfHz : crossover.hpfHz,
    crossoverSlope: !crossover.enabled ? 'None' : crossover.hpfSlope,
    eqEnabled: raw.eqEnabled !== false,
    eqBands,
    crossover,
    amp,
  };
}
