#!/usr/bin/env python3
"""Slim, plan-by-default publisher for Suzu (GitHub Releases, crates.io, npm).

Inspired by Ghostlight's custody/release rails, trimmed to what Suzu needs:
  - Every publish command defaults to Plan (dry-run) mode; pass `--execute` to publish.
  - Verifies version parity between root Cargo.toml and packaging/npm/package.json.
  - Stages boards.toml + firmware/dist/* into crates/suzu/.crate-assets/ temporarily
    so `cargo publish` / `cargo install suzu` works self-contained with zero duplicate
    files in git, and cleans up target/ afterwards.
  - Bakes exact binary SHA-256 hashes from dist/ into npm's checksums.json, runs
    `node --test`, packs the immutable .tgz, and refuses to publish npm before the
    matching GitHub Release exists.

Subcommands:
  prepare-npm   Bake dist/ binary hashes into checksums.json, test, and `npm pack`
  github        Plan / create draft / publish GitHub Release via `gh`
  crate         Dry-run or publish `suzu` to crates.io (self-contained .crate)
  npm           Plan or publish packed `@sylin-org/suzu` tarball to npm
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
DIST_DIR = REPO_ROOT / "dist"
CRATE_DIR = REPO_ROOT / "crates" / "suzu"
NPM_SRC_DIR = REPO_ROOT / "packaging" / "npm"
DEFAULT_REPO = "sylin-org/suzu"

RAW_BINARIES = (
    "suzu-windows-x86_64.exe",
    "suzu-linux-x86_64",
    "suzu-linux-i686",
    "suzu-linux-aarch64",
)
FIRMWARE_FILES = (
    "esp8266-oled.bin",
    "rp2040-matrix.uf2",
    "esp32-tdisplay.bin",
)


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def read_workspace_version() -> str:
    text = (REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8")
    m = re.search(
        r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"', text
    )
    if not m:
        raise RuntimeError("Could not find [workspace.package] version in Cargo.toml")
    return m.group(1)


def read_npm_meta() -> tuple[str, str]:
    pkg = json.loads((NPM_SRC_DIR / "package.json").read_text(encoding="utf-8"))
    return str(pkg["name"]), str(pkg["version"])


def verify_version_parity() -> str:
    cargo_ver = read_workspace_version()
    npm_name, npm_ver = read_npm_meta()
    if cargo_ver != npm_ver:
        raise RuntimeError(
            f"Version mismatch: Cargo.toml has {cargo_ver}, "
            f"{npm_name} package.json has {npm_ver}"
        )
    return cargo_ver


def git_head_sha() -> str:
    res = subprocess.run(
        ["git", "rev-parse", "HEAD"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    return res.stdout.strip()


def git_is_clean() -> bool:
    res = subprocess.run(
        ["git", "status", "--porcelain"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    return not res.stdout.strip()


def find_exe(name: str) -> str:
    found = shutil.which(name)
    if not found:
        raise RuntimeError(f"`{name}` not found on PATH")
    return found


def npm_tgz_name(version: str) -> str:
    # npm pack normalizes @sylin-org/suzu -> sylin-org-suzu-<version>.tgz
    return f"sylin-org-suzu-{version}.tgz"


def collect_dist_raw_binaries() -> dict[str, str]:
    hashes: dict[str, str] = {}
    for name in RAW_BINARIES:
        p = DIST_DIR / name
        if p.is_file():
            hashes[name] = sha256_file(p)
    return hashes


def verify_dist_checksums() -> list[Path]:
    sums_file = DIST_DIR / "SHA256SUMS.txt"
    if not sums_file.is_file():
        raise RuntimeError(
            f"Missing {sums_file}. Run scripts/build.ps1 or scripts/build.sh first."
        )
    assets: list[Path] = []
    for raw_line in sums_file.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) != 2:
            raise RuntimeError(f"Malformed line in SHA256SUMS.txt: {line}")
        expected, name = parts[0].lower(), parts[1]
        p = DIST_DIR / name
        if not p.is_file():
            raise RuntimeError(f"Missing artifact listed in SHA256SUMS.txt: {p}")
        actual = sha256_file(p)
        if actual != expected:
            raise RuntimeError(
                f"Checksum mismatch for {name}: expected {expected}, got {actual}"
            )
        assets.append(p)
    if not assets:
        raise RuntimeError("SHA256SUMS.txt contains no artifacts")
    return assets


def cmd_prepare_npm(args: argparse.Namespace) -> int:
    version = verify_version_parity()
    npm = find_exe("npm")
    binaries = collect_dist_raw_binaries()
    if not binaries:
        raise RuntimeError(
            "No raw suzu binaries found in dist/. Run scripts/build.ps1 -Target fleet first."
        )
    if args.require_all_targets:
        missing = [b for b in RAW_BINARIES if b not in binaries]
        if missing:
            raise RuntimeError(f"Missing required target binaries in dist/: {', '.join(missing)}")

    stage_root = DIST_DIR / "npm-package"
    if stage_root.exists():
        shutil.rmtree(stage_root)
    staged = stage_root / "package"
    staged.mkdir(parents=True, exist_ok=True)

    for rel in ("package.json", "README.md"):
        shutil.copy2(NPM_SRC_DIR / rel, staged / rel)
    shutil.copytree(NPM_SRC_DIR / "bin", staged / "bin")
    shutil.copytree(NPM_SRC_DIR / "test", staged / "test")
    shutil.copy2(REPO_ROOT / "LICENSE", staged / "LICENSE")

    checksums = {
        "version": version,
        "algorithm": "sha256",
        "binaries": dict(sorted(binaries.items())),
    }
    (staged / "checksums.json").write_text(
        json.dumps(checksums, indent=2) + "\n", encoding="utf-8", newline="\n"
    )

    print(f"==> Running npm launcher tests for @sylin-org/suzu@{version}...")
    subprocess.run([npm, "test", "--prefix", str(staged)], check=True)

    print(f"==> Packing @sylin-org/suzu@{version}...")
    subprocess.run(
        [npm, "pack", str(staged), "--pack-destination", str(DIST_DIR)],
        check=True,
    )
    tgz = DIST_DIR / npm_tgz_name(version)
    if not tgz.is_file():
        raise RuntimeError(f"Expected packed tarball at {tgz}")
    print(f"==> Prepared npm package: {tgz}")
    print(f"    sha256:   {sha256_file(tgz)}")
    print(f"    binaries: {', '.join(sorted(binaries))}")
    return 0


def cmd_github(args: argparse.Namespace) -> int:
    version = verify_version_parity()
    assets = verify_dist_checksums()
    sums_file = DIST_DIR / "SHA256SUMS.txt"
    release_files = [*assets, sums_file]

    tag = f"v{version}"
    if args.prerelease:
        tag = f"{tag}-{args.prerelease}"
    head = git_head_sha()

    print("GitHub Release plan")
    print(f"  repository: {args.repo}")
    print(f"  tag:        {tag}")
    print(f"  action:     {args.action}")
    print(f"  kind:       {'prerelease' if args.prerelease else 'stable'}")
    print(f"  source:     {head}")
    print(f"  files:      {len(release_files)}")
    for p in release_files:
        print(f"    - {p.name} ({sha256_file(p)[:12]})")

    if not args.execute:
        print("Plan only; pass --execute to modify GitHub.")
        return 0

    gh = find_exe("gh")
    if args.action == "draft":
        cmd = [
            gh,
            "release",
            "create",
            tag,
            "--repo",
            args.repo,
            "--title",
            f"Suzu {tag}",
            "--generate-notes",
            "--draft",
        ]
        if args.prerelease:
            cmd.append("--prerelease")
        cmd.extend(str(p) for p in release_files)
        subprocess.run(cmd, cwd=REPO_ROOT, check=True)
        print(f"==> Created GitHub draft release: {tag}")
    elif args.action == "publish":
        cmd = [gh, "release", "edit", tag, "--repo", args.repo, "--draft=false"]
        if args.prerelease:
            cmd.append("--prerelease")
        subprocess.run(cmd, cwd=REPO_ROOT, check=True)
        print(f"==> Published GitHub release: {tag}")
    return 0


def cmd_crate(args: argparse.Namespace) -> int:
    version = verify_version_parity()
    cargo = find_exe("cargo")

    if not args.allow_dirty and not git_is_clean():
        raise RuntimeError(
            "Git working tree has uncommitted changes. Commit first (or pass --allow-dirty)."
        )

    print("crates.io publication plan")
    print(f"  crate:   suzu@{version}")
    print(f"  source:  {git_head_sha()}")
    print(f"  mode:    {'PUBLISH (--execute)' if args.execute else 'dry-run (Plan)'}")

    crate_assets = CRATE_DIR / ".crate-assets"
    fw_dst = crate_assets / "firmware"
    license_dst = CRATE_DIR / "LICENSE"
    had_license = license_dst.exists()

    with tempfile.TemporaryDirectory(prefix="suzu-crate-target-") as tmp_target:
        try:
            if crate_assets.exists():
                shutil.rmtree(crate_assets)
            fw_dst.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO_ROOT / "boards.toml", crate_assets / "boards.toml")
            shutil.copy2(
                REPO_ROOT / "res" / "suzu-mascot.png",
                crate_assets / "suzu-mascot.png",
            )
            for name in FIRMWARE_FILES:
                src = REPO_ROOT / "firmware" / "dist" / name
                if not src.is_file():
                    raise RuntimeError(f"Missing firmware artifact: {src}")
                shutil.copy2(src, fw_dst / name)
            if not had_license:
                shutil.copy2(REPO_ROOT / "LICENSE", license_dst)

            env = os.environ.copy()
            env["CARGO_TARGET_DIR"] = tmp_target

            cmd = [cargo, "publish", "-p", "suzu", "--allow-dirty"]
            if not args.execute:
                cmd.append("--dry-run")
            if args.no_verify:
                cmd.append("--no-verify")

            print(f"==> Running: {' '.join(cmd)}")
            subprocess.run(cmd, cwd=REPO_ROOT, env=env, check=True)
        finally:
            if crate_assets.exists():
                shutil.rmtree(crate_assets, ignore_errors=True)
            if not had_license and license_dst.exists():
                license_dst.unlink(missing_ok=True)

    if not args.execute:
        print("Dry-run passed; crates.io was not modified. Pass --execute to publish.")
    else:
        print(f"==> Published suzu@{version} to crates.io.")
    return 0


def cmd_npm(args: argparse.Namespace) -> int:
    version = verify_version_parity()
    tgz = Path(args.tarball) if args.tarball else (DIST_DIR / npm_tgz_name(version))
    if not tgz.is_file():
        raise RuntimeError(
            f"npm tarball not found at {tgz}. Run `prepare-npm` first."
        )
    digest = sha256_file(tgz)
    tag = f"v{version}"
    local_npmrc = Path(args.npm_config) if args.npm_config else (REPO_ROOT / "local" / ".npmrc")

    print("npm publication plan")
    print(f"  package: @sylin-org/suzu@{version}")
    print(f"  source:  {git_head_sha()}")
    print(f"  tarball: {tgz}")
    print(f"  sha256:  {digest}")
    print(f"  npmrc:   {local_npmrc if local_npmrc.is_file() else '(default npm auth)'}")

    if not args.execute:
        print("Plan only; pass --execute to publish to npm.")
        return 0

    gh = find_exe("gh")
    npm = find_exe("npm")

    # Ghostlight rail: never publish an npm launcher before its GitHub Release assets exist.
    rel = subprocess.run(
        [gh, "release", "view", tag, "--repo", args.repo],
        capture_output=True,
        text=True,
    )
    if rel.returncode != 0:
        raise RuntimeError(
            f"GitHub release {tag} does not exist on {args.repo}; "
            "refusing to publish npm before its release binaries exist."
        )

    cmd = [npm, "publish", str(tgz), "--access", "public"]
    if local_npmrc.is_file():
        cmd.extend(["--userconfig", str(local_npmrc)])
    if args.otp:
        cmd.extend(["--otp", args.otp])
    subprocess.run(cmd, cwd=REPO_ROOT, check=True)
    print(f"==> Published @sylin-org/suzu@{version} to npm.")
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Plan-by-default release publisher for Suzu (GitHub, crates.io, npm)."
    )
    sub = p.add_subparsers(dest="command", required=True)

    p_prep = sub.add_parser(
        "prepare-npm",
        help="Bake dist/ binary SHA-256 hashes into checksums.json, run tests, and npm pack.",
    )
    p_prep.add_argument(
        "--require-all-targets",
        action="store_true",
        help="Fail unless all 4 target binaries exist in dist/.",
    )
    p_prep.set_defaults(func=cmd_prepare_npm)

    p_gh = sub.add_parser(
        "github",
        help="Plan, draft, or publish a GitHub Release from dist/.",
    )
    p_gh.add_argument("--repo", default=DEFAULT_REPO)
    p_gh.add_argument("--action", choices=("draft", "publish"), default="draft")
    p_gh.add_argument("--prerelease", default="")
    p_gh.add_argument("--execute", action="store_true")
    p_gh.set_defaults(func=cmd_github)

    p_crate = sub.add_parser(
        "crate",
        help="Dry-run or publish the self-contained `suzu` crate to crates.io.",
    )
    p_crate.add_argument("--allow-dirty", action="store_true")
    p_crate.add_argument("--no-verify", action="store_true")
    p_crate.add_argument("--execute", action="store_true")
    p_crate.set_defaults(func=cmd_crate)

    p_npm = sub.add_parser(
        "npm",
        help="Plan or publish the packed `@sylin-org/suzu` tarball to npm.",
    )
    p_npm.add_argument("--repo", default=DEFAULT_REPO)
    p_npm.add_argument("--tarball", default="")
    p_npm.add_argument("--npm-config", default="")
    p_npm.add_argument("--otp", default="")
    p_npm.add_argument("--execute", action="store_true")
    p_npm.set_defaults(func=cmd_npm)

    return p


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (FileNotFoundError, RuntimeError, ValueError, subprocess.CalledProcessError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(1)
