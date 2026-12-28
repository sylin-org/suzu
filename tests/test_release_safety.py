"""Release gates with synthetic executables and an in-memory GitHub adapter."""
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

from tools import build_release as build, publish, release_assets as assets, release_gate as gate


def binary(name):
    raw = bytearray(512)
    if name.endswith(".exe"):
        raw[:2] = b"MZ"
        struct.pack_into("<I", raw, 60, 80)
        raw[80:88] = b"PE\0\0\x64\x86\x01\0"
        raw[104:106] = b"\x0b\x02"
        return raw
    elf, machine = {"aarch64": (2, 183), "x86_64": (2, 62), "i686": (1, 3)}[name.split("-")[-1]]
    bsd = "freebsd" in name
    raw[:8] = b"\x7fELF" + bytes([elf, 1, 1, 9 if bsd else 0])
    struct.pack_into("<HH", raw, 16, 2, machine)
    if elf == 2:
        struct.pack_into("<Q", raw, 32, 64)
        struct.pack_into("<HH", raw, 54, 56, 2 if bsd else 1)
        struct.pack_into("<IIQQQQQQ", raw, 64, 1, 5, 0, 0, 0, 512, 512, 0)
        if bsd:
            loader = b"/libexec/ld-elf.so.1\0"
            struct.pack_into("<IIQQQQQQ", raw, 120, 3, 4, 256, 0, 0, len(loader), len(loader), 0)
            raw[256:256 + len(loader)] = loader
    else:
        struct.pack_into("<I", raw, 28, 64)
        struct.pack_into("<HH", raw, 42, 32, 1)
        struct.pack_into("<8I", raw, 64, 1, 0, 0, 0, 512, 512, 5, 0)
    return raw


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for module in build, publish:
            patcher = patch.object(module, "DIST_DIR", self.root)
            patcher.start()
            self.addCleanup(patcher.stop)
        for name in assets.RAW_BINARIES:
            p = self.root / name
            p.write_bytes(binary(name))
            if name.endswith(".exe"):
                build.package_windows_zip(p)
            elif "freebsd" in name:
                build.package_freebsd_tarball(p)
            else:
                build.package_linux_tarball(name[5:], p)
        self.sign()

    def sign(self):
        build.write_checksums([self.root / n for n in assets.ASSETS])

    def test_full_set_and_reproducible_compression(self):
        self.assertEqual(len(publish.verify_dist_checksums()), 10)
        exe = self.root / assets.RAW_BINARIES[0]
        os.utime(exe, (1000000000, 1000000000))
        build.package_windows_zip(exe)
        with patch("time.time", return_value=1800000000):
            build.package_linux_tarball("linux-x86_64", self.root / "suzu-linux-x86_64")
        publish.verify_dist_checksums()

    def test_invalid_and_swapped_executables(self):
        for name in assets.RAW_BINARIES:
            for data in (b"broken", binary("suzu-linux-i686" if "i686" not in name else "suzu-linux-aarch64")):
                with self.assertRaises(RuntimeError):
                    assets.executable(name, data)

    def test_malformed_rehashed_archives(self):
        for name in assets.RAW_BINARIES:
            f = self.root / assets.archive_name(name)
            saved = f.read_bytes()
            f.write_bytes(b"invalid")
            self.sign()
            with self.assertRaisesRegex(RuntimeError, "Invalid archive"):
                publish.verify_dist_checksums()
            f.write_bytes(saved)

    def test_packaged_bytes_differ_even_after_rehash(self):
        for name in assets.RAW_BINARIES:
            f = self.root / name
            original = f.read_bytes()
            f.write_bytes(original + b"other")
            self.sign()
            with self.assertRaisesRegex(RuntimeError, "differs"):
                publish.verify_dist_checksums()
            f.write_bytes(original)

    def test_missing_guix_or_stale_file(self):
        p = self.root / "suzu-extra"
        p.touch()
        with self.assertRaisesRegex(RuntimeError, "unexpected"):
            publish.verify_dist_checksums()
        p.unlink()
        build.package_linux_tarball("linux-i686", self.root / "suzu-linux-i686", static_musl=False)
        self.sign()
        with self.assertRaisesRegex(RuntimeError, "inventory"):
            publish.verify_dist_checksums()

    def test_duplicate_missing_and_traversal(self):
        data = (self.root / assets.SUMS).read_bytes()
        for invalid in (data + data, data.split(b"\n", 1)[1], data.replace(b"suzu-", b"../suzu-")):
            with self.assertRaises(RuntimeError):
                assets.checksums(invalid)


