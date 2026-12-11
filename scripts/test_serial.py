#!/usr/bin/env python3
"""Regression tests for scripts/serial, the machine-wide build lock."""

from __future__ import annotations

import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest

SERIAL = pathlib.Path(__file__).resolve().parent / "serial"


def run(args: list[str], env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", str(SERIAL), *args], env=env, capture_output=True, text=True, timeout=30
    )


@unittest.skipIf(os.name == "nt", "bash scripts are tested on Unix")
class SerialTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.env = {k: v for k, v in os.environ.items() if k != "MARKAROUND_BUILD_LOCK_HELD"}
        self.env["MARKAROUND_BUILD_LOCK"] = str(pathlib.Path(self.tmp.name) / "build.lock")

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_runs_the_command_and_marks_the_lock_held(self) -> None:
        r = run(["bash", "-c", 'echo "$MARKAROUND_BUILD_LOCK_HELD"; exit 3'], self.env)
        self.assertEqual(r.returncode, 3)
        self.assertEqual(r.stdout.strip(), "1")

    def test_without_flock_the_command_still_runs_marked_held(self) -> None:
        # A PATH holding only bash and the tools it needs, without flock, as on macOS.
        bin_dir = pathlib.Path(self.tmp.name) / "bin"
        bin_dir.mkdir()
        for tool in ("bash", "mkdir", "dirname"):
            found = shutil.which(tool)
            assert found, tool
            (bin_dir / tool).symlink_to(found)
        env = dict(self.env, PATH=str(bin_dir))
        r = run(["bash", "-c", 'echo "$MARKAROUND_BUILD_LOCK_HELD"'], env)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), "1")

    @unittest.skipUnless(shutil.which("flock"), "needs flock")
    def test_a_held_lock_makes_the_next_build_wait(self) -> None:
        lock = self.env["MARKAROUND_BUILD_LOCK"]
        holder = subprocess.Popen(["flock", lock, "sleep", "2"])
        try:
            subprocess.run(["sleep", "0.3"], check=True)
            r = run(["true"], self.env)
        finally:
            holder.wait()
        self.assertEqual(r.returncode, 0)
        self.assertIn("waiting for another build", r.stderr)

    @unittest.skipUnless(shutil.which("flock"), "needs flock")
    def test_a_nested_call_does_not_wait_on_its_own_lock(self) -> None:
        r = run(["bash", str(SERIAL), "echo", "inner"], self.env)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), "inner")
        self.assertNotIn("waiting", r.stderr)


if __name__ == "__main__":
    unittest.main()
