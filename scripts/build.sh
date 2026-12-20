#!/usr/bin/env bash
# Build Suzu release binaries into dist/ and clean up Rust's target/ bloat.
#
# Examples:
#   ./scripts/build.sh                        # Build host Linux release & clean target/
#   ./scripts/build.sh --target fleet         # Build linux-x86_64 + linux-i686 (VAIO)
#   ./scripts/build.sh --target all           # Build linux-x86_64 + linux-i686 + linux-aarch64
#   ./scripts/build.sh --clean-only           # Reclaim target/ disk space
#   ./scripts/build.sh --clean-only --purge-caches
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PYTHON="$(command -v python3 || command -v python || true)"
if [[ -z "$PYTHON" ]]; then
  echo "error: python3 not found on PATH. Run ./scripts/setup-dev.sh first." >&2
  exit 1
fi

exec "$PYTHON" "$REPO_ROOT/tools/build_release.py" "$@"
