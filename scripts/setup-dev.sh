#!/usr/bin/env bash
# Set up a Linux development environment for building Suzu.
#
# Usage:
#   ./scripts/setup-dev.sh [--with-firmware] [--with-i686] [--check]
set -euo pipefail

WITH_FIRMWARE=0
WITH_I686=0
CHECK_ONLY=0

for arg in "$@"; do
  case "$arg" in
    --with-firmware) WITH_FIRMWARE=1 ;;
    --with-i686)     WITH_I686=1 ;;
    --check)         CHECK_ONLY=1 ;;
    -h|--help)
      sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

status() { printf "  %-22s [%s] %s\n" "$1" "$2" "${3:-}"; }

echo "==> Suzu Linux dev setup"

install_os_deps() {
  if command -v apt-get >/dev/null 2>&1; then
    local pkgs=(pkg-config libudev-dev build-essential curl python3)
    if [[ "$WITH_I686" -eq 1 ]]; then
      sudo dpkg --add-architecture i386
      pkgs+=(gcc-multilib libc6-dev:i386 libudev-dev:i386)
    fi
    sudo apt-get update
    sudo apt-get install -y --no-install-recommends "${pkgs[@]}"
  elif command -v pacman >/dev/null 2>&1; then
    sudo pacman -S --needed --noconfirm base-devel pkgconf systemd-libs curl python
  elif command -v dnf >/dev/null 2>&1; then
    sudo dnf install -y gcc gcc-c++ pkgconf-pkg-config systemd-devel curl python3
  elif command -v apk >/dev/null 2>&1; then
    sudo apk add --no-cache build-base pkgconf eudev-dev curl python3
  else
    echo "  WARN: Unrecognized package manager — ensure pkg-config, libudev-dev, g++, and python3 are installed." >&2
  fi
}

# 1. OS native build & serial dependencies
if [[ "$CHECK_ONLY" -eq 0 ]]; then
  echo "  Installing OS build dependencies (libudev, pkg-config, g++, python3)..."
  install_os_deps
fi

if pkg-config --exists libudev 2>/dev/null; then
  status "libudev (pkg-config)" "OK" "$(pkg-config --modversion libudev)"
else
  status "libudev (pkg-config)" "MISSING" "Install libudev-dev / systemd-libs"
fi

if command -v g++ >/dev/null 2>&1; then
  status "C++ compiler" "OK" "$(g++ --version | head -n1)"
else
  status "C++ compiler" "MISSING" "Install g++ / build-essential"
fi

# 2. Rust toolchain
export PATH="$HOME/.cargo/bin:$PATH"
if ! command -v rustup >/dev/null 2>&1; then
  if [[ "$CHECK_ONLY" -eq 1 ]]; then
    status "Rust (rustup)" "MISSING" "Install from https://rustup.rs/"
  else
    echo "  Installing Rust via rustup..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    export PATH="$HOME/.cargo/bin:$PATH"
  fi
fi

if command -v rustc >/dev/null 2>&1; then
  status "Rust" "OK" "$(rustc --version)"
  if [[ "$CHECK_ONLY" -eq 0 ]]; then
    rustup component add rustfmt clippy >/dev/null
    if [[ "$WITH_I686" -eq 1 ]]; then
      rustup target add i686-unknown-linux-gnu >/dev/null
    fi
  fi
  status "rustfmt / clippy" "OK" "installed"
fi

# 3. Docker (for cross-target release builds)
if command -v docker >/dev/null 2>&1; then
  status "Docker" "OK" "$(docker --version)"
else
  status "Docker" "OPTIONAL" "Install Docker to cross-build Debian 12 x86_64 / i686 / aarch64 releases"
fi

# 4. PlatformIO (optional firmware rebuilding)
if [[ "$WITH_FIRMWARE" -eq 1 ]]; then
  export PATH="$HOME/.local/bin:$PATH"
  if ! command -v pio >/dev/null 2>&1 && [[ "$CHECK_ONLY" -eq 0 ]]; then
    if command -v uv >/dev/null 2>&1; then
      uv tool install --python 3.12 platformio
    elif command -v pipx >/dev/null 2>&1; then
      pipx install platformio
    else
      python3 -m pip install --user platformio
    fi
  fi
  if command -v pio >/dev/null 2>&1; then
    status "PlatformIO" "OK" "$(pio --version)"
  else
    status "PlatformIO" "MISSING" "Install via: uv tool install --python 3.12 platformio"
  fi
else
  status "PlatformIO" "SKIP" "Prebuilt firmware/dist/* images are committed; pass --with-firmware to install"
fi

echo ""
echo "Next steps:"
echo "  Build current OS release:  ./scripts/build.sh"
echo "  Build all targets:         ./scripts/build.sh --target all"
echo "  Run local daemon:          cargo run -- serve"
