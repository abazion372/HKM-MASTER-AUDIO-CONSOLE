export type PlatformTarget = 'windows' | 'macos' | 'linux';

export type DriverBackend =
  | 'WASAPI Exclusive'
  | 'WASAPI Shared'
  | 'ASIO'
  | 'CoreAudio'
  | 'PipeWire'
  | 'ALSA';

export type OperatingMode = 'simple' | 'professional';

export type ModuleId =
  | 'mixing'
  | 'dsp'
  | 'eq'
  | 'crossover'
  | 'amplifier'
  | 'speakers'
  | 'feedback'
  | 'acoustics'
  | 'livestream'
  | 'soundcheck'
  | 'presets'
  | 'ai-engineer'
  | 'hardware'
  | 'midi'
  | 'recorder'
  | 'help';

export type InputSourceCategory = 'mic' | 'instrument' | 'media' | 'line' | 'additional';

export type HardwareTier = 1 | 2 | 3 | 4;

export interface HardwareCapabilities {
  perChannelFaderControl: boolean;
  perChannelCapture: boolean;
  stereoMixCapture: boolean;
  phantomPowerControl: boolean;
  remoteMuteSolo: boolean;
  networkMatrix: boolean;
  calibratedMeasurement: boolean;
  maxInputChannels: number;
  maxOutputChannels: number;
  controlProtocol: string;
  supportedDrivers: DriverBackend[];
  limitationsNote: string;
}

export interface HardwareDevice {
  id: string;
  manufacturer: string;
  model: string;
  tier: HardwareTier;
  tierLabel: string;
  category:
    | 'Analog Mixer'
    | 'Multitrack Analog Mixer'
    | 'USB Audio Interface'
    | 'Digital Mixer'
    | 'Dedicated DSP'
    | 'Network Audio'
    | 'Measurement Mic'
    | 'Internal Sound Card'
    | 'Virtual Audio Router';
  connectionType: string;
  sampleRates: number[];
  defaultSampleRate: number;
  defaultBufferSize: number;
  supportedPlatforms: PlatformTarget[];
  capabilities: HardwareCapabilities;
}

export type ControlAuthority = 'hardware-linked' | 'software-dsp' | 'observational';

/**
 * Real-world console input source mode — mirrors the physical MIC / LINE / INST
 * selector found on stage boxes and console input strips (e.g. Allen & Heath ZED
 * jack/XLR routing, Focusrite-style Hi-Z "INST" engagement).
 *
 * - `mic`  : balanced XLR mic-level domain (−56..−29 dBu) — +48V phantom available
 * - `line` : balanced TRS line-level domain (+4 dBu pro / −10 dBu consumer) — trim around unity
 * - `inst` : unbalanced high-impedance instrument domain (guitar/bass pickups, −20..0 dBu)
 *            — expects a Hi-Z (≥1MΩ) input on the audio interface or a DI box; phantom locked out
 */
export type ChannelInputMode = 'mic' | 'line' | 'inst';

// ---------------------------------------------------------------------------
// Per-channel Guitar FX Rack (real-world stompbox canon)
// ---------------------------------------------------------------------------

/**
 * Pedal slots in canonical real-world chain order (JHS/worship-board order):
 * Gate → Wah → Octaver → Comp → Overdrive → Distortion → Phaser → Chorus →
 * Flanger → Tremolo → Delay → Reverb.
 */
export type FxSlotId =
  | 'noiseGate'
  | 'wah'
  | 'octaver'
  | 'compressor'
  | 'overdrive'
  | 'distortion'
  | 'phaser'
  | 'chorus'
  | 'flanger'
  | 'tremolo'
  | 'delay'
  | 'reverb';

/**
 * Per-slot state: `engaged` is the pedal footswitch; `params` holds the knob
 * values (numeric — enum-style knobs store the option index).
 */
export interface FxSlotState {
  engaged: boolean;
  params: Record<string, number>;
}

