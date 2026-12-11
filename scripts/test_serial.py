#!/usr/bin/env python3
"""Regression tests for scripts/serial, the machine-wide build lock."""

from __future__ import annotations

import os
import pathlib
import shutil
import subprocess
import tempfile
import time
import unittest

SERIAL = pathlib.Path(__file__).resolve().parent / "serial"
HAS_FLOCK = shutil.which("flock") is not None


def run(args: list[str], env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", str(SERIAL), *args], env=env, capture_output=True, text=True, timeout=30
    )


@unittest.skipIf(os.name == "nt", "bash scripts are tested on Unix")
class SerialTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.lock = pathlib.Path(self.tmp.name) / "build.lock"
        self.env = {
            k: v
            for k, v in os.environ.items()
            if k not in ("MARKAROUND_BUILD_LOCK_HELD", "MARKAROUND_CHECK_WRAPPED")
        }
        self.env["MARKAROUND_BUILD_LOCK"] = str(self.lock)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def wait_while_held(self, env: dict[str, str]) -> None:
        """Runs `serial true` while this test holds the lock: it must wait, then run."""
        import fcntl

        with open(env.get("MARKAROUND_BUILD_LOCK", self.lock), "a") as f:
            fcntl.flock(f, fcntl.LOCK_EX)
            proc = subprocess.Popen(
                ["bash", str(SERIAL), "true"], env=env, stderr=subprocess.PIPE, text=True
            )
            assert proc.stderr is not None
            line = proc.stderr.readline()
            self.assertIn("waiting for another build", line)
            time.sleep(0.2)
            self.assertIsNone(proc.poll(), "serial ran while the lock was held")
        self.assertEqual(proc.wait(timeout=10), 0)
        proc.stderr.close()

    def test_runs_the_command_in_place_with_its_exit_code(self) -> None:
        r = run(["bash", "-c", 'echo "$MARKAROUND_BUILD_LOCK_HELD"; exit 3'], self.env)
        self.assertEqual(r.returncode, 3)
        if HAS_FLOCK:
            self.assertEqual(r.stdout.strip(), str(self.lock))

    def test_the_command_keeps_serials_pid_so_signals_reach_it(self) -> None:
        proc = subprocess.Popen(
            ["bash", str(SERIAL), "bash", "-c", "echo $$; exec sleep 30"],
            env=self.env,
            stdout=subprocess.PIPE,
            text=True,
        )
        assert proc.stdout is not None
        self.assertEqual(int(proc.stdout.readline()), proc.pid)
        proc.terminate()
        self.assertEqual(proc.wait(timeout=10), -15)
        proc.stdout.close()
        if HAS_FLOCK:
            self.assertEqual(run(["true"], self.env).stderr, "", "the lock outlived the command")

    def test_without_flock_the_command_runs_unlocked(self) -> None:
        # A PATH with only what bash needs and no flock, as on macOS.
        bin_dir = pathlib.Path(self.tmp.name) / "bin"
        bin_dir.mkdir()
        for tool in ("bash", "mkdir", "dirname", "id"):
            found = shutil.which(tool)
            assert found, tool
            (bin_dir / tool).symlink_to(found)
        r = run(["bash", "-c", "echo ran"], dict(self.env, PATH=str(bin_dir)))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), "ran")
        self.assertFalse(self.lock.exists())

    @unittest.skipUnless(HAS_FLOCK, "needs flock")
    def test_a_held_lock_makes_the_next_build_wait(self) -> None:
        self.wait_while_held(self.env)

    @unittest.skipUnless(HAS_FLOCK, "needs flock")
    def test_an_inherited_held_variable_without_the_lock_still_waits(self) -> None:
        self.wait_while_held(dict(self.env, MARKAROUND_BUILD_LOCK_HELD=str(self.lock)))

    @unittest.skipUnless(HAS_FLOCK, "needs flock")
    def test_a_nested_call_does_not_wait_on_its_own_lock(self) -> None:
        r = run(["bash", str(SERIAL), "echo", "inner"], self.env)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), "inner")
        self.assertNotIn("waiting", r.stderr)

    @unittest.skipUnless(HAS_FLOCK, "needs flock")
    def test_no_home_falls_back_to_a_temp_lock(self) -> None:
        env = {k: v for k, v in self.env.items() if k not in ("HOME", "XDG_CACHE_HOME", "MARKAROUND_BUILD_LOCK")}
        env["TMPDIR"] = self.tmp.name
        r = run(["bash", "-c", 'echo "$MARKAROUND_BUILD_LOCK_HELD"'], env)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(
            r.stdout.strip(), f"{self.tmp.name}/markaround-build-{os.getuid()}.lock"
        )

    @unittest.skipUnless(HAS_FLOCK, "needs flock")
    def test_an_unwritable_lock_runs_unlocked_with_a_warning(self) -> None:
        if os.geteuid() == 0:
            self.skipTest("root can write anywhere")
        ro = pathlib.Path(self.tmp.name) / "ro"
        ro.mkdir()
        ro.chmod(0o500)
        try:
            env = dict(self.env, MARKAROUND_BUILD_LOCK=str(ro / "build.lock"), TMPDIR=str(ro))
            r = run(["bash", "-c", "echo ran"], env)
        finally:
            ro.chmod(0o700)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), "ran")
        self.assertIn("running unlocked", r.stderr)


if __name__ == "__main__":
    unittest.main()
