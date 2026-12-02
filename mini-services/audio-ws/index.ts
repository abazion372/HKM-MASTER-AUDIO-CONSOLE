/**
 * HKM Audio System — WebSocket mini-service (port 3030)
 *
 * Implements the FOH remote-companion realtime protocol:
 *   - Desktop consoles connect to  /ws?role=desktop
 *   - Mobile companions connect to /ws?role=mobile&token=<pairing token>
 *
 * Shared state lives in the same JSON store used by the Next.js API layer
 * (db/hkm-state.json), so both processes always operate on one source of truth.
 *
 * Internal endpoints (localhost-only, used by the Next.js server):
 *   POST /internal/broadcast            { payload }
 *   POST /internal/broadcast-client-list
 *   POST /internal/kick-mobile
 *   POST /internal/kick-client          { clientId }
 *   GET  /internal/clients
 */

import crypto from 'node:crypto';
import path from 'node:path';

const PORT = 3030;
const HOST = process.env.HKM_WS_HOST || '127.0.0.1';
const DESKTOP_SECRET = process.env.HKM_DESKTOP_SECRET || '';
const PROJECT_ROOT = path.resolve(import.meta.dir, '..', '..');
process.env.HKM_DATA_DIR ??= path.join(PROJECT_ROOT, 'db');

type ClientRole = 'desktop' | 'mobile';

interface ClientRecord {
  clientId: string;
  ws: import('bun').ServerWebSocket<WsSocketData>;
  role: ClientRole;
  deviceName: string;
  ip: string;
  connectedAt: string;
  lastSeenAt: string;
  pinVerified: boolean;
}

interface WsSocketData {
  role: ClientRole;
  token: string;
  deviceName: string;
  ip: string;
  clientId: string;
}

// Imported after HKM_DATA_DIR is set so the store resolves the shared file.
const { audioStore } = await import('../../src/lib/hkm-store.ts');

const clients = new Map<string, ClientRecord>();

function getPublicClientList() {
  return Array.from(clients.values())
    .filter((c) => c.role === 'mobile')
    .map(({ clientId, role, deviceName, ip, connectedAt, lastSeenAt }) => ({
      clientId,
      role,
      deviceName,
      ip,
      connectedAt,
      lastSeenAt,
    }));
}

function safeSend(ws: import('bun').ServerWebSocket<WsSocketData>, text: string): void {
  try {
    ws.send(text);
  } catch {
    // socket already closing
  }
}

function broadcast(payload: Record<string, unknown>, excludeClientId?: string): void {
  // `state:sync` mirrors a PUT /api/state/sync that originated from the
  // desktop console itself — desktop clients ignore it (their React state is
  // the freshest copy), so forwarding the full channels/dsp payload to them
  // is pure serialization + parse waste. Only mobile companions consume it.
  const desktopsIgnore = payload.type === 'state:sync';
  const serialized = JSON.stringify(payload);
  for (const [id, client] of clients.entries()) {
    if (excludeClientId && id === excludeClientId) continue;
    if (desktopsIgnore && client.role === 'desktop') continue;
    if (client.role === 'mobile' && !client.pinVerified) continue;
    safeSend(client.ws, serialized);
  }
}

function broadcastClientList(): void {
  const list = getPublicClientList();
  const msg = JSON.stringify({ type: 'remote:clients', clients: list });
  for (const client of clients.values()) {
    if (client.role === 'desktop') {
      safeSend(client.ws, msg);
    }
  }
}

interface PinAttemptRecord {
  failures: number;
  lockUntil: number;
}

const pinAttempts = new Map<string, PinAttemptRecord>();

function safeEqual(a: string, b: string): boolean {
  if (!a || !b) return false;
  const bufA = Buffer.from(a, 'utf8');
  const bufB = Buffer.from(b, 'utf8');
  if (bufA.length !== bufB.length) return false;
  return crypto.timingSafeEqual(bufA, bufB);
}

