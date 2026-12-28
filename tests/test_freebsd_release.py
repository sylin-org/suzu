"""Exercise the release builder with tiny local archives and a fake curl."""

import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from tools import build_release as release


class FreeBSDRelease(unittest.TestCase):
    def test_docker_passes_the_same_pin_and_mirrors_with_or_without_volumes(self):
        urls = release.FREEBSD_BASE_URLS
        self.assertTrue(urls[0].startswith("https://download.freebsd.org/releases/"))
        self.assertTrue(urls[-1].startswith("https://archive.freebsd.org/"))
        self.assertGreaterEqual(len({url.split("/")[2] for url in urls}), 3)
        for url in urls:
            self.assertTrue(url.endswith(f"/amd64/{release.FREEBSD_RELEASE}/base.txz"))
        self.assertRegex(release.FREEBSD_BASE_SHA256, r"^[0-9a-f]{64}$")
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(release, "DIST_DIR", Path(tmp)),
            patch.object(release, "TARGET_DIR", Path(tmp)),
            patch.object(release, "ensure_docker", return_value="docker"),
            patch.object(release, "ensure_freebsd_builder_image"),
            patch.object(subprocess, "run") as run,
        ):
            (Path(tmp) / "suzu-freebsd-x86_64").touch()
            for cached in (True, False):
                release.build_freebsd_docker(cached)
                args = run.call_args.args[0]
                self.assertEqual(args[-(len(urls) + 1):], [release.FREEBSD_BASE_SHA256, *urls])
                cache = release.FREEBSD_SYSROOT_VOL if cached else Path(tmp) / "freebsd"
                self.assertIn(f"{cache}:/freebsd-cache", args)
                command = args[args.index("-c") + 1]
                self.assertLess(command.index("freebsd_sysroot.sh"), command.index("cargo build"))
                self.assertIn('"$@"', command)
                self.assertTrue(run.call_args.kwargs["check"])

    def test_missing_docker_reports_freebsd(self):
        with patch.object(shutil, "which", return_value=None):
            with self.assertRaisesRegex(RuntimeError, "FreeBSD"):
                release.build_freebsd_docker(False)

    def test_only_version_tags_can_publish(self):
        workflow = (release.REPO_ROOT / ".github/workflows/release.yml").read_text()
        before, publish = workflow.split("\n  publish:")
        self.assertIn("publish.verify_release_inventory", before)
        self.assertNotIn("contents: write", before)
        self.assertIn("needs: verify", publish)
        self.assertIn("if: startsWith(github.ref, 'refs/tags/v')", publish)
        self.assertLess(publish.index("sha256sum --check"), publish.index("action-gh-release"))


class FreeBSDSysroot(unittest.TestCase):
    def setUp(self):
        bash = shutil.which("bash")
        if os.name == "nt":
            git = shutil.which("git")
            bash = Path(git).resolve().parents[1] / "bin/bash.exe" if git else None
        if not bash or not Path(bash).is_file():
            self.skipTest("requires Bash or Git for Windows")
        self.bash = bash
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        shutil.copyfile(release.REPO_ROOT / "tools/freebsd_sysroot.sh", self.root / "setup.sh")
        self.archive = self.root / "good.txz"
        with tarfile.open(self.archive, "w:xz") as archive:
            for name in ("./lib/libc.so.7", "./usr/lib/crti.o", "./usr/include/stdio.h", "./etc/passwd"):
                entry = tarfile.TarInfo(name)
                entry.size = 2
                archive.addfile(entry, io.BytesIO(b"ok"))
        self.digest = hashlib.sha256(self.archive.read_bytes()).hexdigest()

    def bootstrap(self, *sources):
        # Source the actual Bash helper with curl shadowed. No network or Docker.
        harness = r"""
        curl() {
            [[ " $* " == *" --connect-timeout "* && " $* " == *" --max-time "* ]] || return 2
            while [[ $1 != --output ]]; do shift; done
            echo "$3" >> requests
            case "$3" in
                timeout) echo partial > "$2"; return 28 ;;
                corrupt) echo wrong > "$2" ;;
                good) cp good.txz "$2" ;;
                *) return 22 ;;
            esac
        }
        source ./setup.sh "$@"
        """
        return subprocess.run(
            [self.bash, "-c", harness, "test", "cache", "root", self.digest, *sources],
            cwd=self.root, capture_output=True, text=True, timeout=15,
        )

    def test_timeout_and_mismatch_fall_back_before_unpacking(self):
        result = self.bootstrap("timeout", "corrupt", "good", "unused")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "requests").read_text().splitlines(), ["timeout", "corrupt", "good"])
        self.assertEqual((self.root / "root/lib/libc.so.7").read_bytes(), b"ok")
        self.assertFalse((self.root / "root/etc").exists())
        self.assertEqual((self.root / "cache/base.txz").read_bytes(), self.archive.read_bytes())

    def test_exhaustion_rejects_invalid_bytes_and_cleans_partial_downloads(self):
        result = self.bootstrap("missing", "timeout", "corrupt")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(self.digest, result.stderr)
        self.assertFalse((self.root / "root").exists())
        self.assertEqual(list((self.root / "cache").iterdir()), [])

    def test_verified_cache_works_without_network(self):
        (self.root / "cache").mkdir()
        shutil.copyfile(self.archive, self.root / "cache/base.txz")
        result = self.bootstrap("timeout")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.root / "requests").exists())
        self.assertEqual((self.root / "root/usr/lib/crti.o").read_bytes(), b"ok")

    def test_archive_for_a_different_pin_cannot_be_used_offline(self):
        (self.root / "cache").mkdir()
        shutil.copyfile(self.archive, self.root / "cache/base.txz")
        self.digest = "0" * 64
        result = self.bootstrap("timeout")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.root / "root").exists())

    def test_stale_cache_and_old_ready_marker_do_not_bypass_pin(self):
        (self.root / "cache").mkdir()
        (self.root / "cache/base.txz").write_bytes(b"stale")
        (self.root / "cache" / f".ready-{release.FREEBSD_RELEASE}").touch()
        result = self.bootstrap("good")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "requests").read_text().strip(), "good")
