"""CI installs the Rust version rust-toolchain.toml names: cargo would
otherwise fetch it again, without the targets CI asked for."""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


class Toolchain(unittest.TestCase):
    def test_workflows_install_the_pinned_version(self):
        pinned = re.search(
            r'^channel = "([^"]+)"',
            (ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"),
            re.M,
        ).group(1)
        found = 0
        for p in sorted((ROOT / ".github/workflows").glob("*.yml")):
            text = p.read_text(encoding="utf-8")
            versions = re.findall(r"^ *toolchain: *([^\s#]+)", text, re.M)
            # Without one, the action installs the newest stable.
            steps = re.findall(r"uses: *dtolnay/rust-toolchain@", text)
            self.assertEqual(versions, [pinned] * len(steps), p.name)
            found += len(steps)
        self.assertGreater(found, 0)


if __name__ == "__main__":
    unittest.main()