function isLoopbackAddress(addr: string | undefined | null): boolean {
  if (!addr) return false;
  const cleaned = addr.trim().toLowerCase();
  return (
    cleaned === '127.0.0.1' ||
    cleaned === '::1' ||
    cleaned === '::ffff:127.0.0.1' ||
    cleaned === 'localhost'
  );
}

function isLoopbackHostOrLan(host: string): boolean {
  const h = host.toLowerCase();
  if (h === 'localhost' || h === '127.0.0.1' || h === '::1' || h === '[::1]') return true;
  if (/^10\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(h)) return true;
  if (/^192\.168\.\d{1,3}\.\d{1,3}$/.test(h)) return true;
  const m172 = /^172\.(\d{1,2})\.\d{1,3}\.\d{1,3}$/.exec(h);
  if (m172) {
    const second = Number(m172[1]);
    return second >= 16 && second <= 31;
  }
  return false;
}

function isAllowedOrigin(origin: string | null, role: ClientRole): boolean {
  if (!origin) return true;
  try {
    const parsed = new URL(origin);
    if (role === 'desktop') {
      return isLoopbackAddress(parsed.hostname);
    }
    return isLoopbackHostOrLan(parsed.hostname);
  } catch {
    return false;
  }
}

function isLoopbackRequest(req: Request, srv: import('bun').Server<WsSocketData>): boolean {
  const peer = srv.requestIP(req)?.address;
  return isLoopbackAddress(peer);
}

function sanitizeFiniteNumber(val: unknown, min: number, max: number): number | undefined {
  if (typeof val !== 'number' || !Number.isFinite(val)) return undefined;
  return Math.min(max, Math.max(min, val));
}

