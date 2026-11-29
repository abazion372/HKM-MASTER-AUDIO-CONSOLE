/**
 * System-audio input bridge — types and virtual-interface enumeration.
 *
 * v1.5 native engine: the actual desktop-audio capture is a WASAPI
 * process-exclusion loopback running inside the Rust engine, so this module
 * no longer owns any stream acquisition — it keeps the UI-facing state
 * shapes (risk pills, method selectors) that TopBar / Diagnostics /
 * useHardwareManager consume.
 */

import { isDesktopApp } from '../utils/appApi.ts';
import { listEngineDevices } from '../utils/nativeDesktopAudio.ts';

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
  method: isDesktopApp() ? 'native-wasapi' : 'display-media',
  displaySurface: null,
  inputLabel: null,
  specializedDeviceId: null,
  loopbackRisk: 'idle',
  selfLoopbackBlocked: false,
  streamLoopbackBlocked: false,
  safetyReason: null,
  sampleRate: null,
};

const VIRTUAL_CABLE_RE = /\b(vb-?audio|cable\s*out|cable\s*in|virtual\s*cable|voicemeeter|blackhole)\b/i;

function classifyInterface(label: string): SpecializedDesktopInterface['kind'] {
  if (VIRTUAL_CABLE_RE.test(label)) {
    if (/voicemeeter/i.test(label)) return 'voicemeeter';
    if (/blackhole/i.test(label)) return 'blackhole';
    return 'virtual-cable';
  }
  if (/stereo\s*mix/i.test(label)) return 'stereo-mix';
  return 'custom';
}

/**
 * Enumerate the interfaces usable as a "system audio" source.
 *
 * - Desktop shell: the native WASAPI process-exclusion loopback entry plus
 *   render endpoints that look like virtual cables (loopback-capturable).
 * - Web: browser input devices that look like virtual cables.
 */
export async function enumerateSpecializedDesktopInterfaces(): Promise<SpecializedDesktopInterface[]> {
  if (isDesktopApp()) {
    const devices = await listEngineDevices();
    const out: SpecializedDesktopInterface[] = [
      {
        deviceId: 'native-desktop-audio',
        label: 'Windows WASAPI Process-Exclusion Loopback (All Apps)',
        groupId: 'hkm-native-desktop',
        kind: 'native-wasapi',
      },
    ];
    for (const d of devices) {
      if (d.direction === 'render' && VIRTUAL_CABLE_RE.test(d.label)) {
        out.push({
          deviceId: d.id,
          label: d.label,
          groupId: 'hkm-native-desktop',
          kind: classifyInterface(d.label),
        });
      }
    }
    return out;
  }
  if (typeof navigator === 'undefined' || !navigator.mediaDevices?.enumerateDevices) {
    return [];
  }
  try {
    const devices = await navigator.mediaDevices.enumerateDevices();
    return devices
      .filter((d) => d.kind === 'audioinput' && VIRTUAL_CABLE_RE.test(d.label || ''))
      .map((d) => ({
        deviceId: d.deviceId,
        label: d.label || 'Virtual Interface',
        groupId: d.groupId || 'web-virtual',
        kind: classifyInterface(d.label || ''),
      }));
  } catch {
    return [];
  }
}
