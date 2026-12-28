"""Offline rehearsal. Never use a real service, device, tap, or SSH connection."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import Mock

from tools import deploy


class Recovery(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "state.json"
        self.host = Mock(baseline=Mock(return_value={"version": "1.0.1"}),
                         prepare=Mock(return_value="saved"), verify=Mock(return_value={"ok": True}))
        self.host.name = "fixture"

    def apply(self):
        deploy.transaction(self.path, "release", self.host)
        return self.stage()

    def stage(self):
        return json.loads(self.path.read_text())["stage"]

    def test_interrupted_transfer_resumes_without_stopping(self):
        self.host.prepare.side_effect = [OSError("scp"), "saved"]
        with self.assertRaises(OSError):
            self.apply()
        self.assertEqual(self.stage(), "planned")
        self.host.activate.assert_not_called()
        self.host.rollback.assert_not_called()
        self.assertEqual(self.apply(), "verified")
        self.assertEqual(self.apply(), "verified")
        self.host.activate.assert_called_once()

    def test_preflight_drift_does_not_restart(self):
        self.host.unchanged.side_effect = RuntimeError("drift")
        with self.assertRaises(RuntimeError):
            self.apply()
        self.assertEqual(self.stage(), "ready")
        self.host.activate.assert_not_called()
        self.host.rollback.assert_not_called()

    def test_crash_after_activation_resumes_by_verifying(self):
        self.host.activate.side_effect = KeyboardInterrupt()
        with self.assertRaises(KeyboardInterrupt):
            self.apply()
        self.assertEqual(self.stage(), "activating")
        self.assertEqual(self.apply(), "verified")
        self.host.activate.assert_called_once()

    def test_failed_reload_and_failed_health(self):
        self.host.activate.side_effect = [RuntimeError("reconfigure"), None]
        self.host.verify.side_effect = RuntimeError("stale")
        for message in ("reconfigure", "stale"):
            with self.assertRaisesRegex(RuntimeError, message):
                self.apply()
            self.assertEqual(self.stage(), "rolled-back")
        self.assertEqual(self.host.rollback.call_count, 2)

    def test_recovery_interruption_is_resumable(self):
        self.host.verify.side_effect = RuntimeError("failed")
        self.host.rollback.side_effect = [RuntimeError("busy"), None]
        with self.assertRaisesRegex(RuntimeError, "busy"):
            self.apply()
        self.assertEqual(self.stage(), "rolling-back")
        with self.assertRaisesRegex(RuntimeError, "Recovered"):
            self.apply()
        self.assertEqual(self.stage(), "rolled-back")
        self.host.activate.assert_called_once()

    def test_rollback_checks_original_service_and_refuses_live_writer(self):
        self.host.probe.return_value = {}, {"ports": [{"status": "updating"}]}
        with self.assertRaises(RuntimeError):
            deploy.Host.rollback(self.host, {})
        self.host.activate.assert_not_called()
        self.host.probe.return_value = {}, {"ports": []}
        deploy.Host.rollback(self.host, {})
        self.host.verify.assert_called_once_with({}, rollback=True)

    def test_nix_and_guix_restore_inputs_before_switching(self):
        for manager in ("nix", "guix"):
            remote = object.__new__(deploy.Remote)
            remote.manager, remote.release, remote.options = manager, "2.0.0", {}
            remote.ssh, remote.admin, remote.sha = Mock(), Mock(), "sha256sum"
            state = dict(backup="/var/tmp/suzu-save.Abcd", before=dict(version="1.0.0", digest="a"*64))
            remote.activate(state, rollback=True)
            script = remote.admin.call_args.args[0]
            if manager == "nix":
                self.assertLess(script.index("suzu.nix"), script.index("nixos-rebuild"))
                self.assertIn("suzu-1.0.0", script)
            else:
                self.assertLess(script.index("old.scm"), script.index("system reconfigure"))
                self.assertIn("old.rules", script)
                remote.ssh.assert_called_once()


class Firmware(unittest.TestCase):
    def setUp(self):
        self.start = {"chip": ["board", "1.0.0"]}
        self.info = {"auto_update": True}
        self.boards = {"board": dict(flash_method="esp-slip", firmware_version="1.0.1")}
        self.device = dict(kind="serial", id="chip", board="board", fw_version="1.0.1")
        self.update = dict(state="confirmed", chip="chip", board="board", version="1.0.1")
        self.inv = dict(ports=[], devices=[self.device], updates=[self.update])

    def settled(self):
        return deploy.settled(self.start, self.info, self.inv, self.boards)

    def test_confirmed_upgrade_and_reconnect(self):
        self.assertTrue(self.settled())
        self.inv["ports"] = [{"status": "updating"}]
        self.assertFalse(self.settled())
        self.inv["ports"] = []
        self.update["state"] = "transferred"
        self.assertFalse(self.settled())

    def test_failures_and_wrong_id(self):
        for state in ("uncertain", "failed", "unknown"):
            self.update["state"] = state
            with self.assertRaises(RuntimeError):
                self.settled()
        self.update.update(state="confirmed", chip="different")
        with self.assertRaises(RuntimeError):
            self.settled()

    def test_opt_out_and_non_esp(self):
        self.inv["updates"] = []
        self.device["fw_version"] = "1.0.0"
        self.assertFalse(self.settled())
        self.info["auto_update"] = False
        self.assertTrue(self.settled())
        self.info["auto_update"] = True
        self.boards["board"]["flash_method"] = "rp2040-uf2"
        self.assertTrue(self.settled())
        self.device["id"] = "unexpected"
        self.assertFalse(self.settled())


class Brew(unittest.TestCase):
    def test_cleanup_preserves_dependencies_and_detects_drift(self):
        shell = shutil.which("sh")
        if os.name == "nt" and shutil.which("git"):
            shell = Path(shutil.which("git")).resolve().parents[1] / "bin/sh.exe"
        if not shell or not Path(shell).exists():
            self.skipTest("requires a POSIX shell")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "check"
            source = Path(__file__).resolve().parents[1] / "tools/test_homebrew.sh"
            path.write_text(r"""
brew() {
 case "$1" in
  list) if [ ! -e removed ]; then echo "dependency 1.0"; fi ;;
  --cellar) echo "$PWD" ;;
  tap|untap) : ;;
  install) mkdir suzu ;;
  --prefix) echo "$PWD" ;;
  test) : ;;
  uninstall)
    test "$HOMEBREW_NO_AUTOREMOVE" = 1 && echo protected
    rmdir suzu
    if [ "$MODE" = drift ]; then touch removed; fi ;;
 esac
}
mkdir -p bin
printf '#!/bin/sh\necho suzu 1.0.1\n' > bin/suzu
chmod +x bin/suzu
"""+source.read_text(), newline="\n")
            import hashlib
            checksum = hashlib.sha256(b"#!/bin/sh\necho suzu 1.0.1\n").hexdigest()
            for mode in ("ok", "drift"):
                p = subprocess.run([shell, "check", "1.0.1", checksum], cwd=tmp,
                                   env=dict(os.environ, MODE=mode), capture_output=True, text=True)
                self.assertIn("protected", p.stdout, p.stderr)
                self.assertEqual(p.returncode == 0, mode == "ok")