class GateTests(unittest.TestCase):
    def setUp(self):
        self.pins = dict.fromkeys(assets.ASSETS | {assets.SUMS}, "a" * 64)
        self.live = dict(isDraft=False, isPrerelease=False, publishedAt="now", assets=[
            dict(name=n, digest="sha256:" + h) for n, h in self.pins.items()])
        self.args = ("org/project", "v1.2.3", "abc", Path("."), self.pins, True)

    def test_rerun_never_replaces_public_assets(self):
        with patch.object(gate, "source"), patch.object(gate, "metadata", return_value=self.live), \
                patch.object(gate.subprocess, "run") as command:
            gate.publish(*self.args)
            self.live["assets"][0]["digest"] = "sha256:" + "b" * 64
            with self.assertRaisesRegex(RuntimeError, "replace"):
                gate.publish(*self.args)
            self.live["assets"].pop(0)
            with self.assertRaisesRegex(RuntimeError, "incomplete"):
                gate.publish(*self.args)
            command.assert_not_called()

    def test_resume_uploads_only_missing_then_checks_draft(self):
        draft = dict(self.live, isDraft=True)
        partial = dict(draft, assets=draft["assets"][:-1])
        with patch.object(gate, "source"), patch.object(gate, "check_ci"), \
                patch.object(gate, "metadata", side_effect=[partial, partial, draft, self.live]), \
                patch.object(gate.subprocess, "run") as cmd:
            gate.publish(*self.args)
            upload, edit = [c.args[0] for c in cmd.call_args_list]
            self.assertEqual(upload[-1], draft["assets"][-1]["name"])
            self.assertNotIn("--clobber", upload)
            self.assertIn("--draft=false", edit)

    def test_draft_or_partial_release_rejected(self):
        for updates in ({"isDraft": True}, {"isPrerelease": True}, {"publishedAt": None}, {"assets": []}):
            with patch.object(gate, "source"), patch.object(gate, "metadata", return_value=dict(self.live, **updates)), \
                    self.assertRaises(RuntimeError):
                gate.public("repo", "v1.2.3")

    def test_wrong_source_and_ci(self):
        with patch.object(gate, "api", return_value={"sha": "other"}), self.assertRaises(RuntimeError):
            gate.source("repo", "v1.2.3", "abc")
        ok = dict(head_branch="main", head_sha="abc", conclusion="success")
        for delta in ({"head_sha": "other"}, {"conclusion": "failure"}, {"conclusion": None},
                      {"head_branch": "dev"}, {}):
            with patch.object(gate, "api", side_effect=[dict(workflow_runs=[dict(ok, **delta)]),
                                                       {"sha": "wrong"}]), self.assertRaises(RuntimeError):
                gate.check_ci("repo", "abc")

    def test_homebrew_ignores_local_dist(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(publish, "DIST_DIR", Path(tmp)), \
                patch.object(publish, "public_pins", return_value=self.pins):
            (Path(tmp) / "suzu-linux-x86_64.tar.gz").write_bytes(b"stale")
            publish.main(["homebrew", "--tap-dir", tmp, "--execute"])
            self.assertEqual((Path(tmp) / "Formula/suzu.rb").read_text().count("a" * 64), 2)

    def test_manifest_must_agree_with_remote_before_download(self):
        with patch.object(gate, "source"), patch.object(gate, "metadata", return_value=self.live), \
                patch.object(gate, "download", return_value=b"manifest"), \
                patch.object(assets, "checksums", return_value={}), self.assertRaisesRegex(RuntimeError, "differs"):
            gate.public("repo", "v1.2.3")

    def test_npm_refuses_draft_or_different_pin_before_publish(self):
        with tempfile.TemporaryDirectory() as tmp:
            tgz = Path(tmp) / "package.tgz"
            tgz.touch()
            pins = dict.fromkeys(assets.RAW_BINARIES, "b" * 64)
            with patch.object(publish, "verify_npm_package", return_value=pins), \
                    patch.object(publish, "git_head_sha", return_value="abc"), \
                    patch.object(publish, "public_pins", side_effect=[RuntimeError("draft"), self.pins]), \
                    patch.object(publish.subprocess, "run") as command:
                for reason in ("draft", "pins"):
                    with self.assertRaisesRegex(RuntimeError, reason):
                        publish.main(["npm", "--tarball", str(tgz), "--execute"])
                command.assert_not_called()

    def test_changing_remote_draft_blocks_finalization(self):
        draft = dict(self.live, isDraft=True)
        stale = dict(draft, assets=draft["assets"][:-1])
        with patch.object(gate, "source"), patch.object(gate, "check_ci"), \
                patch.object(gate, "metadata", side_effect=[draft, draft, stale]), \
                patch.object(gate.subprocess, "run") as cmd, self.assertRaisesRegex(RuntimeError, "draft"):
            gate.publish(*self.args)
        cmd.assert_not_called()

    def test_crate_aborts_before_staging(self):
        with patch.object(publish, "public_pins", side_effect=RuntimeError("draft")), \
                patch.object(publish, "find_exe") as find, self.assertRaisesRegex(RuntimeError, "draft"):
            publish.main(["crate", "--execute"])
        find.assert_not_called()

    def test_actions_are_pinned_and_weekly_run_bypasses_cache(self):
        root = Path(__file__).resolve().parents[1] / ".github/workflows"
        for path in root.glob("*.yml"):
            for line in path.read_text().splitlines():
                if "uses:" in line:
                    self.assertRegex(line, r"@[0-9a-f]{40} ")
        release = (root / "release.yml").read_text()
        self.assertIn("github.event_name != 'schedule'", release)
        self.assertIn("github --repo", release)
        self.assertNotIn("action-gh-release", release)