/** Channel FX rack state — `enabled` is the master rack bypass. */
export interface ChannelFxRackState {
  enabled: boolean;
  slots: Record<FxSlotId, FxSlotState>;
}

export type DcaGroupName =
  | 'None'
  | 'DCA 1 · Vox'
  | 'DCA 2 · Band'
  | 'DCA 3 · Choir'
  | 'DCA 4 · Speech';

export interface InputChannel {
  id: string;
  index: number;
  name: string;
  role: string;
  authority: ControlAuthority;
  levelDb: number;
  peakDb: number;
  gainDb: number;
  faderDb: number;
  mute: boolean;
  solo: boolean;
  phantom48v: boolean;
  padDb: boolean;
  polarityInverted: boolean;
  hpfHz: number;
  pan: number;
  noiseFloorDb: number;
  gateThresholdDb: number;
  /** Explicit per-channel compressor engage switch (OFF by default so clean inputs are never squashed). */
  compEnabled?: boolean;
  compThresholdDb: number;
  compRatio: number;
  eqLowDb: number;
  eqMidDb: number;
  eqMidFreqHz: number;
  eqHighDb: number;
  auxSends: {
    stageMon1Db: number;
    stageMon2Db: number;
    streamBusDb: number;
    subsDb: number;
  };
  dcaGroup: DcaGroupName;
  stereoLinked: boolean;
  mainPaAssign?: boolean;
  streamAssign?: boolean;
  subAssign?: boolean;
  hardwareInputId?: string;
  hardwareInputLabel?: string;
  /** Console input source mode (physical MIC/LINE/INST switch). Older sessions default to 'mic'. */
  inputMode?: ChannelInputMode;
  /** Categorized input source group for Stage 1 (Audio Inputs). */
  inputCategory?: InputSourceCategory;
  /**
   * Input latency alignment delay (ms, 0..=250). Delays THIS strip so faster
   * sources (ASIO-direct mics) sit on the same timeline as slower feeds
   * (loopback / process-loopback / virtual-cable / resampled inputs).
   * The channel meter's live "IN LAT" readout (ring occupancy + device
   * estimate) tells you exactly how much to dial in — or read the slowest
   * input and delay the others to match.
   */
  inputDelayMs?: number;
  /**
   * Per-channel guitar/instrument FX rack (pedalboard). Absent on older
   * sessions — normalized to the default (all bypassed) state on hydration.
   */
  fxRack?: ChannelFxRackState;
}

export type EqFilterType =
  | 'peaking'
  | 'lowshelf'
  | 'highshelf'
  | 'highpass'
  | 'lowpass'
  | 'notch'
  | 'allpass';

/** OS-enumerated playback endpoint with native WASAPI metadata when available. */
export interface AudioOutputDevice extends MediaDeviceInfo {
  /** Set only from the operating system's default-endpoint query. */
  isDefault?: boolean;
  /** Native mix-format channel count; never inferred from a friendly name. */
  channelCount?: number;
  nativeEndpoint?: boolean;
}

export interface EqBand {
  id: string;
  label: string;
  enabled: boolean;
  type: EqFilterType;
  frequency: number;
  gainDb: number;
  q: number;
}

export const ISO_31_FREQUENCIES = [
  20, 25, 31.5, 40, 50, 63, 80, 100, 125, 160, 200, 250, 315, 400, 500, 630, 800, 1000, 1250, 1600,
  2000, 2500, 3150, 4000, 5000, 6300, 8000, 10000, 12500, 16000, 20000,
] as const;

export interface GraphicEq31Band {
  hz?: number;
  frequencyHz?: number;
  index?: number;
  gainDb: number;
}

export interface GraphicEq31Config {
  enabled: boolean;
  rangeDb: 6 | 12;
  stereoLinked?: boolean;
  activeChannel?: 'L' | 'R';
  bands: GraphicEq31Band[];
  bandsRight?: GraphicEq31Band[];
  outputAssignment?: string;
}

