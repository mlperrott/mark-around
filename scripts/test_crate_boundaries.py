"""Only markaround-app may depend on GPUI or gpui-kit (AGENTS.md, ADR-0001).

Reads Cargo.lock, so a dependency reached through another crate counts too,
as do dev and platform ones."""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def dependencies(lock):
    """Each package's direct dependencies, by name (versions are merged)."""
    graph = {}
    for block in lock.split("[[package]]")[1:]:
        name = re.search(r'^name = "([^"]+)"', block, re.M).group(1)
        listed = re.search(r"^dependencies = \[(.*?)\]", block, re.M | re.S)
        found = re.findall(r'"([^" ]+)', listed.group(1)) if listed else []
        graph.setdefault(name, set()).update(found)
    return graph


def workspace_crates(lock):
    """The packages of this workspace: those that come from nowhere else."""
    return {
        re.search(r'^name = "([^"]+)"', block, re.M).group(1)
        for block in lock.split("[[package]]")[1:]
        if not re.search(r"^source = ", block, re.M)
    }


def reaches_gpui(graph, crate):
    """A path from `crate` to a GPUI package, or None."""
    paths, seen = [[crate]], {crate}
    while paths:
        path = paths.pop()
        for d in sorted(graph.get(path[-1], ())):
            if d.startswith("gpui"):
                return path + [d]
            if d not in seen:
                seen.add(d)
                paths.append(path + [d])
    return None


class CrateBoundaries(unittest.TestCase):
    def test_only_the_app_depends_on_gpui(self):
        lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
        graph, crates = dependencies(lock), workspace_crates(lock)
        self.assertIn("markaround-text", crates)
        # The app does: the check can see one.
        self.assertIsNotNone(reaches_gpui(graph, "markaround-app"))
        for crate in sorted(crates - {"markaround-app"}):
            with self.subTest(crate=crate):
                path = reaches_gpui(graph, crate)
                self.assertIsNone(path, " -> ".join(path or []))

    def test_a_dependency_through_another_crate_is_found(self):
        lock = (
            '[[package]]\nname = "a"\ndependencies = [\n "b 1.0.0",\n]\n'
            '[[package]]\nname = "b"\ndependencies = [\n "gpui-kit",\n]\n'
            '[[package]]\nname = "gpui-kit"\n'
        )
        self.assertEqual(
            reaches_gpui(dependencies(lock), "a"), ["a", "b", "gpui-kit"]
        )


if __name__ == "__main__":
    unittest.main()