function sanitizeChannelPatch(
  role: ClientRole,
  rawPatch: Record<string, unknown>,
  remoteAccess: { allowGainAdjustment: boolean; allowMuteControl: boolean }
): { patch: Record<string, unknown>; rejected: string[] } {
  const patch: Record<string, unknown> = {};
  const rejected: string[] = [];

  for (const [key, val] of Object.entries(rawPatch)) {
    if (role === 'mobile') {
      if (key === 'mute' || key === 'solo') {
        if (!remoteAccess.allowMuteControl || typeof val !== 'boolean') {
          rejected.push(key);
        } else {
          patch[key] = val;
        }
      } else if (key === 'faderDb') {
        const num = sanitizeFiniteNumber(val, -96, 12);
        if (!remoteAccess.allowGainAdjustment || num === undefined) {
          rejected.push(key);
        } else {
          patch[key] = num;
        }
      } else if (key === 'gainDb') {
        const num = sanitizeFiniteNumber(val, -24, 60);
        if (!remoteAccess.allowGainAdjustment || num === undefined) {
          rejected.push(key);
        } else {
          patch[key] = num;
        }
      } else {
        rejected.push(key);
      }
      continue;
    }

    // Strict desktop allowlist with type + finite numeric validation
    switch (key) {
      case 'mute':
      case 'solo':
      case 'padDb':
      case 'phantom48v':
      case 'polarityInverted':
      case 'compEnabled':
      case 'dynPreEq':
      case 'fxEnabled':
        if (typeof val === 'boolean') patch[key] = val;
        else rejected.push(key);
        break;
      case 'gainDb': {
        const n = sanitizeFiniteNumber(val, -24, 66);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'faderDb': {
        const n = sanitizeFiniteNumber(val, -96, 12);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'pan': {
        const n = sanitizeFiniteNumber(val, -100, 100);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'hpfHz': {
        const n = sanitizeFiniteNumber(val, 20, 1000);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'eqLowDb':
      case 'eqMidDb':
      case 'eqHighDb': {
        const n = sanitizeFiniteNumber(val, -18, 18);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'eqMidFreqHz': {
        const n = sanitizeFiniteNumber(val, 100, 10000);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'compThresholdDb': {
        const n = sanitizeFiniteNumber(val, -60, 0);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'compRatio': {
        const n = sanitizeFiniteNumber(val, 1, 20);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'name':
      case 'hardwareInputId':
        if (typeof val === 'string' && val.length <= 128) patch[key] = val;
        else rejected.push(key);
        break;
      case 'fxSlots':
        if (val && typeof val === 'object' && !Array.isArray(val)) patch[key] = val;
        else rejected.push(key);
        break;
      default:
        rejected.push(key);
        break;
    }
  }
  return { patch, rejected };
}

function sanitizeZonePatch(
  role: ClientRole,
  rawPatch: Record<string, unknown>,
  remoteAccess: { allowGainAdjustment: boolean; allowMuteControl: boolean; allowMasterTrim: boolean }
): { patch: Record<string, unknown>; rejected: string[] } {
  const patch: Record<string, unknown> = {};
  const rejected: string[] = [];

  for (const [key, val] of Object.entries(rawPatch)) {
    if (role === 'mobile') {
      // H-3 strict allowlist: protection/alignment settings (amp, limiter, crossover,
      // eqBands, delayMs, polarityInverted, outputJackId, fir, etc.) are NEVER remote-writable!
      if (key === 'mute') {
        if (!remoteAccess.allowMuteControl || typeof val !== 'boolean') {
          rejected.push(key);
        } else {
          patch.mute = val;
        }
      } else if (key === 'levelDb') {
        const num = sanitizeFiniteNumber(val, -48, 6);
        if (!remoteAccess.allowMasterTrim || !remoteAccess.allowGainAdjustment || num === undefined) {
          rejected.push(key);
        } else {
          patch.levelDb = num;
        }
      } else {
        rejected.push(key);
      }
      continue;
    }

    switch (key) {
      case 'mute':
      case 'polarityInverted':
      case 'eqEnabled':
      case 'matrixEnabled':
        if (typeof val === 'boolean') patch[key] = val;
        else rejected.push(key);
        break;
      case 'levelDb': {
        const n = sanitizeFiniteNumber(val, -48, 12);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'delayMs': {
        const n = sanitizeFiniteNumber(val, 0, 2000);
        if (n !== undefined) patch[key] = n;
        else rejected.push(key);
        break;
      }
      case 'name':
      case 'role':
      case 'hardwareOutputId':
      case 'outputJackId':
        if (typeof val === 'string' || val === null) patch[key] = val;
        else rejected.push(key);
        break;
      case 'amp':
      case 'crossover':
      case 'activeCrossover':
      case 'fir':
        if (val && typeof val === 'object' && !Array.isArray(val)) patch[key] = val;
        else rejected.push(key);
        break;
      case 'eqBands':
      case 'phaseAllpass':
      case 'matrixSendsDb':
        if (Array.isArray(val)) patch[key] = val;
        else rejected.push(key);
        break;
      default:
        rejected.push(key);
        break;
    }
  }
  return { patch, rejected };
}

function recordSecurityAudit(actor: string, action: string, detail: string): void {
  try {
    const fresh = audioStore.ensureStore();
    fresh.auditEvents = [
      {
        id: `evt-sec-${Date.now()}`,
        timestamp: new Date().toISOString(),
        actor,
        action,
        detail,
        authority: 'system',
      },
      ...fresh.auditEvents,
    ].slice(0, 100);
    audioStore.saveStoreNow(fresh);
  } catch {
    // avoid crashing socket handler on audit append
  }
}

let clientIdCounter = 0;

// Dead-socket reaper: browsers killed without a close frame (crash, sleep,
// Wi-Fi drop) leave entries in the clients map forever. Every client sends an
// app-level ping every 20 s; anything silent for > 90 s is closed and dropped
// so the desktop client list never fills with ghosts.
const REAP_INTERVAL_MS = 30_000;
const CLIENT_STALE_MS = 90_000;

setInterval(() => {
  const now = Date.now();
  for (const [id, client] of clients.entries()) {
    const lastSeen = Date.parse(client.lastSeenAt);
    if (Number.isFinite(lastSeen) && now - lastSeen > CLIENT_STALE_MS) {
      try {
        client.ws.close(4004, 'Stale link reaped by relay keepalive');
      } catch {
        // already closed
      }
      clients.delete(id);
      if (client.role === 'mobile') {
        broadcastClientList();
      }
    }
  }
}, REAP_INTERVAL_MS);

const server = Bun.serve<WsSocketData>({
  port: PORT,
  hostname: HOST,
  async fetch(req, srv) {
    const url = new URL(req.url);
    const peerIp = srv.requestIP(req)?.address || 'unknown';

    if (url.pathname === '/ws') {
      const requestedRole = url.searchParams.get('role') === 'mobile' ? 'mobile' : 'desktop';
      const token =
        req.headers.get('x-hkm-session-token') || url.searchParams.get('token') || '';
      const origin = req.headers.get('origin');

      if (!isAllowedOrigin(origin, requestedRole)) {
        return new Response('Forbidden WebSocket origin', { status: 403 });
      }

      // H-2 / N-3: Never grant desktop authority from query string or HTTP Origin header.
      // Desktop role requires real loopback socket AND secret / sessionToken authentication.
      let verifiedRole: ClientRole = 'mobile';
      if (requestedRole === 'desktop') {
        if (!isLoopbackAddress(peerIp)) {
          return new Response('Desktop console connections must originate from loopback', {
            status: 403,
          });
        }
        const providedSecret = req.headers.get('x-hkm-desktop-secret') || '';
        const sessionToken = audioStore.ensureStore().remoteAccess.sessionToken;
        const secretOk = DESKTOP_SECRET
          ? safeEqual(providedSecret, DESKTOP_SECRET)
          : safeEqual(token, sessionToken);
        if (!secretOk) {
          return new Response('Desktop authentication required', { status: 401 });
        }
        verifiedRole = 'desktop';
      }

      const deviceName =
        url.searchParams.get('device') ||
        (verifiedRole === 'mobile' ? 'FOH Mobile Companion' : 'FOH Desktop Console');

      const clientId = `cli-${Date.now().toString(36)}-${(clientIdCounter++).toString(36)}`;
      const upgraded = srv.upgrade(req, {
        data: { role: verifiedRole, token, deviceName, ip: peerIp, clientId },
      });
      if (upgraded) return undefined;
      return new Response('WebSocket upgrade failed', { status: 400 });
    }

    if (url.pathname.startsWith('/internal/')) {
      if (!isLoopbackRequest(req, srv)) {
        return Response.json({ ok: false, error: 'Internal endpoints are local-only.' }, { status: 403 });
      }
      if (DESKTOP_SECRET) {
        const hdr = req.headers.get('x-hkm-desktop-secret') || '';
        if (!safeEqual(hdr, DESKTOP_SECRET)) {
          return Response.json({ ok: false, error: 'Invalid internal secret.' }, { status: 401 });
        }
      } else {
        const hdrTok = req.headers.get('x-hkm-session-token') || '';
        const sessionToken = audioStore.ensureStore().remoteAccess.sessionToken;
        if (!safeEqual(hdrTok, sessionToken)) {
          return Response.json({ ok: false, error: 'Internal authentication required.' }, { status: 401 });
        }
      }

      const action = url.pathname.replace('/internal/', '');

      if (req.method === 'GET' && action === 'clients') {
        return Response.json({ clients: getPublicClientList() });
      }

      if (req.method === 'GET' && action === 'stats') {
        let desktop = 0;
        let mobile = 0;
        for (const client of clients.values()) {
          if (client.role === 'desktop') desktop += 1;
          else mobile += 1;
        }
        return Response.json({ total: clients.size, desktop, mobile });
      }

      if (req.method !== 'POST') {
        return Response.json({ ok: false, error: 'Method not allowed' }, { status: 405 });
      }

      // NOTE: must be awaited — this handler previously read `body.payload` off
      // an un-awaited Promise, silently no-op-ing every /internal/broadcast
      // and /internal/kick-client call (desktop → mobile state:sync relays never
      // fired). Awaited here so the Next.js relay path actually delivers.
      const body = (await req.json().catch(() => ({}))) as Record<string, unknown>;

      switch (action) {
        case 'broadcast': {
          const payload = body.payload;
          if (payload && typeof payload === 'object') {
            broadcast(payload as Record<string, unknown>);
          }
          return Response.json({ ok: true, recipients: clients.size });
        }
        case 'broadcast-client-list': {
          broadcastClientList();
          return Response.json({ ok: true, recipients: clients.size });
        }
        case 'kick-mobile': {
          for (const [id, client] of clients.entries()) {
            if (client.role === 'mobile') {
              try {
                client.ws.close(4002, 'Pairing token rotated by FOH engineer');
              } catch {
                // already closed
              }
              clients.delete(id);
            }
          }
          return Response.json({ ok: true });
        }
        case 'kick-client': {
          const clientId = String(body.clientId ?? '');
          const target = clients.get(clientId);
          if (target) {
            try {
              target.ws.close(4003, 'Session revoked by FOH console');
            } catch {
              // already closed
            }
            clients.delete(clientId);
            broadcastClientList();
          }
          return Response.json({ ok: true, clients: getPublicClientList() });
        }
        default:
          return Response.json({ ok: false, error: 'Unknown internal action.' }, { status: 404 });
      }
    }

    return new Response('HKM Audio WebSocket service. Connect via /ws', {
      status: 200,
      headers: { 'Content-Type': 'text/plain' },
    });
  },

  websocket: {
    open(ws) {
      const data = ws.data;
      const state = audioStore.ensureStore();
      const nowIso = new Date().toISOString();

      if (data.role === 'mobile' && !safeEqual(data.token, state.remoteAccess.sessionToken)) {
        safeSend(ws, JSON.stringify({ type: 'auth:error', error: 'Invalid or expired pairing token.' }));
        try {
          ws.close(4001, 'Invalid pairing token');
        } catch {
          // ignore
        }
        return;
      }

      const record: ClientRecord = {
        clientId: data.clientId,
        ws,
        role: data.role,
        deviceName: data.deviceName,
        ip: data.ip,
        connectedAt: nowIso,
        lastSeenAt: nowIso,
        pinVerified: data.role === 'desktop' || !state.remoteAccess.pinEnabled,
      };
      clients.set(data.clientId, record);

      if (record.pinVerified) {
        if (data.role === 'desktop') {
          // Desktop consoles only read remoteAccess from state:full (channel
          // state lives in their own React store). Sending the whole ~250KB
          // state on every (re)connect is wasted serialization + JSON.parse.
          safeSend(
            ws,
            JSON.stringify({
              type: 'state:full',
              state: { remoteAccess: state.remoteAccess },
              clientId: data.clientId,
            })
          );
        } else {
          safeSend(
            ws,
            JSON.stringify({
              type: 'state:full',
              state,
              clientId: data.clientId,
            })
          );
        }
      } else {
        safeSend(ws, JSON.stringify({ type: 'auth:pin-required', clientId: data.clientId }));
      }

      if (data.role === 'mobile') {
        const fresh = audioStore.ensureStore();
        fresh.auditEvents = [
          {
            id: `evt-${Date.now()}`,
            timestamp: nowIso,
            actor: data.deviceName,
            action: 'Mobile Companion Linked',
            detail: `Remote FOH companion connected from ${data.ip}`,
            authority: 'system',
          },
          ...fresh.auditEvents,
        ].slice(0, 100);
        audioStore.saveStore(fresh);
        broadcastClientList();
      }
    },

    message(ws, message) {
      const record = clients.get(ws.data.clientId);
      if (!record) return;

      let msg: Record<string, unknown>;
      try {
        msg = JSON.parse(String(message)) as Record<string, unknown>;
      } catch {
        return;
      }

      record.lastSeenAt = new Date().toISOString();

      // App-level keepalive — answered before the auth gate so sockets stay
      // fresh during PIN entry and otherwise-idle 24/7 sessions.
      if (msg.type === 'ping') {
        safeSend(ws, JSON.stringify({ type: 'pong', ts: Date.now() }));
        return;
      }

      if (msg.type === 'telemetry:frame' && record.role === 'desktop') {
        // Hot path (5Hz, never touches the JSON store): handled BEFORE the
        // ensureStore() disk touch so a running console performs zero
        // fs.statSync/reads per telemetry frame.
        //
        // With no verified mobile companion attached there is nothing to
        // forward — skip the JSON.stringify entirely. This keeps a 24/7
        // console-with-engine-running at zero serialization cost when no
        // companion is viewing.
        let hasVerifiedMobile = false;
        for (const client of clients.values()) {
          if (client.role === 'mobile' && client.pinVerified) {
            hasVerifiedMobile = true;
            break;
          }
        }
        if (hasVerifiedMobile) {
          const serialized = JSON.stringify({
            type: 'telemetry:frame',
            telemetry: msg.telemetry,
          });
          for (const client of clients.values()) {
            if (client.role === 'mobile' && client.pinVerified) {
              safeSend(client.ws, serialized);
            }
          }
        }
        return;
      }

      const current = audioStore.ensureStore();

      if (msg.type === 'auth:verify-pin') {
        const now = Date.now();
        const attempt = pinAttempts.get(record.ip) ?? { failures: 0, lockUntil: 0 };
        if (attempt.lockUntil > now) {
          const waitSec = Math.ceil((attempt.lockUntil - now) / 1000);
          safeSend(
            ws,
            JSON.stringify({
              type: 'auth:error',
              error: `Too many failed PIN attempts. Locked out for ${waitSec}s.`,
              lockedSeconds: waitSec,
            })
          );
          return;
        }

        const candidatePin = String(msg.pin ?? '');
        if (safeEqual(candidatePin, current.remoteAccess.pinCode)) {
          pinAttempts.delete(record.ip);
          record.pinVerified = true;
          safeSend(ws, JSON.stringify({ type: 'auth:ok' }));
          safeSend(
            ws,
            JSON.stringify({ type: 'state:full', state: audioStore.ensureStore(), clientId: record.clientId })
          );
          broadcastClientList();
        } else {
          const nextFailures = attempt.failures + 1;
          let lockUntil = 0;
          if (nextFailures >= 5) {
            const backoffMs = Math.min(15 * 60_000, 30_000 * 2 ** (nextFailures - 5));
            lockUntil = now + backoffMs;
          }
          pinAttempts.set(record.ip, { failures: nextFailures, lockUntil });
          recordSecurityAudit(
            record.deviceName,
            'PIN Verification Failed',
            `Failed attempt #${nextFailures} from ${record.ip}${lockUntil > now ? ' (rate-limited lockout triggered)' : ''}`
          );
          safeSend(ws, JSON.stringify({ type: 'auth:error', error: 'Incorrect PIN code.' }));
        }
        return;
      }

      if (!record.pinVerified) {
        safeSend(ws, JSON.stringify({ type: 'auth:pin-required' }));
        return;
      }

      if (msg.type === 'channel:patch') {
        const channelId = String(msg.channelId ?? '');
        const rawPatch = (msg.patch && typeof msg.patch === 'object' && !Array.isArray(msg.patch)
          ? msg.patch
          : {}) as Record<string, unknown>;
        if (!channelId) return;

        const { patch: sanitizedPatch, rejected } = sanitizeChannelPatch(
          record.role,
          rawPatch,
          current.remoteAccess
        );
        if (rejected.length > 0) {
          recordSecurityAudit(
            record.deviceName,
            'Rejected Channel Patch Field(s)',
            `Blocked ${rejected.join(', ')} on ${channelId} (${record.role})`
          );
          safeSend(
            ws,
            JSON.stringify({
              type: 'error',
              error: `Forbidden channel field(s): ${rejected.join(', ')}`,
            })
          );
        }
        if (Object.keys(sanitizedPatch).length === 0) return;

        audioStore.patchChannel(channelId, sanitizedPatch);
        broadcast(
          {
            type: 'channel:patch',
            channelId,
            patch: sanitizedPatch,
            sourceRole: record.role,
          },
          record.clientId
        );
        return;
      }

      if (msg.type === 'zone:patch') {
        const zoneId = String(msg.zoneId ?? '');
        const rawZonePatch = (msg.patch && typeof msg.patch === 'object' && !Array.isArray(msg.patch)
          ? msg.patch
          : {}) as Record<string, unknown>;
        if (!zoneId) return;

        const { patch: sanitizedZonePatch, rejected } = sanitizeZonePatch(
          record.role,
          rawZonePatch,
          current.remoteAccess
        );
        if (rejected.length > 0) {
          recordSecurityAudit(
            record.deviceName,
            'Rejected Zone Protection/Disallowed Field(s)',
            `Blocked ${rejected.join(', ')} on ${zoneId} (${record.role})`
          );
          safeSend(
            ws,
            JSON.stringify({
              type: 'error',
              error: `Forbidden zone field(s): ${rejected.join(', ')}`,
            })
          );
          if (record.role === 'mobile') {
            return;
          }
        }
        if (Object.keys(sanitizedZonePatch).length === 0) return;

        const zoneExists = current.zones.some((z) => z.id === zoneId);
        if (!zoneExists) return;

        current.zones = current.zones.map((z) =>
          z.id === zoneId ? { ...z, ...sanitizedZonePatch } : z
        );
        audioStore.saveStore(current);

        broadcast(
          {
            type: 'zone:patch',
            zoneId,
            patch: sanitizedZonePatch,
            sourceRole: record.role,
          },
          record.clientId
        );
        return;
      }

      if (msg.type === 'master:patch') {
        if (record.role === 'mobile' && !current.remoteAccess.allowMasterTrim) {
          return;
        }
        const rejected: string[] = [];
        for (const k of Object.keys(msg)) {
          if (k === 'type' || k === 'inputTrimDb') continue;
          if (k === 'emergencyMuted' && record.role === 'desktop') continue;
          rejected.push(k);
        }
        if (record.role === 'mobile' && rejected.length > 0) {
          recordSecurityAudit(
            record.deviceName,
            'Rejected Master Patch Field(s)',
            `Blocked ${rejected.join(', ')} from mobile`
          );
          safeSend(
            ws,
            JSON.stringify({
              type: 'error',
              error: `Forbidden master field(s): ${rejected.join(', ')}`,
            })
          );
          return;
        }
        const trim = sanitizeFiniteNumber(msg.inputTrimDb, -24, 6);
        const emerg =
          record.role === 'desktop' && typeof msg.emergencyMuted === 'boolean'
            ? msg.emergencyMuted
            : undefined;
        if (trim === undefined && emerg === undefined) return;
        const updatedMaster = audioStore.patchMaster({
          inputTrimDb: trim,
          emergencyMuted: emerg,
        });
        broadcast(
          {
            type: 'master:patch',
            inputTrimDb: (updatedMaster.dsp as { inputTrimDb?: number }).inputTrimDb,
            emergencyMuted: updatedMaster.emergencyMuted,
            sourceRole: record.role,
          },
          record.clientId
        );
        return;
      }
    },

    close(ws) {
      const record = clients.get(ws.data.clientId);
      if (!record) return;
      clients.delete(record.clientId);
      if (record.role === 'mobile') {
        broadcastClientList();
      }
    },
  },
});

console.log(`[hkm-audio-ws] WebSocket service listening on ws://${HOST}:${server.port}/ws`);
console.log(`[hkm-audio-ws] Shared state file: ${path.join(process.env.HKM_DATA_DIR ?? '', 'hkm-state.json')}`);
