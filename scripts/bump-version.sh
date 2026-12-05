#!/usr/bin/env bash
# HKM Audio System — Pure-Rust Version Bump (v2.3.0+)
#
# The JavaScript version manager (scripts/bump-version.mjs) was removed with
# the Next.js/Tauri web stack. This is the pure-shell replacement; it
# synchronizes the release version across the canonical Rust manifests:
#   1. src-native/Cargo.toml   (console + engine crate)
#   2. src-native/Cargo.lock   (hkm-console-v2 entry)
#   3. src-obs-plugin/Cargo.toml
#   4. src-obs-plugin/Cargo.lock (hkm-audio-source entry)
#   5. src-native/installer/hkm-v2-setup.nsi (default APP_VERSION)
#
# Usage:
#   scripts/bump-version.sh <x.y.z>       e.g. scripts/bump-version.sh 2.3.1
#   scripts/bump-version.sh patch|minor|major
set -euo pipefail
cd "$(dirname "$0")/.."

CURRENT=$(grep -m1 '^version = "' src-native/Cargo.toml | sed 's/version = "//;s/"//')
if [[ -z "$CURRENT" ]]; then echo "Cannot read current version from src-native/Cargo.toml" >&2; exit 1; fi

ARG="${1:-}"
if [[ -z "$ARG" ]]; then echo "Usage: $0 <x.y.z|patch|minor|major>  (current: $CURRENT)" >&2; exit 1; fi
if ! [[ "$CURRENT" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+) ]]; then
  echo "Current version '$CURRENT' is not valid semver." >&2; exit 1
fi
MAJOR="${BASH_REMATCH[1]}"; MINOR="${BASH_REMATCH[2]}"; PATCH="${BASH_REMATCH[3]}"

case "$ARG" in
  patch) VER="$MAJOR.$MINOR.$((PATCH + 1))" ;;
  minor) VER="$MAJOR.$((MINOR + 1)).0" ;;
  major) VER="$((MAJOR + 1)).0.0" ;;
  v[0-9]*.[0-9]*.[0-9]*) VER="${ARG#v}" ;;
  [0-9]*.[0-9]*.[0-9]*) VER="$ARG" ;;
  *) echo "Invalid version '$ARG'. Expected x.y.z or patch|minor|major." >&2; exit 1 ;;
esac

echo "Bumping $CURRENT -> $VER"

# 1. Console crate + engine (Cargo.toml + Cargo.lock entry)
sed -i.bak "s/^version = \"$CURRENT\"/version = \"$VER\"/" src-native/Cargo.toml && rm -f src-native/Cargo.toml.bak
python3 - "$VER" <<'EOF'
import sys, pathlib
ver = sys.argv[1]
p = pathlib.Path("src-native/Cargo.lock")
s = p.read_text()
old = 'name = "hkm-console-v2"'
i = s.find(old)
assert i != -1, "hkm-console-v2 entry not found in src-native/Cargo.lock"
nl = s.find("\n", i)
nxt = s.find("version = \"", nl)
end = s.find("\n", nxt)
s = s[:nxt] + f'version = "{ver}"' + s[end:]
p.write_text(s)
EOF

# 2. OBS plugin crate
sed -i.bak "s/^version = \"$CURRENT\"/version = \"$VER\"/" src-obs-plugin/Cargo.toml && rm -f src-obs-plugin/Cargo.toml.bak
python3 - "$VER" <<'EOF'
import sys, pathlib
ver = sys.argv[1]
p = pathlib.Path("src-obs-plugin/Cargo.lock")
s = p.read_text()
for pkg in ('name = "hkm-audio-source"', 'name = "hkm-obs-plugin"'):
    i = s.find(pkg)
    if i == -1:
        continue
    nl = s.find("\n", i)
    nxt = s.find("version = \"", nl)
    end = s.find("\n", nxt)
    s = s[:nxt] + f'version = "{ver}"' + s[end:]
    break
else:
    raise SystemExit("OBS plugin entry not found in src-obs-plugin/Cargo.lock")
p.write_text(s)
EOF

# 3. NSIS installer default
sed -i.bak "s/!define APP_VERSION \"$CURRENT\"/!define APP_VERSION \"$VER\"/" src-native/installer/hkm-v2-setup.nsi && rm -f src-native/installer/hkm-v2-setup.nsi.bak

echo "Done. Review with: git diff --stat"