export interface CrossoverBandConfig {
  name: string;
  enabled: boolean;
  gainDb: number;
  mute: boolean;
  solo: boolean;
  polarityInverted: boolean;
  delayMs: number;
  outputAssignment?: string;
}

export interface SuperBassConfig {
  enabled: boolean;
  mode: 'deep-sub' | 'punch-808' | 'subharmonic';
  boostDb: number;
  subHarmonics: boolean;
  subInfrasoundHpfHz: number;
}

export interface ActiveCrossoverConfig {
  enabled: boolean;
  stereoLinked?: boolean;
  activeChannel?: 'L' | 'R';
  subToMidHz: number;
  midToHighHz: number;
  slope: 'LR24' | 'LR48' | 'BW18';
  slopeDbPerOct?: number;
  sub: CrossoverBandConfig;
  mid: CrossoverBandConfig;
  high: CrossoverBandConfig;
  subRight?: CrossoverBandConfig;
  midRight?: CrossoverBandConfig;
  highRight?: CrossoverBandConfig;
  outputAssignment?: string;
  superBass?: SuperBassConfig;
}

export interface CleanStandbyConfig {
  dcBlockerEnabled: boolean;
  dcBlockerHz?: number;
  mainsHumNotch: 'off' | '50hz' | '60hz';
  adaptiveStandbyGate: boolean;
  standbyGateEnabled?: boolean;
  standbyGateThresholdDb: number;
  standbyGateHoldMs?: number;
}

export interface SmartAgcConfig {
  enabled: boolean;
  targetRmsDb: number;
  maxBoostDb: number;
  maxCutDb: number;
  gateFloorDb: number;
}

export interface OutputQualityGateConfig {
  enabled: boolean; // Persisted: forces Smart AGC + Safety Limiter + auto-attenuates harmful feedback/clipping
  minQualityScorePct: number; // Default 80%
  autoProtectOnFeedback: boolean;
  autoProtectOnClip: boolean;
}

export type ClarityProfileId =
  | 'reference-pure'
  | 'studio-clarity'
  | 'pc-speaker-pro'
  | 'broadcast-voice'
  | 'live-worship'
  | 'custom';

export interface ClarityConfig {
  enabled: boolean;
  profile: ClarityProfileId;
  /** 0..100 — 4-Band Adaptive Dynamic EQ (De-Mud, De-Box, De-Harsh, Ratio De-Esser) */
  deMudPct: number;
  /** 0..100 — Band-limited (>240 Hz) micro-transient attack focus & room tightener */
  focusPct: number;
  /** 0..100 — 2× oversampled even-harmonic Air & Silk exciter (>4.2 kHz) */
  airSilkPct: number;
  /** 0..100 — 2× oversampled psychoacoustic upper-bass enricher (35–92 Hz -> 85–210 Hz) */
  deepBassPct: number;
  /** 0..100 — Phase-coherent 3-band LR24 parallel mastering glue with auto-makeup */
  gluePct: number;
  /** 0..100 — Elliptical mono-bass (<115 Hz) + correlation-guarded M/S stereo space (>650 Hz) */
  spacePct: number;
  /** Gentle 48 Hz excursion guard preventing PC/laptop speaker cone breakup */
  smallSpeakerGuard: boolean;
  /** Window-gated K-weighted loudness match so Active DSP A/Bs cleanly against Bypass */
  autoLoudnessMatch: boolean;
}

