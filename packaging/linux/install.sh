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
UDEV_DEST="/etc/udev/rules.d/60-suzu.rules"
SYSTEMD_DEST="/etc/systemd/system/suzu@.service"
OPENRC_DEST="/etc/init.d/suzu"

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

SUDO=""
if [ "$(id -u)" -ne 0 ]; then
  if command -v sudo >/dev/null 2>&1; then
    SUDO="sudo"
  else
    echo "error: run as root or install sudo" >&2
    exit 1
  fi
fi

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

if [ "$UNINSTALL" -eq 1 ]; then
  echo "==> Uninstalling Suzu..."
  if command -v systemctl >/dev/null 2>&1; then
    $SUDO systemctl disable --now "suzu@${TARGET_USER}.service" 2>/dev/null || true
    $SUDO rm -f "$SYSTEMD_DEST"
    $SUDO systemctl daemon-reload 2>/dev/null || true
  elif command -v rc-service >/dev/null 2>&1; then
    $SUDO rc-service suzu stop 2>/dev/null || true
    $SUDO rc-update del suzu default 2>/dev/null || true
    $SUDO rm -f "$OPENRC_DEST"
  fi
  $SUDO rm -f "$BIN_DEST" "$UDEV_DEST"
  if command -v udevadm >/dev/null 2>&1; then
    $SUDO udevadm control --reload-rules 2>/dev/null || true
  fi
  echo "==> Suzu removed."
  exit 0
fi

SCRIPT_DIR=""
if [ -f "$0" ]; then
  SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

# Locate or download release files
PKG_DIR=""
if [ -n "$BINARY" ]; then
  if [ ! -f "$BINARY" ]; then
    echo "error: binary not found at $BINARY" >&2
    exit 1
  fi
  PKG_DIR="$SCRIPT_DIR"
