import { isDesktopApp } from './appApi.ts';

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
  /** Live native output stream: null = off, 'shared …' / 'exclusive …' = running, '…-error: …' = last failure. */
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

/**
 * One physical jack of a native audio endpoint, as reported by the Windows
 * Device Topology API (IKsJackDescription) via the Rust shell.
 */
export interface DesktopJackDescription {
  endpointId: string;
  friendlyName: string;
  jackIndex: number;
  /** 0x00RRGGBB, 0 when unknown. */
  colorRgb: number;
  /** Interleaved channel ordinal derived from ChannelMapping, -1 if unknown. */
  channel: number;
  /** Original Windows SPEAKER_* channel mask for this connector. */
  channelMask: number;
  /** Number of speaker positions in channelMask. */
  channelCount: number;
  isConnected: boolean;
  /** e.g. 'eJackConnType3Point5mm'. */
  connectorType: string;
  /** e.g. 'eGeoLocRear'. */
  location: string;
}

/** Native engine endpoint (WASAPI MMDevice), enumerated by the Rust shell. */
export interface EngineDeviceInfo {
  id: string;
  label: string;
  /** 'render' | 'capture' | 'loopback' */
  direction: string;
  channels: number;
  sampleRate: number;
  isDefault: boolean;
  isLoopback: boolean;
}

/** Native engine status (see src-tauri/src/engine/params.rs). */
export interface EngineStatus {
  running: boolean;
  sampleRate: number;
  periodFrames: number;
  renderChannels: number;
  renderEndpoint: string | null;
  renderMode: string | null;
  captures: string[];
  underruns: number;
  overruns: number;
  recoveries: number;
  lastError: string | null;
}

interface TauriRuntimeCore {
  invoke<T>(command: string, args?: unknown): Promise<T>;
}

export function getTauriCore(): TauriRuntimeCore | undefined {
  if (typeof window === 'undefined') return undefined;
  return window.__TAURI__?.core as unknown as TauriRuntimeCore | undefined;
}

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

/**
 * Native IKsJackDescription jack metadata (colour, connector, panel location)
 * for every output endpoint. Desktop shell only — on web or on failure it
 * returns [] and never throws, so callers can treat it as a pure hint.
 */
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

/** Enumerate native WASAPI endpoints (render + capture). Web: []. */
export async function listEngineDevices(): Promise<EngineDeviceInfo[]> {
  if (!isDesktopApp()) return [];
  const core = getTauriCore();
  if (!core?.invoke) return [];
  try {
    return await core.invoke<EngineDeviceInfo[]>('engine_list_devices');
  } catch {
    return [];
  }
}

export async function setDesktopAudioSourceIsolation(
  enabled: boolean
): Promise<DesktopSourceIsolationStatus | null> {
  const core = getTauriCore();
  if (!core?.invoke) return null;
  return core.invoke<DesktopSourceIsolationStatus>('set_desktop_audio_source_isolation', { enabled });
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
    // ignore if command unavailable on older build
  }
}

export async function finishDesktopUpdateAndExit(): Promise<void> {
  const core = getTauriCore();
  if (!core?.invoke) return;
  try {
    await core.invoke('finish_update_and_exit');
  } catch {
    // ignore if command unavailable on older build
  }
}
