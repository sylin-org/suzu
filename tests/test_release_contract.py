"""Release inventory, digest and service exclusion tests. No downloads or elevation."""
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from tools import build_release, publish

ROOT = Path(__file__).resolve().parents[1]


class ReleaseContract(unittest.TestCase):
    def test_target_inventory(self):
        expected = set(build_release.ALL_TARGETS)
        binaries = {"suzu-" + t + (".exe" if t.startswith("windows-") else "") for t in expected}
        self.assertEqual(binaries, set(publish.RAW_BINARIES))
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        matrix = re.search(r"target: \[([^]]+)\]", workflow).group(1)
        selected = set(matrix.split(", ")) | set(re.findall(r"--target (windows-[\w-]+)", workflow))
        self.assertEqual(expected, selected)
        launcher = (ROOT / "packaging/npm/bin/install.js").read_text()
        self.assertEqual(binaries, set(re.findall(r'asset: "(suzu-[^"]+)"', launcher)))
        self.assertEqual(publish.verify_version_parity(), publish.read_workspace_version())

    def test_remote_pins_and_release_inventory(self):
        pins = dict.fromkeys(publish.RAW_BINARIES, "a" * 64)
        assets = [{"name": name, "digest": "sha256:" + pin} for name, pin in pins.items()]
        publish.verify_release_pins(assets, pins)
        for bad in [assets[:-1], assets + assets[:1], [dict(assets[0], digest=None)] + assets[1:],
                    [dict(assets[0], digest="sha256:" + "b" * 64)] + assets[1:]]:
            with self.assertRaisesRegex(RuntimeError, "digest"):
                publish.verify_release_pins(bad, pins)
        tag = "v" + publish.read_workspace_version()
        names = set(pins) | {name.removesuffix(".exe") + (".zip" if name.endswith(".exe") else ".tar.gz")
                             for name in pins}
        publish.verify_release_inventory(tag, names)
        for name in names:
            with self.assertRaisesRegex(RuntimeError, "Missing"):
                publish.verify_release_inventory(tag, names - {name})
        with self.assertRaisesRegex(RuntimeError, "tag"):
            publish.verify_release_inventory("v0", names)

    def test_missing_and_stale_assets(self):
        with tempfile.TemporaryDirectory() as td, patch.object(publish, "DIST_DIR", Path(td)):
            hashes = dict.fromkeys(publish.RAW_BINARIES, "a" * 64)
            package = {"name": "@sylin-org/suzu", "version": "1"}
            sums = dict(package, algorithm="sha256", binaries=hashes)
            path = Path(td) / "test.tgz"

            def pack():
                with tarfile.open(path, "w:gz") as f:
                    for name, body in [("checksums", sums), ("package", package)]:
                        raw = json.dumps(body).encode()
                        header = tarfile.TarInfo(f"package/{name}.json")
                        header.size = len(raw)
                        f.addfile(header, io.BytesIO(raw))
            pack()
            publish.verify_npm_package(path, "1")
            (Path(td) / publish.RAW_BINARIES[0]).write_bytes(b"new")
            with self.assertRaisesRegex(RuntimeError, "Stale"):
                publish.verify_npm_package(path, "1")
            hashes.pop(publish.RAW_BINARIES[-1])
            pack()
            with self.assertRaisesRegex(RuntimeError, "Incomplete"):
                publish.verify_npm_package(path, "1")

    def test_bootstrap_only_delegates_after_verification(self):
        shell = shutil.which("sh")
        if os.name == "nt":
            git = shutil.which("git")
            shell = Path(git).resolve().parents[1] / "bin/sh.exe" if git else None
        if not shell or not Path(shell).exists():
            self.skipTest("requires a local POSIX shell")
        with tempfile.TemporaryDirectory() as td:
            script = (ROOT / "packaging/linux/install.sh").read_text()
            (Path(td) / "installer").write_text(script, newline="\n")
            (Path(td) / "fake").write_text('#!/bin/sh\necho "native $*"\n', newline="\n")
            (Path(td) / "fake").chmod(0o755)
            harness = r"""
command() {
  if [ "$MODE" = missing ] && [ "$2" = sha256sum ]; then return 1; fi
  (unset -f command; command "$@")
}
uname() { echo x86_64; }
curl() {
  case "$2" in
    *SHA256SUMS.txt)
      sum=$(sha256sum "$TMP_DIR/$ARCHIVE" | cut -d' ' -f1)
      [ "$MODE" != bad ] || sum=$(printf "wrong" | sha256sum | cut -d' ' -f1)
      [ "$MODE" != absent ] || sum=""
      echo "$sum  $ARCHIVE" > "$4" ;;
    *) echo fixture > "$4" ;;
  esac
}
wget() { exit 97; }
tar() { echo extracted; mkdir -p "$TMP_DIR/suzu-$TARGET"; cp fake "$TMP_DIR/suzu-$TARGET/suzu"; }
. ./installer
"""
            for mode in ["missing", "bad", "absent", "ok", "local"]:
                argv = [shell, "-c", harness, "install.sh", "--user", "fixture", "--no-service"]
                if mode == "local":
                    argv.extend(["--binary", "./fake"])
                run = subprocess.run(argv, cwd=td, env=dict(os.environ, MODE=mode), capture_output=True, text=True)
                self.assertEqual(run.returncode == 0, mode in ("ok", "local"), (mode, run.stderr, run.stdout))
                self.assertEqual("extracted" in run.stdout, mode == "ok")
                self.assertEqual("native install --yes --user fixture --no-service" in run.stdout, mode in ("ok", "local"))