export interface DspConfig {
  bypassed: boolean;
  inputTrimDb: number;
  hpfEnabled: boolean;
  hpfHz: number;
  lpfEnabled: boolean;
  lpfHz: number;
  eqBands: EqBand[];
  compressor: {
    enabled: boolean;
    thresholdDb: number;
    ratio: number;
    attackMs: number;
    releaseMs: number;
    makeupDb: number;
  };
  limiter: {
    enabled: boolean;
    ceilingDb: number;
    releaseMs: number;
  };
  gate: {
    enabled: boolean;
    thresholdDb: number;
    rangeDb: number;
  };
  deEsser: {
    enabled: boolean;
    frequencyHz: number;
    thresholdDb: number;
  };
  polarityInverted: boolean;
  stereoWidth: number; // 0 to 1.5 (1 = normal)
  masterDelayMs: number;
  masterOutputGainDb?: number;
  smartAgc?: SmartAgcConfig;
  qualityGate?: OutputQualityGateConfig;
  graphicEq31?: GraphicEq31Config;
  crossover?: ActiveCrossoverConfig;
  cleanStandby?: CleanStandbyConfig;
  clarity?: ClarityConfig;
}

export interface BroadcastDspConfig {
  enabled: boolean;
  targetLufs: number;
  speechCompThresholdDb: number;
  speechCompRatio: number;
  limiterCeilingDb: number;
  lowCutHz: number;
  presenceBoostDb: number;
  monoSum: boolean;
  avSyncOffsetMs: number;
}

/**
 * Full pro-audio crossover slope & alignment library (6-48 dB/oct across
 * Linkwitz-Riley, Butterworth, and Bessel) — matches the Rust engine's
 * 15-variant `OutputCrossoverSlope` exactly (each one is real & tested).
 * NOTE: LR12 (12 dB/oct LR2) is NOT phase-coherent when two rails split at
 * the same frequency — invert polarity on the high rail when using it.
 */
export type CrossoverSlopeType =
  | 'BW6'
  | 'LR12'
  | 'BW12'
  | 'BS12'
  | 'BW18'
  | 'BS18'
  | 'LR24'
  | 'BW24'
  | 'BS24'
  | 'LR36'
  | 'BW36'
  | 'BS36'
  | 'LR48'
  | 'BW48'
  | 'BS48';

export interface OutputCrossoverConfig {
  enabled: boolean;
  hpfEnabled: boolean;
  hpfHz: number;
  hpfSlope: CrossoverSlopeType;
  lpfEnabled: boolean;
  lpfHz: number;
  lpfSlope: CrossoverSlopeType;
}

export interface OutputAmpConfig {
  standby: boolean;
  limiterEnabled: boolean;
  limiterCeilingDb: number;
  /** Per-zone limiter release (ms, 35..=500). Decoupled from the master limiter so cascaded stages never share identical time constants. */
  limiterReleaseMs?: number;
}

export interface OutputRailTelemetry {
  zoneId: string;
  rmsDb: number;
  peakDb: number;
  limiterReductionDb: number;
  clipping: boolean;
}

export interface SpeakerZone {
  id: string;
  name: string;
  role:
    | 'main-lr'
    | 'sub'
    | 'midrange'
    | 'rear-fill'
    | 'delay'
    | 'center'
    | 'stage-monitor'
    | 'overflow';
  x: number; // 0-100 on floor plan
  y: number; // 0-100 on floor plan
  rotationDeg: number;
  dispersionDeg: number;
  distanceMeters: number;
  delayMs: number;
  levelDb: number;
  mute: boolean;
  polarityInverted: boolean;
  crossoverHz: number;
  crossoverSlope: CrossoverSlopeType | 'BW18' | 'None';
  limiterDb: number;
  /** Stage 4: Per-output independent Parametric EQ */
  eqEnabled?: boolean;
  eqBands?: EqBand[];
  /** Stage 5: Per-output independent HPF + LPF Crossover */
  crossover?: OutputCrossoverConfig;
  /** Stage 6: Per-output independent Power Amplifier stage */
  amp?: OutputAmpConfig;
  hardwareOutput: string;
  hardwareOutputId?: string;
  /** Verified Windows connector route: `${deviceId}::jack::${slot}`. */
  outputJackId?: string;
}

