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
  const slope: CrossoverSlopeType =
    legacySlope === 'BW18' ? 'BW18' : 'LR24';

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
    role === 'main-lr' ? 80 : role === 'stage-monitor' ? 110 : 100;
  const hpf =
    typeof legacyHz === 'number' && legacyHz >= 30 && legacyHz <= 400 ? legacyHz : defaultHpf;

  // Full-range Main PA tops stay flat (crossover off) by default so speakers
  // are never bass-starved when no separate subwoofer is patched.
  const enableByDefault = role !== 'main-lr' && legacySlope !== 'None';

  return {
    enabled: enableByDefault,
    hpfEnabled: enableByDefault,
    hpfHz: hpf,
    hpfSlope: slope,
    lpfEnabled: false,
    lpfHz: 20000,
    lpfSlope: 'LR24',
  };
}

export function createDefaultOutputAmp(limiterDb = -1.0): OutputAmpConfig {
  return {
    standby: false,
    limiterEnabled: true,
    limiterCeilingDb:
      typeof limiterDb === 'number' && Number.isFinite(limiterDb) ? limiterDb : -1.0,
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
        hpfSlope: raw.crossover.hpfSlope || 'LR24',
        lpfEnabled: Boolean(raw.crossover.lpfEnabled),
        lpfHz:
          typeof raw.crossover.lpfHz === 'number' && Number.isFinite(raw.crossover.lpfHz)
            ? raw.crossover.lpfHz
            : 18000,
        lpfSlope: raw.crossover.lpfSlope || 'LR24',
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
              : -1.0,
      }
    : createDefaultOutputAmp(raw.limiterDb);

  return {
    ...raw,
    levelDb: typeof raw.levelDb === 'number' && Number.isFinite(raw.levelDb) ? raw.levelDb : 0,
    delayMs: typeof raw.delayMs === 'number' && Number.isFinite(raw.delayMs) ? raw.delayMs : 0,
    limiterDb: amp.limiterCeilingDb,
    crossoverHz: raw.role === 'sub' ? crossover.lpfHz : crossover.hpfHz,
    crossoverSlope: !crossover.enabled
      ? 'None'
      : crossover.hpfSlope === 'BW18'
        ? 'BW18'
        : 'LR24',
    eqEnabled: raw.eqEnabled !== false,
    eqBands,
    crossover,
    amp,
  };
}
