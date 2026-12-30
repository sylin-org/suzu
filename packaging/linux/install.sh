#!/usr/bin/env sh
# Install or uninstall Suzu on Linux (x86_64, i686, aarch64; systemd or OpenRC).
#
# Usage:
#   # From a downloaded release archive (auto-detects local ./suzu):
#   ./install.sh
#
#   # Direct from GitHub Releases:
#   curl -fsSL https://raw.githubusercontent.com/sylin-org/suzu/main/packaging/linux/install.sh | sh
#
#   # Options:
#   ./install.sh [--binary PATH] [--user USER] [--version TAG] [--no-service] [--uninstall]
set -eu

REPO="sylin-org/suzu"
BIN_DEST="/usr/local/bin/suzu"
if [ -r /etc/os-release ] && ( . /etc/os-release && [ "${ID:-}" = steamos ] ); then
  BIN_DEST="/opt/suzu/bin/suzu"
fi
BINARY=""
TARGET_USER="${SUDO_USER:-$(id -un)}"
VERSION="latest"
NO_SERVICE=0
UNINSTALL=0

while [ "$#" -gt 0 ]; do
  case "$1" in
    --binary)     BINARY="$2"; shift 2 ;;
    --user)       TARGET_USER="$2"; shift 2 ;;
    --version)    VERSION="$2"; shift 2 ;;
    --no-service) NO_SERVICE=1; shift ;;
    --uninstall)  UNINSTALL=1; shift ;;
    -h|--help)
      sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

detect_target() {
  case "$(uname -m)" in
    x86_64|amd64)  echo "linux-x86_64" ;;
    i386|i686|x86) echo "linux-i686" ;;
    aarch64|arm64) echo "linux-aarch64" ;;
    *)
      echo "error: unsupported architecture $(uname -m)" >&2
      exit 1
      ;;
  esac
}

if [ "$UNINSTALL" -eq 1 ] && [ -z "$BINARY" ]; then
  if [ ! -x "$BIN_DEST" ]; then
    if [ ! -e "$BIN_DEST" ] && [ ! -L "$BIN_DEST" ] &&
       [ ! -e /etc/systemd/system/suzu@.service ] && [ ! -e /etc/init.d/suzu ] &&
       [ ! -e /etc/sv/suzu/run ] && [ ! -L /var/service/suzu ] &&
       [ ! -e /etc/udev/rules.d/60-suzu.rules ]; then
      echo "Suzu is already absent."
      exit 0
    fi
    echo "Suzu executable absent. To remove residual service files, pass --binary PATH." >&2
    exit 1
  fi
  BINARY="$BIN_DEST"
fi

SCRIPT_DIR=""
if [ -f "$0" ]; then
  SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

# Locate or download release files
if [ -n "$BINARY" ]; then
  if [ ! -f "$BINARY" ]; then
    echo "error: binary not found at $BINARY" >&2
    exit 1
  fi
elif [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/suzu" ]; then
  BINARY="$SCRIPT_DIR/suzu"
else
  TARGET="$(detect_target)"
  ARCHIVE="suzu-${TARGET}.tar.gz"
  if [ "$VERSION" = "latest" ]; then
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
  else
    BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
  fi
  echo "==> Downloading ${ARCHIVE} (${VERSION})..."
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
    curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "${TMP_DIR}/${ARCHIVE}" "${BASE_URL}/${ARCHIVE}"
    wget -qO "${TMP_DIR}/SHA256SUMS.txt" "${BASE_URL}/SHA256SUMS.txt"
  else
    echo "error: curl or wget is required to download Suzu" >&2
    exit 1
  fi

  if ! command -v sha256sum >/dev/null 2>&1; then
    echo "error: sha256sum is required for downloaded releases" >&2
    exit 1
  fi
  expected=$(awk -v name="$ARCHIVE" '$2==name {print $1}' "$TMP_DIR/SHA256SUMS.txt")
  [ "${#expected}" -eq 64 ] || { echo "missing or ambiguous release checksum" >&2; exit 1; }
  (cd "$TMP_DIR" && printf '%s  %s\n' "$expected" "$ARCHIVE" | sha256sum -c -)

  tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$TMP_DIR"
  PKG_DIR="${TMP_DIR}/suzu-${TARGET}"
  BINARY="${PKG_DIR}/suzu"
fi

# Keep selection, config migration, privilege changes, stop and verification
# in the native installer. Run as the invoking user so XDG policy survives.
set -- install --yes --user "$TARGET_USER"
if [ "$NO_SERVICE" -eq 1 ]; then set -- "$@" --no-service; fi
if [ "$UNINSTALL" -eq 1 ]; then set -- "$@" --uninstall; fi
case "$BINARY" in */*) ;; *) BINARY="./$BINARY" ;; esac
"$BINARY" "$@"
