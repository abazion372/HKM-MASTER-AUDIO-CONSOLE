/**
 * Native Windows System-Audio Loopback Bridge Metadata & Device Classifier.
 * 100% Native Rust WASAPI — zero browser `getDisplayMedia` or `AudioContext` code.
 */

import { isDesktopApp } from '../utils/appApi.ts';
import {
  NATIVE_DESKTOP_AUDIO_ID,
  isLoopbackInputLabel,
  normalizeDeviceLabel,
} from '../utils/audioNaming.ts';
import { nativeEngineListDevices } from '../utils/nativeDesktopAudio.ts';

export type SystemAudioCaptureMethod =
  | 'display-media'
  | 'specialized-interface'
  | 'native-wasapi';

export type DesktopBridgeLoopbackRisk =
  | 'idle'
  | 'safe-tab-isolated'
  | 'safe-separate-output'
  | 'safe-process-excluded'
  | 'unsafe-shared-bus';

export interface SpecializedDesktopInterface {
  deviceId: string;
  label: string;
  groupId: string;
  kind: 'virtual-cable' | 'stereo-mix' | 'voicemeeter' | 'blackhole' | 'native-wasapi' | 'custom';
}

export interface SystemAudioBridgeState {
  active: boolean;
  method: SystemAudioCaptureMethod;
  displaySurface: string | null;
  inputLabel: string | null;
  specializedDeviceId: string | null;
  loopbackRisk: DesktopBridgeLoopbackRisk;
  selfLoopbackBlocked: boolean;
  streamLoopbackBlocked: boolean;
  safetyReason: string | null;
  sampleRate: number | null;
}

export const INITIAL_DESKTOP_BRIDGE_STATE: SystemAudioBridgeState = {
  active: false,
  method: 'native-wasapi',
  displaySurface: null,
  inputLabel: null,
  specializedDeviceId: null,
  loopbackRisk: 'idle',
  selfLoopbackBlocked: false,
  streamLoopbackBlocked: false,
  safetyReason: null,
  sampleRate: null,
};

function classifySpecializedInterfaceKind(
  label: string,
  deviceId: string
): SpecializedDesktopInterface['kind'] {
  if (deviceId === NATIVE_DESKTOP_AUDIO_ID) return 'native-wasapi';
  const l = label.toLowerCase();
  if (/voicemeeter/i.test(l)) return 'voicemeeter';
  if (/blackhole|soundflower/i.test(l)) return 'blackhole';
  if (/cable|vb-audio/i.test(l)) return 'virtual-cable';
  if (/stereo\s*mix|what\s*u\s*hear|wave\s*out\s*mix/i.test(l)) return 'stereo-mix';
  return 'custom';
}

/**
 * Discovers OS-level specialized desktop loopback bridges (Windows Process-Exclusion
 * Loopback + virtual audio cables) directly from the Native Rust Audio Engine.
 */
export async function enumerateSpecializedDesktopInterfaces(): Promise<SpecializedDesktopInterface[]> {
  const results: SpecializedDesktopInterface[] = [];
  const seenIds = new Set<string>();
  const seenNames = new Set<string>();

  if (isDesktopApp()) {
    results.push({
      deviceId: NATIVE_DESKTOP_AUDIO_ID,
      label: 'Windows Desktop Audio (Native Rust WASAPI Process-Exclusion)',
      groupId: 'native-wasapi-loopback',
      kind: 'native-wasapi',
    });
    seenIds.add(NATIVE_DESKTOP_AUDIO_ID);
  }

  try {
    const nativeDevs = await nativeEngineListDevices();
    for (const d of nativeDevs) {
      if (d.kind !== 'input') continue;
      if (!isLoopbackInputLabel(d.name)) continue;
      const norm = normalizeDeviceLabel(d.name);
      if (seenIds.has(d.id) || (norm && seenNames.has(norm))) continue;
      seenIds.add(d.id);
      if (norm) seenNames.add(norm);
      results.push({
        deviceId: d.id,
        label: d.name,
        groupId: 'native-wasapi',
        kind: classifySpecializedInterfaceKind(d.name, d.id),
      });
    }
  } catch {
    // ignore enumeration error
  }

  return results;
}