elif [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/suzu" ]; then
  BINARY="$SCRIPT_DIR/suzu"
  PKG_DIR="$SCRIPT_DIR"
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

  if command -v sha256sum >/dev/null 2>&1; then
    echo "==> Verifying SHA-256 checksum..."
    (cd "$TMP_DIR" && grep " ${ARCHIVE}\$" SHA256SUMS.txt | sha256sum -c -)
  fi

  tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$TMP_DIR"
  PKG_DIR="${TMP_DIR}/suzu-${TARGET}"
  BINARY="${PKG_DIR}/suzu"
fi

echo "==> Installing Suzu for user '${TARGET_USER}'..."

# Stop existing systemd service cleanly before replacing binary
if command -v systemctl >/dev/null 2>&1; then
  $SUDO systemctl stop "suzu@${TARGET_USER}.service" 2>/dev/null || true
elif command -v rc-service >/dev/null 2>&1; then
  $SUDO rc-service suzu stop 2>/dev/null || true
fi

# Create suzu-hw group and add user to serial groups
if command -v groupadd >/dev/null 2>&1; then
  $SUDO groupadd --system suzu-hw 2>/dev/null || true
elif command -v addgroup >/dev/null 2>&1; then
  $SUDO addgroup -S suzu-hw 2>/dev/null || true
fi

if command -v usermod >/dev/null 2>&1; then
  $SUDO usermod -aG suzu-hw "$TARGET_USER"
  if getent group dialout >/dev/null 2>&1; then $SUDO usermod -aG dialout "$TARGET_USER"; fi
  if getent group uucp >/dev/null 2>&1; then $SUDO usermod -aG uucp "$TARGET_USER"; fi
elif command -v addgroup >/dev/null 2>&1; then
  $SUDO addgroup "$TARGET_USER" suzu-hw 2>/dev/null || true
  if getent group dialout >/dev/null 2>&1; then $SUDO addgroup "$TARGET_USER" dialout 2>/dev/null || true; fi
fi

$SUDO install -m 0755 -o root -g root "$BINARY" "$BIN_DEST"
if command -v restorecon >/dev/null 2>&1; then
  $SUDO restorecon -v "$BIN_DEST" || true
fi

# Install udev rules (from package dir or embedded fallback)
if [ -n "$PKG_DIR" ] && [ -f "${PKG_DIR}/60-suzu.rules" ]; then
  $SUDO install -m 0644 -o root -g root "${PKG_DIR}/60-suzu.rules" "$UDEV_DEST"
else
  $SUDO tee "$UDEV_DEST" >/dev/null <<'EOF'
# Supported Suzu companion display serial/USB ports. Never grant world-write access.
SUBSYSTEM=="tty", ATTRS{idVendor}=="1a86", ATTRS{idProduct}=="7523", GROUP="suzu-hw", MODE="0660", TAG+="uaccess", ENV{ID_MM_DEVICE_IGNORE}="1"
SUBSYSTEM=="tty", ATTRS{idVendor}=="1a86", ATTRS{idProduct}=="55d4", GROUP="suzu-hw", MODE="0660", TAG+="uaccess", ENV{ID_MM_DEVICE_IGNORE}="1"
SUBSYSTEM=="tty", ATTRS{idVendor}=="10c4", ATTRS{idProduct}=="ea60", GROUP="suzu-hw", MODE="0660", TAG+="uaccess", ENV{ID_MM_DEVICE_IGNORE}="1"
SUBSYSTEM=="tty", ATTRS{idVendor}=="2e8a", GROUP="suzu-hw", MODE="0660", TAG+="uaccess", ENV{ID_MM_DEVICE_IGNORE}="1"
SUBSYSTEM=="tty", ATTRS{idVendor}=="239a", GROUP="suzu-hw", MODE="0660", TAG+="uaccess", ENV{ID_MM_DEVICE_IGNORE}="1"
EOF
fi

if command -v udevadm >/dev/null 2>&1; then
  $SUDO udevadm control --reload-rules 2>/dev/null || true
  $SUDO udevadm trigger --subsystem-match=tty 2>/dev/null || true
fi

if [ "$NO_SERVICE" -eq 0 ]; then
  if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
    if [ -n "$PKG_DIR" ] && [ -f "${PKG_DIR}/suzu@.service" ]; then
      $SUDO install -m 0644 -o root -g root "${PKG_DIR}/suzu@.service" "$SYSTEMD_DEST"
    else
      $SUDO tee "$SYSTEMD_DEST" >/dev/null <<'EOF'
[Unit]
Description=Suzu Presence Display Service (user %i)
Documentation=https://github.com/sylin-org/suzu
After=systemd-udevd.service local-fs.target

[Service]
Type=simple
User=%i
SupplementaryGroups=suzu-hw
ExecStart=/usr/local/bin/suzu serve --config /var/lib/suzu/%i/suzu.toml
Restart=on-failure
RestartSec=2s
TimeoutStopSec=10s
KillSignal=SIGINT
StandardInput=null
StateDirectory=suzu/%i
StateDirectoryMode=0750
UMask=0077

# Loopback-only HTTP, udev discovery, and supported serial ports.
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=full
ProtectHome=read-only
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictSUIDSGID=true
LockPersonality=true
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK

[Install]
WantedBy=multi-user.target
EOF
      $SUDO chmod 0644 "$SYSTEMD_DEST"
    fi
    $SUDO systemctl daemon-reload
    $SUDO systemctl enable --now "suzu@${TARGET_USER}.service"
    echo "==> Service active: $(systemctl is-active "suzu@${TARGET_USER}.service")"
  elif command -v rc-service >/dev/null 2>&1; then
    if [ -n "$PKG_DIR" ] && [ -f "${PKG_DIR}/openrc-suzu" ]; then
      sed "s/\${SUZU_USER:-suzu}/\${SUZU_USER:-${TARGET_USER}}/g" "${PKG_DIR}/openrc-suzu" | $SUDO tee "$OPENRC_DEST" >/dev/null
    else
      $SUDO tee "$OPENRC_DEST" >/dev/null <<EOF
#!/sbin/openrc-run

name="suzu"
description="Suzu Presence Display Service"
command="\${SUZU_BIN:-/usr/local/bin/suzu}"
command_args="serve --config \${SUZU_CONFIG:-/var/lib/suzu/suzu.toml}"
command_user="\${SUZU_USER:-${TARGET_USER}}:\${SUZU_GROUP:-suzu-hw}"
command_background="yes"
pidfile="/run/\${RC_SVCNAME}.pid"
stopsig="SIGINT"
retry="SIGINT/10/SIGTERM/5"
output_log="/var/log/suzu/serve.log"
error_log="/var/log/suzu/serve.err.log"
umask 0077

depend() {
	after localmount
	use udev-postmount udev-settle
}

start_pre() {
	checkpath --directory --owner "\${command_user}" --mode 0750 /var/log/suzu
	checkpath --directory --owner "\${command_user}" --mode 0750 /var/lib/suzu
}
EOF
    fi
    $SUDO chmod 0755 "$OPENRC_DEST"
    $SUDO rc-update add suzu default
    $SUDO rc-service suzu start
  else
    echo "==> No systemd/OpenRC detected; start manually with: suzu serve"
  fi
fi

echo "==> Installed: $("$BIN_DEST" --version)"
echo "    Run 'suzu doctor' to check health, 'suzu launch' for /app/, or 'suzu pulse' for the terminal monitor."
