import os from 'node:os';
import crypto from 'node:crypto';
import { NextRequest, NextResponse } from 'next/server';
import { audioStore, type RemoteAccessState } from '@/lib/hkm-store';
import { getWsClients, wsBroadcast } from '@/lib/hkm-relay';

export const dynamic = 'force-dynamic';

function safeEqualStr(a: string, b: string): boolean {
  if (!a || !b) return false;
  const ba = Buffer.from(a, 'utf8');
  const bb = Buffer.from(b, 'utf8');
  if (ba.length !== bb.length) return false;
  return crypto.timingSafeEqual(ba, bb);
}

function isAuthorizedDesktop(req: NextRequest, sessionToken: string): boolean {
  const desktopSecret = process.env.HKM_DESKTOP_SECRET || '';
  if (desktopSecret) {
    return safeEqualStr(req.headers.get('x-hkm-desktop-secret') || '', desktopSecret);
  }
  const tok = req.headers.get('x-hkm-session-token') || '';
  return safeEqualStr(tok, sessionToken);
}

function redactRemoteAccess(ra: RemoteAccessState) {
  return {
    pinEnabled: ra.pinEnabled,
    pinConfigured: Boolean(ra.pinCode),
    allowGainAdjustment: ra.allowGainAdjustment,
    allowMuteControl: ra.allowMuteControl,
    allowMasterTrim: ra.allowMasterTrim,
    lanHostOverride: ra.lanHostOverride,
    createdAt: ra.createdAt,
  };
}

function getRequestOrigin(req: NextRequest): { proto: string; host: string } {
  const host = req.headers.get('host') ?? req.headers.get('x-forwarded-host') ?? 'localhost:3000';
  const proto =
    req.headers.get('x-forwarded-proto') ??
    (host.startsWith('localhost') || host.startsWith('127.0.0.1') ? 'http' : 'https');
  return { proto, host };
}

/**
 * Real LAN addresses of the machine running the console (best practice for
 * phone pairing): every non-internal IPv4 interface, most-likely-used first.
 * Falls back to the request host when the OS reports nothing usable.
 */
function lanInterfaces(req: NextRequest): Array<{ name: string; address: string; url: string }> {
  const { proto, host } = getRequestOrigin(req);
  const out: Array<{ name: string; address: string; url: string }> = [];
  const seen = new Set<string>();
  for (const [ifaceName, addrs] of Object.entries(os.networkInterfaces())) {
    for (const addr of addrs ?? []) {
      if (addr.family !== 'IPv4' || addr.internal) continue;
      if (seen.has(addr.address)) continue;
      seen.add(addr.address);
      out.push({ name: ifaceName, address: addr.address, url: `http://${addr.address}:3000` });
    }
  }
  if (out.length === 0) {
    out.push({ name: 'Current Console Host', address: host, url: `${proto}://${host}` });
  }
  return out;
}

export async function GET(req: NextRequest) {
  const state = audioStore.ensureStore();
  const authed = isAuthorizedDesktop(req, state.remoteAccess.sessionToken);
  const clients = authed ? await getWsClients() : [];
  const interfaces = authed ? lanInterfaces(req) : [];
  return NextResponse.json({
    authenticated: authed,
    remoteAccess: authed ? state.remoteAccess : redactRemoteAccess(state.remoteAccess),
    clients,
    interfaces,
  });
}

const ALLOWED_PATCH_KEYS = new Set([
  'pinEnabled',
  'pinCode',
  'allowGainAdjustment',
  'allowMuteControl',
  'allowMasterTrim',
  'lanHostOverride',
]);

export async function PATCH(req: NextRequest) {
  const state = audioStore.ensureStore();
  if (!isAuthorizedDesktop(req, state.remoteAccess.sessionToken)) {
    return NextResponse.json({ ok: false, error: 'Unauthorized.' }, { status: 401 });
  }
  let raw: unknown;
  try {
    raw = await req.json();
  } catch {
    return NextResponse.json({ ok: false, error: 'Malformed JSON body.' }, { status: 400 });
  }
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    return NextResponse.json({ ok: false, error: 'Body must be a JSON object.' }, { status: 400 });
  }
  const obj = raw as Record<string, unknown>;
  const patch: Partial<RemoteAccessState> = {};
  for (const [k, v] of Object.entries(obj)) {
    if (!ALLOWED_PATCH_KEYS.has(k)) {
      return NextResponse.json({ ok: false, error: `Forbidden field: ${k}` }, { status: 400 });
    }
    switch (k) {
      case 'pinEnabled':
      case 'allowGainAdjustment':
      case 'allowMuteControl':
      case 'allowMasterTrim':
        if (typeof v !== 'boolean') {
          return NextResponse.json({ ok: false, error: `${k} must be boolean.` }, { status: 400 });
        }
        patch[k] = v;
        break;
      case 'pinCode':
        if (typeof v !== 'string' || !/^\d{4,8}$/.test(v)) {
          return NextResponse.json({ ok: false, error: 'pinCode must be 4-8 digits.' }, { status: 400 });
        }
        patch.pinCode = v;
        break;
      case 'lanHostOverride':
        if (typeof v !== 'string' || v.length > 128) {
          return NextResponse.json({ ok: false, error: 'Invalid lanHostOverride.' }, { status: 400 });
        }
        patch.lanHostOverride = v;
        break;
      default:
        break;
    }
  }
  state.remoteAccess = {
    ...state.remoteAccess,
    ...patch,
    sessionToken: state.remoteAccess.sessionToken,
  };
  // Permission changes must survive a crash immediately — never deduped/delayed.
  audioStore.saveStoreNow(state);
  await wsBroadcast({ type: 'remote:config', remoteAccess: state.remoteAccess });
  return NextResponse.json({ ok: true, remoteAccess: state.remoteAccess });
}