export interface ServicePreset {
  id: string;
  name: string;
  category: string;
  description: string;
  version: string;
  updatedAt: string;
  dsp: DspConfig;
  broadcastDsp: BroadcastDspConfig;
}

export interface ConfigurationVersion {
  id: string;
  version: string;
  presetName: string;
  timestamp: string;
  author: string;
  summary: string;
  deviceId: string;
  platform: PlatformTarget;
  dsp: DspConfig;
  broadcastDsp: BroadcastDspConfig;
  zones: SpeakerZone[];
}

export interface MicrophoneProfile {
  id: string;
  role: string;
  makeModel: string;
  pickupPattern: 'Cardioid' | 'Supercardioid' | 'Omnidirectional' | 'Shotgun';
  sensitivityMvPa: number;
  requiresPhantom: boolean;
  recommendedGainDb: number;
  hpfHz: number;
  eqHints: EqBand[];
  compThresholdDb: number;
  compRatio: number;
  feedbackNote: string;
}

export interface InstrumentProfile {
  id: string;
  instrument: string;
  sourceType: string;
  diRequired: boolean;
  hpfHz: number;
  eqHints: EqBand[];
  compThresholdDb: number;
  compRatio: number;
  diagnosticNotes: string[];
}

export type AudioSourceSimulation = 'live-mic' | 'desktop-audio' | 'pink-noise';

export interface ChannelSignalTelemetry {
  rmsDb: number;
  peakDb: number;
  noiseFloorDb: number;
  compGrDb?: number;
}

export interface SignalTelemetry {
  source: AudioSourceSimulation;
  isRunning: boolean;
  sampleRate: number;
  activeInputLabel: string | null;
  capturedChannels: number;
  preRmsDb: number;
  postRmsDb: number;
  postLRmsDb: number;
  postRRmsDb: number;
  prePeakDb: number;
  postPeakDb: number;
  postLPeakDb: number;
  postRPeakDb: number;
  estimatedLufs: number;
  gainReductionDb: number;
  agcGainDb?: number;
  qualityScorePct?: number;
  qualityGateEngaged?: boolean;
  qualityGateReason?: string | null;
  activeSurgicalFilters?: string[];
  noiseFloorDb: number;
  channelLevels: ChannelSignalTelemetry[];
  feedbackRisk: {
    detected: boolean;
    severity: 'clear' | 'watch' | 'ring';
    frequencyHz: number | null;
    heldSec: number;
    prominenceDb: number;
    persistenceSec: number;
    confidence: number;
  };
  humRisk: {
    detected: boolean;
    fundamentalHz: number | null;
    harmonic100Db: number;
    harmonic150Db: number;
    confidence: number;
  };
  mudRisk: {
    detected: boolean;
    bandEnergyDb: number;
    centerHz: number;
  };
  clippingEvents: number;
}

export interface ProposedDspPatch {
  description: string;
  hpfHz?: number;
  hpfEnabled?: boolean;
  eqBandUpdate?: Partial<EqBand> & { index?: number };
  compressorUpdate?: Partial<DspConfig['compressor']>;
  limiterUpdate?: Partial<DspConfig['limiter']>;
}

export interface DiagnosticFinding {
  id: string;
  timestamp: string;
  severity: 'nominal' | 'advisory' | 'warning' | 'critical';
  category: 'feedback' | 'hum' | 'acoustics' | 'gain-staging' | 'broadcast' | 'hardware';
  title: string;
  evidence: string;
  confidence: number;
  explanation: string;
  physicalChecks: string[];
  proposedPatch?: ProposedDspPatch;
  status: 'pending' | 'approved' | 'verified' | 'dismissed';
  beforeSnapshot?: {
    rmsDb: number;
    peakDb: number;
    problemMetricDb?: number;
  };
  afterSnapshot?: {
    rmsDb: number;
    peakDb: number;
    problemMetricDb?: number;
  };
}

