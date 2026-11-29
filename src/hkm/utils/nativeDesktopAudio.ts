import { isDesktopApp } from './appApi.ts';
import type {
  DspConfig,
  InputChannel,
  SpeakerZone,
} from '../types/audio.ts';

export const NATIVE_DESKTOP_AUDIO_ID = 'native-desktop-audio';
export const NATIVE_APP_AUDIO_PREFIX = 'native-app-audio:';

export function isNativeDesktopInputId(deviceId?: string): boolean {
  if (!deviceId) return false;
  return deviceId === NATIVE_DESKTOP_AUDIO_ID || deviceId.startsWith(NATIVE_APP_AUDIO_PREFIX);
}

export function parseNativeAppPid(deviceId?: string): number | null {
  if (!deviceId || !deviceId.startsWith(NATIVE_APP_AUDIO_PREFIX)) return null;
  const parsed = Number.parseInt(deviceId.slice(NATIVE_APP_AUDIO_PREFIX.length), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
}

export interface DesktopAudioStatus {
  supported: boolean;
  osBuild: number;
  apoActive: boolean;
  activeStreams: string[];
  rawOutputMode?: string | null;
  reason: string | null;
}

export interface DesktopAudioSession {
  pid: number;
  name: string;
  exePath: string;
  state: 'active' | 'inactive' | string;
}

export interface RawOutputEndpointInfo {
  id: string;
  name: string;
  isDefault: boolean;
  rawSupported: boolean;
  apoRegistered: boolean;
  channels?: number;
  isMultichannelCapable?: boolean;
}

export interface ApoSystemStatus {
  dllBundled: boolean;
  dllPath: string | null;
  apoRegisteredAny: boolean;
  apoLoadedInAudiodg: boolean;
  drySuppressionActive: boolean;
  rawOutputActive: boolean;
  selectedEndpointId: string | null;
  endpoints: RawOutputEndpointInfo[];
  note: string;
}

export interface DesktopSourceIsolationStatus {
  enabled: boolean;
  mutedSessions: number;
  skippedSessions: number;
  message: string | null;
}

export interface DesktopJackDescription {
  endpointId: string;
  friendlyName: string;
  jackIndex: number;
  colorRgb: number;
  channel: number;
  isConnected: boolean;
  connectorType: string;
  location: string;
}

// ---------------------------------------------------------------------------
// HKM Core Audio Engine v2 — Native Rust 64-Bit Engine Contracts
// ---------------------------------------------------------------------------

export type NativeDriverPreference = 'auto' | 'wasapi-exclusive' | 'wasapi-raw' | 'asio';

export interface NativeAudioDeviceInfo {
  id: string;
  name: string;
  kind: 'input' | 'output' | 'asio' | string;
  isDefault: boolean;
  channels: number;
  sampleRate: number;
  backend: string;
}

export interface NativeMonitorState {
  monitorAudible: boolean;
  monitorLevelDb: number;
  talkbackActive: boolean;
  emergencyMuted: boolean;
}

export interface NativeStartRequest {
  sourceMode: string;
  outputDeviceId: string | null;
  outputDeviceLabel: string | null;
  driverPreference: NativeDriverPreference;
  sampleRate: number;
  channels: InputChannel[];
  dsp: DspConfig;
  zones: SpeakerZone[];
  monitor: NativeMonitorState;
}

export interface NativeEngineStatus {
  running: boolean;
  backend: string;
  exclusiveMode: boolean;
  rawMode: boolean;
  bypassed: boolean;
  sampleRate: number;
  bufferFrames: number;
  bitDepth: number;
  outputChannels: number;
  roundTripLatencyMs: number;
  outputDeviceName: string;
  activeInputLabel: string;
  activeInputCount: number;
  xruns: number;
  cpuLoadPct: number;
  lastError: string | null;
}

export interface NativeChannelMeter {
  rmsDb: number;
  peakDb: number;
  compGrDb: number;
  active: boolean;
}

export interface NativeZoneMeter {
  zoneId: string;
  rmsDb: number;
  peakDb: number;
  truePeakDb: number;
  limiterReductionDb: number;
  clipping: boolean;
}

export interface NativeFeedbackRisk {
  detected: boolean;
  severity: 'clear' | 'watch' | 'ring';
  frequencyHz: number | null;
  heldSec: number;
  prominenceDb: number;
  persistenceSec: number;
  confidence: number;
}

export interface NativeHumRisk {
  detected: boolean;
  fundamentalHz: 50 | 60 | null;
  harmonic100Db: number;
  harmonic150Db: number;
  confidence: number;
}

export interface NativeMudRisk {
  detected: boolean;
  bandEnergyDb: number;
  centerHz: number;
}

export interface NativeTelemetrySnapshot {
  running: boolean;
  sampleRate: number;
  backend: string;
  exclusiveMode: boolean;
  bypassed: boolean;
  roundTripLatencyMs: number;
  xruns: number;
  activeInputLabel: string;
  capturedChannels: number;
  preRmsDb: number;
  postRmsDb: number;
  postLRmsDb: number;
  postRRmsDb: number;
  prePeakDb: number;
  postPeakDb: number;
  postLPeakDb: number;
  postRPeakDb: number;
  truePeakDb: number;
  estimatedLufs: number;
  gainReductionDb: number;
  noiseFloorDb: number;
  clippingEvents: number;
  feedbackRisk: NativeFeedbackRisk;
  humRisk: NativeHumRisk;
  mudRisk: NativeMudRisk;
  channels: NativeChannelMeter[];
  zones: NativeZoneMeter[];
  spectrumPreDb: number[] | null;
  spectrumPostDb: number[] | null;
}

interface TauriRuntimeCore {
  invoke<T>(command: string, args?: unknown): Promise<T>;
}

function getTauriCore(): TauriRuntimeCore | undefined {
  if (typeof window === 'undefined') return undefined;
  return window.__TAURI__?.core as unknown as TauriRuntimeCore | undefined;
}

export function hasNativeAudioEngine(): boolean {
  return Boolean(getTauriCore()?.invoke);
}

export async function nativeEngineListDevices(): Promise<NativeAudioDeviceInfo[]> {
  const core = getTauriCore();
  if (!core?.invoke) return [];
  try {
    return await core.invoke<NativeAudioDeviceInfo[]>('native_engine_list_devices');
  } catch {
    return [];
  }
}

export async function nativeEngineStart(request: NativeStartRequest): Promise<NativeEngineStatus> {
  const core = getTauriCore();
  if (!core?.invoke) {
    throw new Error(
      'HKM Core Audio Engine v2 (Native 64-Bit Rust) requires the HKM Desktop Application.'
    );
  }
  return core.invoke<NativeEngineStatus>('native_engine_start', { request });
}

export async function nativeEngineStop(): Promise<void> {
  const core = getTauriCore();
  if (!core?.invoke) return;
  try {
    await core.invoke('native_engine_stop');
  } catch {
    // ignore stop errors during teardown
  }
}

export async function nativeEngineUpdateChannels(
  channels: InputChannel[],
  sourceMode: string
): Promise<void> {
  const core = getTauriCore();
  if (!core?.invoke) return;
  try {
    await core.invoke('native_engine_update_channels', { channels, sourceMode });
  } catch {
    // ignore transient IPC error
  }
}

export async function nativeEngineUpdateDsp(dsp: DspConfig): Promise<void> {
  const core = getTauriCore();
  if (!core?.invoke) return;
  try {
    await core.invoke('native_engine_update_dsp', { dsp });
  } catch {
    // ignore transient IPC error
  }
}

export async function nativeEngineUpdateZones(zones: SpeakerZone[]): Promise<void> {
  const core = getTauriCore();
  if (!core?.invoke) return;
  try {
    await core.invoke('native_engine_update_zones', { zones });
  } catch {
    // ignore transient IPC error
  }
}

export async function nativeEngineUpdateMonitor(monitor: NativeMonitorState): Promise<void> {
  const core = getTauriCore();
  if (!core?.invoke) return;
  try {
    await core.invoke('native_engine_update_monitor', { monitor });
  } catch {
    // ignore transient IPC error
  }
}

export async function nativeEngineSetOutputDevice(
  outputDeviceId: string | null,
  outputDeviceLabel: string | null,
  driverPreference?: NativeDriverPreference
): Promise<NativeEngineStatus | null> {
  const core = getTauriCore();
  if (!core?.invoke) return null;
  return core.invoke<NativeEngineStatus>('native_engine_set_output_device', {
    outputDeviceId: outputDeviceId || null,
    outputDeviceLabel: outputDeviceLabel || null,
    driverPreference: driverPreference ?? null,
  });
}

export async function nativeEngineStatus(): Promise<NativeEngineStatus | null> {
  const core = getTauriCore();
  if (!core?.invoke) return null;
  try {
    return await core.invoke<NativeEngineStatus>('native_engine_status');
  } catch {
    return null;
  }
}

export async function nativeEngineTelemetry(
  includeSpectrum = false
): Promise<NativeTelemetrySnapshot | null> {
  const core = getTauriCore();
  if (!core?.invoke) return null;
  try {
    return await core.invoke<NativeTelemetrySnapshot>('native_engine_telemetry', {
      includeSpectrum,
    });
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------
// OS System / APO / Jack Metadata Commands
// ---------------------------------------------------------------------------

export async function getDesktopAudioStatus(): Promise<DesktopAudioStatus> {
  const core = getTauriCore();
  if (!core?.invoke) {
    return {
      supported: false,
      osBuild: 0,
      apoActive: false,
      activeStreams: [],
      reason: 'Desktop Tauri runtime is not active.',
    };
  }
  try {
    return await core.invoke<DesktopAudioStatus>('desktop_audio_status');
  } catch (err) {
    return {
      supported: false,
      osBuild: 0,
      apoActive: false,
      activeStreams: [],
      reason: String(err),
    };
  }
}

export async function listDesktopAudioSessions(): Promise<DesktopAudioSession[]> {
  const core = getTauriCore();
  if (!core?.invoke) return [];
  try {
    return await core.invoke<DesktopAudioSession[]>('list_desktop_audio_sessions');
  } catch {
    return [];
  }
}

export async function listDesktopJackDescriptions(): Promise<DesktopJackDescription[]> {
  if (!isDesktopApp()) return [];
  const core = getTauriCore();
  if (!core?.invoke) return [];
  try {
    return await core.invoke<DesktopJackDescription[]>('list_jack_descriptions');
  } catch {
    return [];
  }
}

export async function setDesktopAudioSourceIsolation(
  enabled: boolean
): Promise<DesktopSourceIsolationStatus | null> {
  const core = getTauriCore();
  if (!core?.invoke) return null;
  return core.invoke<DesktopSourceIsolationStatus>('set_desktop_audio_source_isolation', {
    enabled,
  });
}

export async function getApoStatus(): Promise<ApoSystemStatus | null> {
  if (!isDesktopApp()) return null;
  const core = getTauriCore();
  if (!core?.invoke) return null;
  try {
    return await core.invoke<ApoSystemStatus>('get_apo_status');
  } catch {
    return null;
  }
}

export async function setApoDrySuppression(
  enabled: boolean,
  endpointId?: string
): Promise<boolean> {
  const core = getTauriCore();
  if (!core?.invoke) return false;
  try {
    return await core.invoke<boolean>('set_apo_dry_suppression', {
      enabled,
      endpointId: endpointId || null,
    });
  } catch {
    return false;
  }
}

export async function installSystemApo(endpointId: string): Promise<string> {
  const core = getTauriCore();
  if (!core?.invoke) {
    throw new Error('Requires Windows desktop app.');
  }
  return core.invoke<string>('install_system_apo', { endpointId });
}

export async function uninstallSystemApo(endpointId: string): Promise<string> {
  const core = getTauriCore();
  if (!core?.invoke) {
    throw new Error('Requires Windows desktop app.');
  }
  return core.invoke<string>('uninstall_system_apo', { endpointId });
}

export async function openWindowsSoundSettings(
  page: 'apps-volume' | 'sound' | 'mmsys' | 'speaker-config' = 'apps-volume'
): Promise<boolean> {
  const core = getTauriCore();
  if (!core?.invoke) return false;
  try {
    await core.invoke('open_windows_sound_settings', { page });
    return true;
  } catch {
    return false;
  }
}

export async function prepareDesktopForUpdate(): Promise<void> {
  const core = getTauriCore();
  if (!core?.invoke) return;
  try {
    await core.invoke('prepare_for_update');
  } catch {
    // ignore
  }
}

export async function finishDesktopUpdateAndExit(): Promise<void> {
  const core = getTauriCore();
  if (!core?.invoke) return;
  try {
    await core.invoke('finish_update_and_exit');
  } catch {
    // ignore
  }
}
