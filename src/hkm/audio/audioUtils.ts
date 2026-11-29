/**
 * Pure audio math & frequency-axis utility helpers (100% browser/WebAudio-free).
 */

export function dbToLinear(db: number): number {
  if (!Number.isFinite(db)) return 0;
  if (db <= -80) return 0;
  return Math.pow(10, Math.max(-80, Math.min(36, db)) / 20);
}

export function linearToDb(linear: number): number {
  if (!Number.isFinite(linear) || linear <= 1.585e-5) return -96;
  return Math.max(-96, 20 * Math.log10(linear));
}

export function clamp(val: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, val));
}

export function computeFrequencyAxis(
  binCount: number,
  sampleRate: number,
  fftSize: number
): Float32Array<ArrayBuffer> {
  const axis = new Float32Array(binCount);
  for (let i = 0; i < binCount; i++) {
    axis[i] = (i * sampleRate) / fftSize;
  }
  return axis;
}

export function computeWidthMatrixCoefficients(stereoWidth: number): {
  same: number;
  cross: number;
} {
  const w = clamp(Number.isFinite(stereoWidth) ? stereoWidth : 1, 0, 1.5);
  return {
    same: (1 + w) / 2,
    cross: (1 - w) / 2,
  };
}
