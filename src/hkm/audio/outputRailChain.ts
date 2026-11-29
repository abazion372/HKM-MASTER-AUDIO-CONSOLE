import type { OutputRailTelemetry, SpeakerZone } from '../types/audio.ts';
import { normalizeSpeakerZone } from '../utils/outputRailDefaults.ts';
import { clamp, dbToLinear } from './audioUtils.ts';

/**
 * Reusable real-time WebAudio DSP chain for a single independent Output Rail
 * (Matches Stages 4 → 5 → 6 of the Real-World Sound System Signal Flow):
 *
 *   input (GainNode)
 *     ─▶ Stage 4: 5-Band Independent Parametric EQ (BiquadFilterNode x5)
 *     ─▶ Stage 5: Independent HPF (2x Biquad LR24/BW18/LR12) ─▶ LPF (2x Biquad LR24/BW18/LR12)
 *     ─▶ Stage 6: Power Amplifier (DelayNode ─▶ Peak Limiter ─▶ Drive/Polarity/Mute/Standby Gain)
 *     ─▶ Per-Output Live AnalyserNode (Real RMS, Peak, Clip LED, Limiter GR)
 *     ─▶ output (connects to Speaker Destination / Discrete Jack / Aux Hardware Sink)
 */
export class OutputRailChain {
  public readonly input: GainNode;
  public readonly eqNodes: BiquadFilterNode[];
  public readonly hpfA: BiquadFilterNode;
  public readonly hpfB: BiquadFilterNode;
  public readonly lpfA: BiquadFilterNode;
  public readonly lpfB: BiquadFilterNode;
  public readonly delay: DelayNode;
  public readonly limiter: DynamicsCompressorNode;
  public readonly ampGain: GainNode;
  public readonly analyser: AnalyserNode;
  private readonly sampleBuf: Float32Array<ArrayBuffer>;

  constructor(ctx: AudioContext) {
    this.input = ctx.createGain();
    this.input.gain.value = 1;
    this.enforceStereo(this.input);

    // Stage 4: 20-Band Precision Parametric EQ
    this.eqNodes = Array.from({ length: 20 }, () => {
      const f = ctx.createBiquadFilter();
      f.type = 'peaking';
      f.gain.value = 0;
      f.frequency.value = 1000;
      f.Q.value = 2.2;
      return f;
    });

    // Stage 5: Independent HPF + LPF Crossover (4th-order cascade capable)
    this.hpfA = ctx.createBiquadFilter();
    this.hpfA.type = 'allpass';
    this.hpfB = ctx.createBiquadFilter();
    this.hpfB.type = 'allpass';
    this.lpfA = ctx.createBiquadFilter();
    this.lpfA.type = 'allpass';
    this.lpfB = ctx.createBiquadFilter();
    this.lpfB.type = 'allpass';

    // Stage 6: Power Amplifier (Time-Align Delay -> Hard Peak Limiter -> Drive/Polarity/Standby/Mute)
    this.delay = ctx.createDelay(0.5);
    this.delay.delayTime.value = 0;

    this.limiter = ctx.createDynamicsCompressor();
    this.limiter.threshold.value = -1.0;
    this.limiter.knee.value = 0;
    this.limiter.ratio.value = 20;
    this.limiter.attack.value = 0.001;
    this.limiter.release.value = 0.08;

    this.ampGain = ctx.createGain();
    this.ampGain.gain.value = 1;
    this.enforceStereo(this.ampGain);

    this.analyser = ctx.createAnalyser();
    this.analyser.fftSize = 256;
    this.analyser.smoothingTimeConstant = 0.7;
    this.sampleBuf = new Float32Array(this.analyser.fftSize) as Float32Array<ArrayBuffer>;

    // Wire internal serial chain
    let cursor: AudioNode = this.input;
    for (const eq of this.eqNodes) {
      cursor.connect(eq);
      cursor = eq;
    }
    cursor.connect(this.hpfA);
    this.hpfA.connect(this.hpfB);
    this.hpfB.connect(this.lpfA);
    this.lpfA.connect(this.lpfB);
    this.lpfB.connect(this.delay);
    this.delay.connect(this.limiter);
    this.limiter.connect(this.ampGain);
    this.ampGain.connect(this.analyser);
  }

  private enforceStereo(node: AudioNode): void {
    node.channelCount = 2;
    node.channelCountMode = 'explicit';
    node.channelInterpretation = 'speakers';
  }

  public get output(): AudioNode {
    return this.ampGain;
  }

