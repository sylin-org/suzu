#!/usr/bin/env python3
"""Reproducible firmware builder for supported Suzu boards."""

from __future__ import annotations

import argparse
import hashlib
import shutil
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
FIRMWARE_DIR = REPO_ROOT / "firmware"
PIO_BUILD_DIR = FIRMWARE_DIR / ".pio" / "build"
DEVICES_DIR = REPO_ROOT / "devices"

BOARDS = ("esp8266-oled", "rp2040-matrix", "esp32-tdisplay")

# ESP32 flash layout (4 KB bootloader offset -> subtract 0x1000 for file offset).
ESP32_FLASH_BASE = 0x1000
ESP32_IMAGE_SEGMENTS = (
    ("bootloader", 0x01000),
    ("partitions", 0x08000),
    ("boot_app0", 0x0E000),
    ("firmware", 0x10000),
)


def find_pio() -> str:
    """Locate the PlatformIO CLI executable on PATH or in ~/.local/bin."""
    found = shutil.which("pio")
    if found:
        return found

    local_bin = Path.home() / ".local" / "bin"
    for name in ("pio.exe", "pio"):
        candidate = local_bin / name
        if candidate.is_file():
            return str(candidate)

    raise FileNotFoundError(
        "PlatformIO CLI ('pio') not found on PATH or in ~/.local/bin"
    )


def find_esp32_boot_app0() -> Path:
    """Locate boot_app0.bin inside the PlatformIO espressif32 Arduino package."""
    boot_app0 = (
        Path.home()
        / ".platformio"
        / "packages"
        / "framework-arduinoespressif32"
        / "tools"
        / "partitions"
        / "boot_app0.bin"
    )
    if not boot_app0.is_file():
        raise FileNotFoundError(f"Missing ESP32 boot_app0.bin at {boot_app0}")
    return boot_app0


def run_pio_build(pio: str, env: str) -> None:
    """Run `pio run` for a single firmware environment."""
    cmd = [pio, "run", "-d", str(FIRMWARE_DIR), "-e", env]
    print(f"==> Building {env}: {' '.join(cmd)}")
    subprocess.run(cmd, cwd=REPO_ROOT, check=True)


def merge_esp32_image(build_dir: Path, out_path: Path) -> None:
    """Merge ESP32 bootloader, partitions, boot_app0, and app into one image."""
    source_paths = {
        "bootloader": build_dir / "bootloader.bin",
        "partitions": build_dir / "partitions.bin",
        "boot_app0": find_esp32_boot_app0(),
        "firmware": build_dir / "firmware.bin",
    }

    loaded: list[tuple[str, int, bytes]] = []
    for name, flash_addr in ESP32_IMAGE_SEGMENTS:
        src = source_paths[name]
        if not src.is_file():
            raise FileNotFoundError(f"Missing ESP32 image segment: {src}")
        data = src.read_bytes()
        if not data:
            raise ValueError(f"Empty ESP32 image segment: {src}")
        file_offset = flash_addr - ESP32_FLASH_BASE
        loaded.append((name, file_offset, data))

    for idx, (name, offset, data) in enumerate(loaded[:-1]):
        next_name, next_offset, _ = loaded[idx + 1]
        end = offset + len(data)
        if end > next_offset:
            raise ValueError(
                f"ESP32 segment '{name}' (ends at 0x{end:x}) overlaps "
                f"'{next_name}' (starts at 0x{next_offset:x})"
            )

    total_size = max(offset + len(data) for _, offset, data in loaded)
    merged = bytearray(b"\xff" * total_size)
    for _, offset, data in loaded:
        merged[offset : offset + len(data)] = data

    if merged[0] != 0xE9:
        raise RuntimeError(
            f"Invalid ESP32 merged image header byte 0: expected 0xE9, got 0x{merged[0]:02x}"
        )

    out_path.write_bytes(merged)


def package_board(board: str) -> Path:
    """Stage built firmware artifact for `board` into devices/<board>/."""
    board_dir = DEVICES_DIR / board
    board_dir.mkdir(parents=True, exist_ok=True)
    build_dir = PIO_BUILD_DIR / board

    if board == "esp8266-oled":
        src = build_dir / "firmware.bin"
        dst = board_dir / "esp8266-oled.bin"
        shutil.copy2(src, dst)
        return dst

    if board == "rp2040-matrix":
        src = build_dir / "firmware.uf2"
        dst = board_dir / "rp2040-matrix.uf2"
        shutil.copy2(src, dst)
        return dst

    if board == "esp32-tdisplay":
        dst = board_dir / "esp32-tdisplay.bin"
        merge_esp32_image(build_dir, dst)
        return dst

    raise ValueError(f"Unsupported board: {board}")


def report_artifact(path: Path) -> None:
    """Print artifact relative path, byte size, and SHA-256 digest."""
    data = path.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    rel = path.relative_to(REPO_ROOT)
    print(f"    {rel}: {len(data)} bytes  sha256:{digest}")


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build and package Suzu firmware artifacts into devices/<board>/."
    )
    parser.add_argument(
        "--board",
        choices=(*BOARDS, "all"),
        default="all",
        help="Target board environment to build (default: all).",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    targets = BOARDS if args.board == "all" else (args.board,)

    pio = find_pio()
    artifacts: list[Path] = []
    for board in targets:
        run_pio_build(pio, board)
        artifacts.append(package_board(board))

    print("==> Built firmware artifacts:")
    for artifact in artifacts:
        report_artifact(artifact)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (FileNotFoundError, RuntimeError, ValueError, subprocess.CalledProcessError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(1)
