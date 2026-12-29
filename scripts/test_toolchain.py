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
            for version in re.findall(r"^ *toolchain: *(\S+)$", text, re.M):
                found += 1
                self.assertEqual(version, pinned, p.name)
        self.assertGreater(found, 0)


if __name__ == "__main__":
    unittest.main()