export interface AuditEvent {
  id: string;
  timestamp: string;
  actor: string;
  action: string;
  detail: string;
  authority: 'operator' | 'system' | 'ai-approved';
}

export type AuditAuthority = AuditEvent['authority'];

export interface AcousticMeasurement {
  id: string;
  name: string;
  position: string;
  calibratedMic: boolean;
  micModel: string;
  splC: number;
  rt60AvgSec: number;
  octaveRt60: { bandHz: number; seconds: number }[];
  frequencyResponse: { freqHz: number; db: number; targetDb: number }[];
  notes: string;
}

export interface ObsStatus {
  connected: boolean;
  websocketUrl: string;
  activeScene: string;
  scenes: string[];
  streaming: boolean;
  recording: boolean;
  bitrateKbps: number;
  droppedFrames: number;
  cpuUsagePct: number;
  audioMonitorMode: 'Monitor Off' | 'Monitor Only' | 'Monitor and Output';
  syncWarning: boolean;
}

export type MidiMessageType = 'cc' | 'note' | 'pitchbend';

export type MidiControlMode = 'continuous' | 'toggle' | 'momentary';

export type MidiTargetParam =
  | 'dsp.inputTrimDb'
  | 'dsp.hpfHz'
  | 'dsp.eqBand1.gainDb'
  | 'dsp.eqBand2.gainDb'
  | 'dsp.eqBand3.gainDb'
  | 'dsp.eqBand4.gainDb'
  | 'dsp.eqBand5.gainDb'
  | 'dsp.eqBand6.gainDb'
  | 'dsp.compressor.thresholdDb'
  | 'dsp.limiter.ceilingDb'
  | 'dsp.bypassed'
  | 'master.emergencyMute'
  | 'channel.1.faderDb'
  | 'channel.2.faderDb'
  | 'channel.1.mute'
  | 'channel.2.mute';

export interface MidiMapping {
  id: string;
  label: string;
  enabled: boolean;
  deviceName: string;
  channel: number; // 1-16
  messageType: MidiMessageType;
  controller: number; // CC# or Note# (0-127)
  target: MidiTargetParam;
  mode: MidiControlMode;
  minVal: number;
  maxVal: number;
  invert: boolean;
  lastRawValue?: number;
  lastUpdatedAt?: string;
}

export interface MidiDeviceInfo {
  id: string;
  name: string;
  manufacturer: string;
  direction: 'input' | 'output';
  state: 'connected' | 'disconnected';
}

export interface MidiPacket {
  deviceName: string;
  channel: number;
  messageType: MidiMessageType;
  controller: number;
  rawValue: number; // 0-127 for CC/Note, 0-16383 for PitchBend
  timestamp: string;
}

export type ServiceSegmentName =
  | 'Prelude'
  | 'Worship'
  | 'Sermon'
  | 'Altar Call'
  | 'Communion'
  | 'Benediction';

export interface AutomationEvent {
  id: string;
  offsetMs: number;
  targetType: 'channel' | 'master';
  channelId?: string;
  channelIndex?: number;
  channelName?: string;
  param: 'faderDb' | 'mute' | 'masterTrimDb' | 'emergencyMute';
  value: number | boolean;
}

export interface AutomationInitialState {
  channels: Record<string, { faderDb: number; mute: boolean }>;
  masterTrimDb: number;
  emergencyMuted: boolean;
}

export interface AutomationSnapshot {
  id: string;
  name: string;
  segment: ServiceSegmentName;
  createdAt: string;
  durationMs: number;
  loop: boolean;
  deviceId: string;
  initialState: AutomationInitialState;
  events: AutomationEvent[];
}

