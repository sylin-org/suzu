#!/usr/bin/env bash
# Plan-by-default publisher for Suzu (GitHub Releases, crates.io, npm).
#
# Examples:
#   ./scripts/publish.sh prepare-npm
#   ./scripts/publish.sh crate                      # Dry-run crates.io package + verify
#   ./scripts/publish.sh crate --execute            # Publish to crates.io
#   ./scripts/publish.sh github                     # Print GitHub Release plan
#   ./scripts/publish.sh github --execute           # Create GitHub draft release
#   ./scripts/publish.sh npm                        # Print npm publish plan
#   ./scripts/publish.sh npm --execute --otp 123456
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PYTHON="$(command -v python3 || command -v python || true)"
if [[ -z "$PYTHON" ]]; then
  echo "error: python3 not found on PATH." >&2
  exit 1
fi

exec "$PYTHON" "$REPO_ROOT/tools/publish.py" "$@"
