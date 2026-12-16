"""Regression for choosing the worker built by the documented quick start."""
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    "local_cad_launcher", Path(__file__).resolve().parents[1] / "local" / "serve.py"
)
launcher = importlib.util.module_from_spec(spec)
spec.loader.exec_module(launcher)


class WorkerChoice(unittest.TestCase):
    def test_prefers_debug_built_by_quick_start_over_stale_release(self):
        old_root = launcher.ROOT
        self.addCleanup(setattr, launcher, "ROOT", old_root)
        with tempfile.TemporaryDirectory() as sandbox:
            launcher.ROOT = Path(sandbox)
            executable = "web_command.exe" if os.name == "nt" else "web_command"
            release = launcher.ROOT / "target" / "release" / "examples" / executable
            debug = launcher.ROOT / "target" / "debug" / "examples" / executable
            self.assertIsNone(launcher.default_worker())
            release.parent.mkdir(parents=True)
            release.write_text("stale", encoding="utf-8")
            self.assertEqual(launcher.default_worker(), release)
            debug.parent.mkdir(parents=True)
            debug.write_text("fresh", encoding="utf-8")
            self.assertEqual(launcher.default_worker(), debug)


class WorkerCaps(unittest.TestCase):
    def run_fixture(self, program):
        # Substitute a fixed test program; the production argv still comes
        # exclusively from the locally configured launcher, not the request.
        original_popen = launcher.subprocess.Popen
        with patch.object(launcher.subprocess, "Popen", side_effect=lambda _argv, **options:
                          original_popen([sys.executable, "-u", "-c", program], **options)):
            return launcher.native_worker(sys.executable, Path.cwd(), b"{}")

    def test_kills_worker_at_wall_deadline(self):
        with patch.object(launcher, "WALL_TIMEOUT", 0.1):
            with self.assertRaisesRegex(RuntimeError, "timed out"):
                self.run_fixture("import time; time.sleep(30)")

    def test_refuses_reply_past_cap(self):
        with patch.object(launcher, "MAX_REPLY", 256):
            with self.assertRaisesRegex(ValueError, "output too large"):
                self.run_fixture("import sys; sys.stdin.read(); sys.stdout.write('x' * 257)")


if __name__ == "__main__":
    unittest.main()
