import type {
  CrossoverSlopeType,
  EqBand,
  OutputAmpConfig,
  OutputCrossoverConfig,
  SpeakerZone,
} from '../types/audio.ts';

export function createDefaultOutputEqBands(zoneIdPrefix = 'out'): EqBand[] {
  return [
    {
      id: `${zoneIdPrefix}-eq-1`,
      label: 'LOW',
      enabled: true,
      type: 'lowshelf',
      frequency: 80,
      gainDb: 0,
      q: 0.71,
    },
    {
      id: `${zoneIdPrefix}-eq-2`,
      label: 'LO-MID',
      enabled: true,
      type: 'peaking',
      frequency: 250,
      gainDb: 0,
      q: 1.2,
    },
    {
      id: `${zoneIdPrefix}-eq-3`,
      label: 'MID',
      enabled: true,
      type: 'peaking',
      frequency: 1000,
      gainDb: 0,
      q: 1.2,
    },
    {
      id: `${zoneIdPrefix}-eq-4`,
      label: 'HI-MID',
      enabled: true,
      type: 'peaking',
      frequency: 3500,
      gainDb: 0,
      q: 1.2,
    },
    {
      id: `${zoneIdPrefix}-eq-5`,
      label: 'HIGH',
      enabled: true,
      type: 'highshelf',
      frequency: 10000,
      gainDb: 0,
      q: 0.71,
    },
  ];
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
    role === 'main-lr' ? 90 : role === 'stage-monitor' ? 110 : 100;
  const hpf =
    typeof legacyHz === 'number' && legacyHz >= 30 && legacyHz <= 400 ? legacyHz : defaultHpf;

  return {
    enabled: legacySlope !== 'None',
    hpfEnabled: legacySlope !== 'None',
    hpfHz: hpf,
    hpfSlope: slope,
    lpfEnabled: false,
    lpfHz: 18000,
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
  const eqBands =
    Array.isArray(raw.eqBands) && raw.eqBands.length >= 5
      ? raw.eqBands.map((b, idx) => ({
          ...b,
          frequency:
            typeof b.frequency === 'number' && Number.isFinite(b.frequency)
              ? b.frequency
              : [80, 250, 1000, 3500, 10000][idx % 5],
          gainDb: typeof b.gainDb === 'number' && Number.isFinite(b.gainDb) ? b.gainDb : 0,
          q: typeof b.q === 'number' && Number.isFinite(b.q) ? b.q : 1.0,
        }))
      : createDefaultOutputEqBands(raw.id);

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
