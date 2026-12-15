"""Regression for choosing the worker built by the documented quick start."""
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import unittest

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


if __name__ == "__main__":
    unittest.main()
