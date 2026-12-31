#!/usr/bin/env python3
"""Cross-platform release builder and workspace cleaner for Suzu.

Builds stripped, self-contained Suzu binaries (with embedded web UI and board
firmwares) into `dist/`, packages release archives with installers + checksums,
and cleans up Rust's `target/` build bloat automatically.

Supported targets:
  windows-x86_64   Native Windows MSVC binary (`suzu.exe` + `.zip`)
  linux-x86_64     Static musl x86_64 ELF via Docker (Alpine, Debian, Fedora, Arch, Bluefin)
  linux-i686       Static musl 32-bit x86 ELF via Docker (Atom/VAIO, 32-bit Linux)
  linux-aarch64    Static musl ARM64 ELF via Docker (Raspberry Pi, ARM64 Linux)
  freebsd-x86_64   FreeBSD 15.x amd64 ELF via Docker (clang + lld + official FreeBSD sysroot)

Shortcuts:
  host             Current platform binary (default)
  fleet            windows-x86_64 (on Windows) + linux-x86_64 + linux-i686 + freebsd-x86_64
  all              All supported targets buildable from this host
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
from contextlib import contextmanager
import io
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

if __package__:
    from .publish import read_workspace_version
else:
    from publish import read_workspace_version

REPO_ROOT = Path(__file__).resolve().parent.parent
DIST_DIR = REPO_ROOT / "dist"
TARGET_DIR = REPO_ROOT / "target"
LINUX_PKG_DIR = REPO_ROOT / "packaging" / "linux"
WIN_PKG_DIR = REPO_ROOT / "packaging" / "windows"

DOCKER_IMAGE = "rust:slim-bookworm"
DOCKER_CARGO_VOL = "suzu-build-cargo-registry"
# Pin the amd64 base.txz entry from the release MANIFEST. All mirrors must agree.
FREEBSD_RELEASE = "15.1-RELEASE"
FREEBSD_BASE_SHA256 = "3768988b151c20f965679062b065c63a977d6bbb9f47fd83695ec2c40790c18f"
FREEBSD_BASE_URLS = (
    f"https://download.freebsd.org/releases/amd64/{FREEBSD_RELEASE}/base.txz",
    f"https://mirror.csclub.uwaterloo.ca/FreeBSD/releases/amd64/amd64/{FREEBSD_RELEASE}/base.txz",
    f"https://archive.freebsd.org/old-releases/amd64/{FREEBSD_RELEASE}/base.txz",
)
FREEBSD_BUILDER_IMAGE = f"suzu-freebsd-builder:{FREEBSD_RELEASE}"
FREEBSD_SYSROOT_VOL = "suzu-freebsd-sysroot"

ALL_TARGETS = (
    "windows-x86_64",
    "linux-x86_64",
    "linux-i686",
    "linux-aarch64",
    "freebsd-x86_64",
)
FLEET_TARGETS = ("windows-x86_64", "linux-x86_64", "linux-i686", "freebsd-x86_64")


def host_target() -> str:
    sys_name = platform.system().lower()
    machine = platform.machine().lower()
    if sys_name == "windows":
        return "windows-x86_64"
    if sys_name == "linux":
        if machine in ("x86_64", "amd64"):
            return "linux-x86_64"
        if machine in ("i386", "i686", "x86"):
            return "linux-i686"
        if machine in ("aarch64", "arm64"):
            return "linux-aarch64"
    if sys_name == "freebsd" and machine in ("x86_64", "amd64"):
        return "freebsd-x86_64"
    raise RuntimeError(f"Unsupported host platform: {sys_name}/{machine}")


def expand_targets(raw_targets: list[str]) -> list[str]:
    is_windows = platform.system().lower() == "windows"
    selected: list[str] = []
    for item in raw_targets:
        for tok in item.split(","):
            tok = tok.strip()
            if not tok:
                continue
            if tok == "host":
                selected.append(host_target())
            elif tok == "fleet":
                for t in FLEET_TARGETS:
                    if t == "windows-x86_64" and not is_windows:
                        print("==> Skipping windows-x86_64 (requires a Windows host)")
                        continue
                    selected.append(t)
            elif tok == "all":
                for t in ALL_TARGETS:
                    if t == "windows-x86_64" and not is_windows:
                        print("==> Skipping windows-x86_64 (requires a Windows host)")
                        continue
                    selected.append(t)
            elif tok in ALL_TARGETS:
                if tok == "windows-x86_64" and not is_windows:
                    raise RuntimeError("windows-x86_64 builds require a Windows host")
                selected.append(tok)
            else:
                raise ValueError(
                    f"Unknown target '{tok}'. Expected one of: host, fleet, all, {', '.join(ALL_TARGETS)}"
                )
    # Deduplicate preserving order
    return list(dict.fromkeys(selected))


def dir_size_bytes(path: Path) -> int:
    if not path.exists():
        return 0
    if path.is_file():
        return path.stat().st_size
    total = 0
    for root, _, files in os.walk(path):
        for fn in files:
            try:
                total += (Path(root) / fn).stat().st_size
            except OSError:
                pass
    return total


def human_bytes(n: int) -> str:
    value = float(n)
    for unit in ("B", "KiB", "MiB", "GiB"):
        if value < 1024.0 or unit == "GiB":
            return f"{value:.1f} {unit}" if unit != "B" else f"{int(value)} B"
        value /= 1024.0
    return f"{n} B"


def remove_tree_best_effort(path: Path) -> tuple[int, int]:
    """Delete `path` recursively, tolerating locked files on Windows.

    Returns (reclaimed_bytes, skipped_locked_files).
    """
    if not path.exists():
        return 0, 0
    before = dir_size_bytes(path)
    skipped = 0

    def on_error(_func, _p, _exc_info) -> None:
        nonlocal skipped
        skipped += 1

    shutil.rmtree(path, onerror=on_error)
    after = dir_size_bytes(path) if path.exists() else 0
    return max(0, before - after), skipped


def clean_workspace(purge_caches: bool = False) -> None:
    print("==> Cleaning Rust build artifacts...")
    reclaimed, skipped = remove_tree_best_effort(TARGET_DIR)
    if reclaimed > 0 or skipped > 0:
        msg = f"    target/: reclaimed {human_bytes(reclaimed)}"
        if skipped:
            msg += f" ({skipped} locked file(s) skipped — e.g. running suzu.exe)"
        print(msg)
    else:
        print("    target/: already clean")

    if purge_caches:
        pio_dir = REPO_ROOT / "firmware" / ".pio"
        pio_reclaimed, _ = remove_tree_best_effort(pio_dir)
        print(f"    firmware/.pio/: reclaimed {human_bytes(pio_reclaimed)}")

        if shutil.which("docker"):
            vols = [
                DOCKER_CARGO_VOL,
                FREEBSD_SYSROOT_VOL,
                "suzu-build-target-linux-x86_64",
                "suzu-build-target-linux-i686",
                "suzu-build-target-linux-aarch64",
                "suzu-build-target-freebsd-x86_64",
                "suzu-linux-cargo",
                "suzu-linux-target",
                "suzu-linux-i686-target",
            ]
            for vol in vols:
                res = subprocess.run(
                    ["docker", "volume", "rm", "-f", vol],
                    capture_output=True,
                    text=True,
                )
                if res.returncode == 0 and res.stdout.strip():
                    print(f"    docker volume removed: {vol}")
            res = subprocess.run(
                ["docker", "image", "rm", "-f", FREEBSD_BUILDER_IMAGE],
                capture_output=True,
                text=True,
            )
            if res.returncode == 0 and res.stdout.strip():
                print(f"    docker image removed: {FREEBSD_BUILDER_IMAGE}")


def ensure_docker() -> str:
    docker = shutil.which("docker")
    if not docker:
        raise RuntimeError(
            "Docker is required for Linux and FreeBSD cross-builds. "
            "Install Docker or pass `--native` on a matching host."
        )
    return docker


def build_windows_x86_64(keep_target: bool) -> Path:
    cargo = shutil.which("cargo")
    if not cargo:
        raise RuntimeError("`cargo` not found on PATH. Run scripts/setup-dev.ps1 first.")

    # Use a dedicated scratch target directory so we can delete it cleanly even if
    # `target/debug/suzu.exe` is currently running.
    if keep_target:
        build_dir = TARGET_DIR
        tmp_ctx = None
    else:
        tmp_ctx = tempfile.TemporaryDirectory(prefix="suzu-win-target-")
        build_dir = Path(tmp_ctx.name)

    try:
        env = os.environ.copy()
        env["CARGO_TARGET_DIR"] = str(build_dir)
        print("==> Building windows-x86_64 (native MSVC release)...")
        subprocess.run(
            [cargo, "build", "--release", "--locked"],
            cwd=REPO_ROOT,
            env=env,
            check=True,
        )
        src = build_dir / "release" / "suzu.exe"
        if not src.is_file():
            raise RuntimeError(f"Expected built binary at {src}")
        dst = DIST_DIR / "suzu-windows-x86_64.exe"
        shutil.copy2(src, dst)
        return dst
    finally:
        if tmp_ctx is not None:
            tmp_ctx.cleanup()


def build_linux_native(target: str, keep_target: bool) -> Path:
    cargo = shutil.which("cargo")
    if not cargo:
        raise RuntimeError("`cargo` not found on PATH. Run scripts/setup-dev.sh first.")

    if keep_target:
        build_dir = TARGET_DIR
        tmp_ctx = None
    else:
        tmp_ctx = tempfile.TemporaryDirectory(prefix=f"suzu-{target}-target-")
        build_dir = Path(tmp_ctx.name)

    try:
        env = os.environ.copy()
        env["CARGO_TARGET_DIR"] = str(build_dir)
        print(f"==> Building {target} (native Linux release)...")
        subprocess.run(
            [cargo, "build", "--release", "--locked"],
            cwd=REPO_ROOT,
            env=env,
            check=True,
        )
        src = build_dir / "release" / "suzu"
        dst = DIST_DIR / f"suzu-{target}"
        shutil.copy2(src, dst)
        if shutil.which("strip"):
            subprocess.run(["strip", str(dst)], check=False)
        dst.chmod(0o755)
        return dst
    finally:
        if tmp_ctx is not None:
            tmp_ctx.cleanup()


def build_linux_docker(target: str, keep_docker_cache: bool) -> Path:
    docker = ensure_docker()
    out_name = f"suzu-{target}"

    if target == "linux-x86_64":
        triple = "x86_64-unknown-linux-musl"
    elif target == "linux-i686":
        triple = "i686-unknown-linux-musl"
    elif target == "linux-aarch64":
        triple = "aarch64-unknown-linux-musl"
    else:
        raise ValueError(f"Unsupported Linux Docker target: {target}")

    rustflags = "-C target-feature=+crt-static -C linker=rust-lld -C linker-flavor=ld.lld -C strip=symbols"
    inner = (
        "set -euo pipefail; "
        f"rustup target add {triple} >/dev/null; "
        f'RUSTFLAGS="{rustflags}" '
        "CARGO_TARGET_DIR=/build-target "
        f"cargo build --release --locked --target {triple}; "
        f"cp /build-target/{triple}/release/suzu /out/{out_name}; "
        f"chmod 0755 /out/{out_name}; "
        f"ldd /out/{out_name} 2>&1 || true"
    )

    vol_args: list[str] = [
        "-v",
        f"{REPO_ROOT}:/src:ro",
        "-v",
        f"{DIST_DIR}:/out",
    ]
    if keep_docker_cache:
        vol_args.extend([
            "-v",
            f"{DOCKER_CARGO_VOL}:/usr/local/cargo/registry",
            "-v",
            f"suzu-build-target-{target}:/build-target",
        ])

    print(f"==> Building {target} in Docker ({DOCKER_IMAGE}, static musl)...")
    subprocess.run(
        [docker, "run", "--rm", *vol_args, "-w", "/src", DOCKER_IMAGE, "bash", "-c", inner],
        check=True,
    )
    dst = DIST_DIR / out_name
    if not dst.is_file():
        raise RuntimeError(f"Docker build did not produce {dst}")
    return dst


def ensure_freebsd_builder_image(docker: str) -> None:
    inspect = subprocess.run(
        [docker, "image", "inspect", FREEBSD_BUILDER_IMAGE],
        capture_output=True,
        text=True,
    )
    if inspect.returncode == 0:
        return
    print(f"==> Building cached FreeBSD cross-builder image ({FREEBSD_BUILDER_IMAGE})...")
    dockerfile = (
        f"FROM {DOCKER_IMAGE}\n"
        "RUN apt-get update -qq && "
        "apt-get install -y -qq --no-install-recommends clang lld curl xz-utils ca-certificates && "
        "rm -rf /var/lib/apt/lists/* && "
        "rustup target add x86_64-unknown-freebsd\n"
    )
    subprocess.run(
        [docker, "build", "-q", "-t", FREEBSD_BUILDER_IMAGE, "-"],
        input=dockerfile.encode("utf-8"),
        check=True,
    )


def build_freebsd_docker(keep_docker_cache: bool) -> Path:
    docker = ensure_docker()
    ensure_freebsd_builder_image(docker)
    out_name = "suzu-freebsd-x86_64"
    triple = "x86_64-unknown-freebsd"
    inner = (
        "set -euo pipefail; "
        'bash tools/freebsd_sysroot.sh /freebsd-cache /freebsd-sysroot "$@"; '
        'printf \'#!/bin/sh\\nexec clang --target=x86_64-unknown-freebsd15 --sysroot=/freebsd-sysroot -fuse-ld=lld "$@"\\n\' > /tmp/freebsd-cc; '
        "chmod +x /tmp/freebsd-cc; "
        "CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_LINKER=/tmp/freebsd-cc "
        'RUSTFLAGS="-C strip=symbols" '
        f"CARGO_TARGET_DIR=/build-target/{FREEBSD_BASE_SHA256} "
        f"cargo build --release --locked --target {triple}; "
        f"cp /build-target/{FREEBSD_BASE_SHA256}/{triple}/release/suzu /out/{out_name}; "
        f"chmod 0755 /out/{out_name}"
    )

    vol_args: list[str] = [
        "-v",
        f"{REPO_ROOT}:/src:ro",
        "-v",
        f"{DIST_DIR}:/out",
    ]
    if keep_docker_cache:
        vol_args.extend([
            "-v",
            f"{DOCKER_CARGO_VOL}:/usr/local/cargo/registry",
            "-v",
            "suzu-build-target-freebsd-x86_64:/build-target",
            "-v",
            f"{FREEBSD_SYSROOT_VOL}:/freebsd-cache",
        ])
    else:
        # Release runners restore only the compressed archive, never a ready marker.
        cache = TARGET_DIR / "freebsd"
        cache.mkdir(parents=True, exist_ok=True)
        vol_args.extend(["-v", f"{cache}:/freebsd-cache"])

    print(f"==> Building freebsd-x86_64 in Docker ({FREEBSD_BUILDER_IMAGE}, FreeBSD {FREEBSD_RELEASE})...")
    subprocess.run(
        [docker, "run", "--rm", *vol_args, "-w", "/src", FREEBSD_BUILDER_IMAGE,
         "bash", "-c", inner, "build-freebsd", FREEBSD_BASE_SHA256, *FREEBSD_BASE_URLS],
        check=True,
    )
    dst = DIST_DIR / out_name
    if not dst.is_file():
        raise RuntimeError(f"Docker FreeBSD build did not produce {dst}")
    return dst


@contextmanager
def reproducible_tar(path):
    with path.open("wb") as output, gzip.GzipFile(filename="", fileobj=output, mode="wb", mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w") as archive:
            yield archive


def package_freebsd_tarball(binary: Path) -> Path:
    archive = DIST_DIR / "suzu-freebsd-x86_64.tar.gz"
    root = "suzu-freebsd-x86_64"
    with reproducible_tar(archive) as tf:
        add_tar_bytes(tf, f"{root}/suzu", binary.read_bytes(), 0o755)
        for doc in ("README.md", "LICENSE"):
            src = REPO_ROOT / doc
            if src.is_file():
                add_tar_bytes(tf, f"{root}/{doc}", src.read_bytes(), 0o644)
    return archive


def add_tar_bytes(tf: tarfile.TarFile, arcname: str, data: bytes, mode: int) -> None:
    info = tarfile.TarInfo(name=arcname)
    info.size = len(data)
    info.mode = mode
    info.uid = 0
    info.gid = 0
    info.uname = "root"
    info.gname = "root"
    tf.addfile(info, io.BytesIO(data))


def package_linux_tarball(target: str, binary: Path, *, static_musl: bool = True) -> Path:
    archive = DIST_DIR / f"suzu-{target}.tar.gz"
    root = f"suzu-{target}"
    with reproducible_tar(archive) as tf:
        add_tar_bytes(tf, f"{root}/suzu", binary.read_bytes(), 0o755)
        if static_musl:
            # Native builds may require a dynamic loader absent on Guix.
            system = target.removeprefix("linux-") + "-linux"
            recipe = (LINUX_PKG_DIR / "suzu.scm.in").read_text(encoding="utf-8")
            recipe = recipe.replace("@SYSTEM@", system).replace("@VERSION@", read_workspace_version())
            add_tar_bytes(tf, f"{root}/suzu.scm", recipe.encode("utf-8"), 0o644)
        for name, mode in (
            ("install.sh", 0o755),
            ("60-suzu.rules", 0o644),
            ("suzu@.service", 0o644),
            ("openrc-suzu", 0o755),
        ):
            src = LINUX_PKG_DIR / name
            if src.is_file():
                # Normalize CRLF -> LF for Linux scripts/unit files even when packaged on Windows.
                data = src.read_bytes().replace(b"\r\n", b"\n")
                add_tar_bytes(tf, f"{root}/{name}", data, mode)
        for doc in ("README.md", "LICENSE"):
            src = REPO_ROOT / doc
            if src.is_file():
                add_tar_bytes(tf, f"{root}/{doc}", src.read_bytes(), 0o644)
    return archive


def package_windows_zip(binary: Path, installer: Path = WIN_PKG_DIR / "install.ps1") -> Path:
    archive = DIST_DIR / "suzu-windows-x86_64.zip"
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for leaf, src in [("suzu.exe", binary), ("install.ps1", installer),
                          ("README.md", REPO_ROOT / "README.md"), ("LICENSE", REPO_ROOT / "LICENSE")]:
            zf.writestr(zipfile.ZipInfo(leaf), src.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)
    with zipfile.ZipFile(archive) as zf:
        if zf.read("suzu.exe") != binary.read_bytes() or zf.read("install.ps1") != installer.read_bytes():
            raise RuntimeError("Windows ZIP contents differ from the release inputs")
    return archive


def write_checksums(artifacts: list[Path]) -> Path:
    sums_path = DIST_DIR / "SHA256SUMS.txt"
    lines = []
    for path in sorted(artifacts, key=lambda p: p.name):
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        lines.append(f"{digest}  {path.name}")
    sums_path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    return sums_path


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build Suzu release binaries into dist/ and clean Rust target/ artifacts."
    )
    windows = parser.add_mutually_exclusive_group()
    windows.add_argument("--windows-input", action="store_true", help="Stop before packaging for CI signing")
    windows.add_argument("--windows-package", type=Path, help="Package the returned CI files without rebuilding")
    parser.add_argument(
        "--target",
        action="append",
        help="Target(s) to build: host (default), fleet, all, windows-x86_64, linux-x86_64, linux-i686, linux-aarch64, freebsd-x86_64",
    )
    parser.add_argument(
        "--with-firmware",
        action="store_true",
        help="Rebuild C++ board firmwares via tools/build_firmware.py before building Rust.",
    )
    parser.add_argument(
        "--native",
        action="store_true",
        help="On Linux, build the host target natively with local cargo instead of Docker.",
    )
    parser.add_argument(
        "--keep-target",
        action="store_true",
        help="Keep Rust's target/ directory after building (default cleans it up).",
    )
    parser.add_argument(
        "--no-docker-cache",
        action="store_true",
        help="Do not persist Docker cargo/target cache volumes between builds.",
    )
    parser.add_argument(
        "--clean-only",
        action="store_true",
        help="Only clean target/ (and caches with --purge-caches), without building.",
    )
    parser.add_argument(
        "--purge-caches",
        action="store_true",
        help="Also remove firmware/.pio/ and Docker build cache volumes during cleanup.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)

    if args.clean_only:
        clean_workspace(purge_caches=args.purge_caches)
        return 0

    targets = expand_targets(args.target or ["host"])

    if (args.windows_input or args.windows_package) and targets != ["windows-x86_64"]:
        raise ValueError("CI staging requires only the Windows target")

    if args.with_firmware:
        print("==> Rebuilding board firmwares...")
        subprocess.run(
            [sys.executable, str(REPO_ROOT / "tools" / "build_firmware.py"), "--board", "all"],
            cwd=REPO_ROOT,
            check=True,
        )

    DIST_DIR.mkdir(parents=True, exist_ok=True)
    artifacts: list[Path] = []
    local_host = host_target()

    for target in targets:
        if target == "windows-x86_64":
            if args.windows_package:
                bin_path = DIST_DIR / "suzu-windows-x86_64.exe"
                shutil.copyfile(args.windows_package / bin_path.name, bin_path)
                zip_path = package_windows_zip(bin_path, args.windows_package / "install.ps1")
            else:
                bin_path = build_windows_x86_64(keep_target=args.keep_target)
                if args.windows_input:
                    return 0
                zip_path = package_windows_zip(bin_path)
            artifacts.extend([bin_path, zip_path])
        elif target == "freebsd-x86_64":
            if args.native and local_host == "freebsd-x86_64":
                bin_path = build_linux_native(target, keep_target=args.keep_target)
            else:
                bin_path = build_freebsd_docker(keep_docker_cache=not args.no_docker_cache)
            tar_path = package_freebsd_tarball(bin_path)
            artifacts.extend([bin_path, tar_path])
        elif args.native and target == local_host and platform.system().lower() == "linux":
            bin_path = build_linux_native(target, keep_target=args.keep_target)
            tar_path = package_linux_tarball(target, bin_path, static_musl=False)
            artifacts.extend([bin_path, tar_path])
        else:
            bin_path = build_linux_docker(
                target, keep_docker_cache=not args.no_docker_cache
            )
            tar_path = package_linux_tarball(target, bin_path)
            artifacts.extend([bin_path, tar_path])

    sums = write_checksums(artifacts)

    if not args.keep_target:
        clean_workspace(purge_caches=args.purge_caches)

    print("\n==> Release artifacts ready in dist/:")
    for path in sorted(artifacts, key=lambda p: p.name):
        print(f"    {path.name:30s}  {human_bytes(path.stat().st_size):>10s}")
    print(f"    {sums.name}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (FileNotFoundError, RuntimeError, ValueError, subprocess.CalledProcessError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(1)