export interface BassDiConfig {
  bypassed: boolean;
  inputPadDb: boolean;
  groundLift: boolean;
  polarityInverted: boolean;
  inputTrimDb: number;
  subsonicHpfHz: number;
  humNotch50Hz: boolean;
  humNotch60Hz: boolean;
  crossoverHz: number;
  lowBandComp: {
    enabled: boolean;
    thresholdDb: number;
    ratio: number;
  };
  highBandDrive: {
    enabled: boolean;
    drivePct: number;
    presenceDb: number;
    cabinetVoicing: 'DI Clean' | 'Ampeg SVT 8x10' | 'B-15 Vintage Tube' | 'Modern Punch';
  };
  blendPct: number;
  outputLevelDb: number;
  tunerRefHz: number;
}

export type ConsoleThemeId =
  | 'midnight-studio'
  | 'analog-amber'
  | 'broadcast-emerald'
  | 'sanctuary-indigo'
  | 'daylight-foh'
  | 'warm-daylight';

export type NavDockPosition = 'left' | 'right' | 'top' | 'bottom';

export type ShortcutActionId =
  | 'mute-all'
  | 'tap-tempo'
  | 'save-snapshot'
  | 'total-bypass'
  | 'toggle-engine'
  | 'toggle-monitor'
  | 'undo-dsp'
  | 'mute-band'
  | 'clear-solos'
  | 'jump-console'
  | 'jump-dsp'
  | 'jump-feedback';

export interface KeyboardShortcutBinding {
  id: string;
  actionId: ShortcutActionId;
  label: string;
  description: string;
  category: 'Safety' | 'Timing & Snapshots' | 'Console Mix' | 'Navigation';
  keyCombo: string;
  enabled: boolean;
}

export interface TapTempoState {
  bpm: number;
  quarterMs: number;
  dottedEighthMs: number;
  tapCount: number;
  lastTapAt: number;
}

export interface RemoteAccessConfig {
  sessionToken: string;
  pinEnabled: boolean;
  pinCode: string;
  allowGainAdjustment: boolean;
  allowMuteControl: boolean;
  allowMasterTrim: boolean;
  lanHostOverride: string;
  createdAt: string;
}

export interface RemoteClientSession {
  clientId: string;
  role: 'desktop' | 'mobile';
  deviceName: string;
  ip: string;
  connectedAt: string;
  lastSeenAt: string;
}

export interface NetworkInterfaceInfo {
  name: string;
  address: string;
  url: string;
}

export interface SyncedConsoleState {
  venue: {
    organization: string;
    venueName: string;
    roomName: string;
    targetPlatform: PlatformTarget;
    driver: DriverBackend;
    sampleRate: number;
    bufferSize: number;
    activeDeviceId: string;
  };
  channels: InputChannel[];
  dsp: DspConfig;
  activePresetId: string;
  broadcastDsp: BroadcastDspConfig;
  zones: SpeakerZone[];
  obsStatus: ObsStatus;
  measurement: AcousticMeasurement;
  bassDi: BassDiConfig;
  emergencyMuted: boolean;
  findings: DiagnosticFinding[];
  remoteAccess: RemoteAccessConfig;
}

export interface DetectedHardwareEndpoint {
  id: string;
  browserDeviceId?: string;
  name: string;
  direction: 'input' | 'output' | 'duplex';
  kind: 'internal' | 'usb-audio' | 'thunderbolt' | 'bluetooth' | 'virtual' | 'network-console' | 'unknown';
  source: 'browser-media' | 'os-probe' | 'lan-discovery';
  vendorId?: string;
  productId?: string;
  manufacturer?: string;
  estimatedInputChannels: number;
  estimatedOutputChannels: number;
  matchedDeviceId: string;
  matchedLabel: string;
  confidence: 'exact-usb-id' | 'model-match' | 'vendor-match' | 'auto-synthesized';
  recommendedDriver: DriverBackend;
  recommendedSampleRate: number;
  asioDriverName?: string;
  isDefault?: boolean;
  hostAddress?: string;
  detectedAt: string;
  cachedFromIndexedDb?: boolean;
  lastSeenAt?: string;
  seenCount?: number;
  synthesizedDevice?: HardwareDevice;
}




