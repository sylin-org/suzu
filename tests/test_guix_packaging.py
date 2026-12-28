"""Exercise release packaging without Docker, Guix or a connected display."""

import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tools import build_release as release


class GuixPackagingTest(unittest.TestCase):
    def test_static_linux_archives(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(release, "DIST_DIR", Path(tmp)):
            binary = Path(tmp) / "suzu"
            binary.write_bytes(b"test executable")
            for arch in ("x86_64", "i686", "aarch64"):
                with self.subTest(arch=arch):
                    target = f"linux-{arch}"
                    root = f"suzu-{target}"
                    with tarfile.open(release.package_linux_tarball(target, binary)) as archive:
                        recipe = archive.extractfile(f"{root}/suzu.scm").read().decode()
                        self.assertIn(f'(version "{release.read_workspace_version()}")', recipe)
                        self.assertIn(f'"{arch}-linux"', recipe)
                        self.assertIn('"--config"', recipe)
                        self.assertNotIn('"--no-auto-update"', recipe)
                        self.assertNotIn('"--no-serial"', recipe)
                        self.assertIn("(make-kill-destructor SIGINT #:grace-period 300)", recipe)
                        self.assertNotIn("\r", recipe)
                        self.assertEqual(archive.getmember(f"{root}/suzu").mode, 0o755)
                        self.assertEqual(archive.extractfile(f"{root}/suzu").read(), binary.read_bytes())
                        rules = archive.extractfile(f"{root}/60-suzu.rules").read()
                        self.assertIn(b"ID_MM_DEVICE_IGNORE", rules)

    def test_native_build_omits_guix_recipe(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(release, "DIST_DIR", Path(tmp)):
            binary = Path(tmp) / "suzu"
            binary.write_bytes(b"native")
            path = release.package_linux_tarball("linux-x86_64", binary, static_musl=False)
            with tarfile.open(path) as archive:
                self.assertNotIn("suzu-linux-x86_64/suzu.scm", archive.getnames())
