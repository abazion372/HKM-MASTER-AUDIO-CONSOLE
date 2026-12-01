# Security Policy

## Supported Versions

| Version | Supported |
|---------|-----------|
| 2.0.x   | Yes (Active Native Broadcast Console — zero open HTTP/WS ports) |
| 1.4.x   | Security fixes only (Legacy Tauri/Next stack) |
| < 1.4   | No |

## Reporting a Vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Please report privately using one of:

- GitHub's private vulnerability reporting: **Security tab → Report a vulnerability** on this repository
- Email the maintainer via the address listed on the GitHub profile (`abazion372`)

Include in your report:

1. A description of the vulnerability and its impact
2. Steps or proof-of-concept to reproduce it
3. Affected version(s) (see the app version in the console or `package.json`)
4. Any suggested remediation

You should receive an acknowledgment within 72 hours. Please avoid public disclosure until a fix is released.

## Scope Notes

- **v2.0.x Native Console (`src-native`)**: Runs offline/local pure-Rust DSP and native GPU console with zero open HTTP/WebSocket ports.
- **v1.4.x Legacy Web/Tauri Companion**: Binds WebSocket to `127.0.0.1` by default (`HKM_WS_HOST`), verifies desktop identity via per-launch secret or session token, validates HTTP `Host`/`Origin` via middleware, uses strict per-role allowlists blocking remote protection edits, and enforces PIN rate-limiting with constant-time comparisons.
- Remote companion pairing uses short-lived tokens; token handling weaknesses are in scope.
- Dependency vulnerabilities (npm/Rust) are in scope and will be patched via dependency bumps.
