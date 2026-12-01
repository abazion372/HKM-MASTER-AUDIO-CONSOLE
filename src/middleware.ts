import { NextRequest, NextResponse } from 'next/server';

const MUTATING_METHODS = new Set(['POST', 'PUT', 'PATCH', 'DELETE']);

function stripPort(hostHeader: string): string {
  const trimmed = hostHeader.trim().toLowerCase();
  if (trimmed.startsWith('[')) {
    const end = trimmed.indexOf(']');
    return end >= 0 ? trimmed.slice(0, end + 1) : trimmed;
  }
  const idx = trimmed.indexOf(':');
  return idx >= 0 ? trimmed.slice(0, idx) : trimmed;
}

function isAllowedHostOrLan(hostname: string): boolean {
  const h = hostname.toLowerCase();
  if (h === 'localhost' || h === '127.0.0.1' || h === '::1' || h === '[::1]') {
    return true;
  }
  if (/^10\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(h)) return true;
  if (/^192\.168\.\d{1,3}\.\d{1,3}$/.test(h)) return true;
  const m172 = /^172\.(\d{1,2})\.\d{1,3}\.\d{1,3}$/.exec(h);
  if (m172) {
    const second = Number(m172[1]);
    return second >= 16 && second <= 31;
  }
  return false;
}

/**
 * M-3 Defense-in-depth for the local/LAN HTTP API:
 * - Rejects arbitrary Host headers (prevents DNS-rebinding attacks against localhost).
 * - Validates Origin headers on mutating requests (prevents cross-site request forgery).
 */
export function middleware(req: NextRequest) {
  const hostHeader = req.headers.get('host');
  if (!hostHeader) {
    return NextResponse.json({ ok: false, error: 'Missing Host header.' }, { status: 403 });
  }
  const hostName = stripPort(hostHeader);
  if (!isAllowedHostOrLan(hostName)) {
    return NextResponse.json({ ok: false, error: 'Forbidden Host header.' }, { status: 403 });
  }

  if (MUTATING_METHODS.has(req.method.toUpperCase())) {
    const origin = req.headers.get('origin');
    if (origin) {
      try {
        const originHost = new URL(origin).hostname.toLowerCase();
        const originLoopback =
          originHost === 'localhost' || originHost === '127.0.0.1' || originHost === '::1';
        const hostLoopback =
          hostName === 'localhost' || hostName === '127.0.0.1' || hostName === '[::1]';
        const sameHost = originHost === hostName || (originLoopback && hostLoopback);
        if (!sameHost) {
          return NextResponse.json({ ok: false, error: 'Cross-origin mutation rejected.' }, { status: 403 });
        }
      } catch {
        return NextResponse.json({ ok: false, error: 'Malformed Origin header.' }, { status: 403 });
      }
    }
  }

  return NextResponse.next();
}

export const config = {
  matcher: ['/api/:path*'],
};