  public applyZone(rawZone: SpeakerZone, now: number): void {
    const zone = normalizeSpeakerZone(rawZone);
    const eqEnabled = zone.eqEnabled !== false;
    const bands = zone.eqBands || [];

    // 1. Stage 4 — 5-Band Parametric EQ
    for (let i = 0; i < this.eqNodes.length; i++) {
      const node = this.eqNodes[i];
      const band = bands[i];
      if (!band || !eqEnabled || !band.enabled || Math.abs(band.gainDb) < 0.01) {
        node.type = band?.type || 'peaking';
        node.frequency.setTargetAtTime(clamp(band?.frequency || 1000, 20, 20000), now, 0.015);
        node.Q.setTargetAtTime(clamp(band?.q || 1.0, 0.2, 18), now, 0.015);
        node.gain.setTargetAtTime(0, now, 0.015);
      } else {
        node.type = band.type;
        node.frequency.setTargetAtTime(clamp(band.frequency, 20, 20000), now, 0.015);
        node.Q.setTargetAtTime(clamp(band.q, 0.2, 18), now, 0.015);
        node.gain.setTargetAtTime(clamp(band.gainDb, -18, 18), now, 0.015);
      }
    }

    // 2. Stage 5 — Independent HPF / LPF Crossover
    const xover = zone.crossover!;
    if (xover.enabled && xover.hpfEnabled) {
      const fc = clamp(xover.hpfHz, 20, 12000);
      this.hpfA.type = 'highpass';
      this.hpfA.frequency.setTargetAtTime(fc, now, 0.015);
      if (xover.hpfSlope === 'LR24') {
        this.hpfB.type = 'highpass';
        this.hpfB.frequency.setTargetAtTime(fc, now, 0.015);
        this.hpfA.Q.setTargetAtTime(0.7071, now, 0.015);
        this.hpfB.Q.setTargetAtTime(0.7071, now, 0.015);
      } else if (xover.hpfSlope === 'BW18') {
        this.hpfB.type = 'highpass';
        this.hpfB.frequency.setTargetAtTime(fc, now, 0.015);
        this.hpfA.Q.setTargetAtTime(1.0, now, 0.015);
        this.hpfB.Q.setTargetAtTime(0.5, now, 0.015);
      } else {
        // LR12 (2nd order)
        this.hpfB.type = 'allpass';
        this.hpfA.Q.setTargetAtTime(0.7071, now, 0.015);
      }
    } else {
      this.hpfA.type = 'allpass';
      this.hpfB.type = 'allpass';
    }

    if (xover.enabled && xover.lpfEnabled) {
      const fc = clamp(xover.lpfHz, 40, 20000);
      this.lpfA.type = 'lowpass';
      this.lpfA.frequency.setTargetAtTime(fc, now, 0.015);
      if (xover.lpfSlope === 'LR24') {
        this.lpfB.type = 'lowpass';
        this.lpfB.frequency.setTargetAtTime(fc, now, 0.015);
        this.lpfA.Q.setTargetAtTime(0.7071, now, 0.015);
        this.lpfB.Q.setTargetAtTime(0.7071, now, 0.015);
      } else if (xover.lpfSlope === 'BW18') {
        this.lpfB.type = 'lowpass';
        this.lpfB.frequency.setTargetAtTime(fc, now, 0.015);
        this.lpfA.Q.setTargetAtTime(1.0, now, 0.015);
        this.lpfB.Q.setTargetAtTime(0.5, now, 0.015);
      } else {
        this.lpfB.type = 'allpass';
        this.lpfA.Q.setTargetAtTime(0.7071, now, 0.015);
      }
    } else {
      this.lpfA.type = 'allpass';
      this.lpfB.type = 'allpass';
    }

    // 3. Stage 6 — Power Amplifier (Delay -> Peak Limiter -> Drive / Polarity / Mute / Standby)
    const amp = zone.amp!;
    const delaySec = clamp((zone.delayMs || 0) / 1000, 0, 0.5);
    this.delay.delayTime.setTargetAtTime(delaySec, now, 0.015);

    if (amp.limiterEnabled) {
      this.limiter.threshold.setTargetAtTime(clamp(amp.limiterCeilingDb, -24, 0), now, 0.015);
      this.limiter.ratio.setTargetAtTime(20, now, 0.015);
    } else {
      this.limiter.threshold.setTargetAtTime(0, now, 0.015);
      this.limiter.ratio.setTargetAtTime(1, now, 0.015);
    }

    const mutedOrStandby = Boolean(zone.mute || amp.standby);
    const sign = zone.polarityInverted ? -1 : 1;
    const gainLinear = mutedOrStandby
      ? 0
      : dbToLinear(clamp(zone.levelDb ?? 0, -48, 12)) * sign;
    this.ampGain.gain.setTargetAtTime(gainLinear, now, 0.015);
  }

  public readTelemetry(zoneId: string): OutputRailTelemetry {
    this.analyser.getFloatTimeDomainData(this.sampleBuf);
    let sumSq = 0;
    let peak = 0;
    for (let i = 0; i < this.sampleBuf.length; i++) {
      const s = this.sampleBuf[i];
      sumSq += s * s;
      const a = Math.abs(s);
      if (a > peak) peak = a;
    }
    const rms = Math.sqrt(sumSq / this.sampleBuf.length);
    const rmsDb = rms > 1e-6 ? clamp(20 * Math.log10(rms), -96, 6) : -96;
    const peakDb = peak > 1e-6 ? clamp(20 * Math.log10(peak), -96, 6) : -96;
    const limiterReductionDb = Math.max(0, -(this.limiter.reduction || 0));
    return {
      zoneId,
      rmsDb,
      peakDb,
      limiterReductionDb,
      clipping: peakDb >= -0.3,
    };
  }

  public disconnect(): void {
    try {
      this.input.disconnect();
      for (const eq of this.eqNodes) eq.disconnect();
      this.hpfA.disconnect();
      this.hpfB.disconnect();
      this.lpfA.disconnect();
      this.lpfB.disconnect();
      this.delay.disconnect();
      this.limiter.disconnect();
      this.ampGain.disconnect();
      this.analyser.disconnect();
    } catch {
      // ignore cleanup errors
    }
  }
}
