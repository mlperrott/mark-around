#!/usr/bin/env python3
"""Regression tests for scripts/release_notes.py."""

from __future__ import annotations

import pathlib
import tempfile
import unittest

import release_notes


class ReleaseNotesTests(unittest.TestCase):
    def test_stable_notarized_macos_unsigned_windows(self) -> None:
        block = release_notes.render_install_block(
            macos_notarized=True, windows_signed=False, prerelease=False
        )
        self.assertTrue(block.startswith(release_notes.START_MARKER))
        self.assertTrue(block.endswith(release_notes.END_MARKER))
        self.assertIn("signed and notarized universal `.dmg`", block)
        self.assertIn("brew install --cask pezzasoft/tap/markaround", block)
        self.assertIn("https://apps.microsoft.com/detail/9PGJRJB4SJKF", block)
        self.assertIn("winget install 9PGJRJB4SJKF", block)
        self.assertIn("Windows SmartScreen notice", block)
        self.assertIn("to avoid SmartScreen", block)
        self.assertNotIn("macOS Gatekeeper notice", block)

    def test_stable_both_signed_has_no_warnings(self) -> None:
        block = release_notes.render_install_block(
            macos_notarized=True, windows_signed=True, prerelease=False
        )
        self.assertIn("brew install --cask pezzasoft/tap/markaround", block)
        self.assertIn("https://apps.microsoft.com/detail/9PGJRJB4SJKF", block)
        self.assertIn("winget install 9PGJRJB4SJKF", block)
        self.assertNotIn("Windows SmartScreen notice", block)
        self.assertNotIn("macOS Gatekeeper notice", block)

    def test_prerelease_omits_homebrew_and_store_snippets(self) -> None:
        block = release_notes.render_install_block(
            macos_notarized=True, windows_signed=False, prerelease=True
        )
        self.assertIn("signed and notarized universal `.dmg`", block)
        self.assertNotIn("brew install --cask", block)
        self.assertNotIn("winget install", block)
        self.assertNotIn("apps.microsoft.com", block)
        self.assertIn("Windows SmartScreen notice", block)
        self.assertNotIn("to avoid SmartScreen", block)

    def test_unnotarized_macos_warns_and_omits_homebrew(self) -> None:
        block = release_notes.render_install_block(
            macos_notarized=False, windows_signed=True, prerelease=False
        )
        self.assertNotIn("signed and notarized", block)
        self.assertNotIn("brew install --cask", block)
        self.assertIn("macOS Gatekeeper notice", block)
        self.assertNotIn("Windows SmartScreen notice", block)

    def test_rerun_replaces_marked_section_and_preserves_handwritten_notes(self) -> None:
        old_block = release_notes.render_install_block(
            macos_notarized=False, windows_signed=False, prerelease=False
        )
        existing = (
            "Handwritten release highlights.\r\n\r\n"
            + old_block.replace("\n", "\r\n")
            + "\r\n\r\n## What's Changed\r\n* Added feature X\r\n"
        )
        new_block = release_notes.render_install_block(
            macos_notarized=True, windows_signed=True, prerelease=False
        )
        updated = release_notes.merge_release_notes(existing, new_block)

        self.assertIn("Handwritten release highlights.", updated)
        self.assertIn("## What's Changed\n* Added feature X", updated)
        self.assertIn("signed and notarized universal `.dmg`", updated)
        self.assertIn("brew install --cask pezzasoft/tap/markaround", updated)
        self.assertNotIn("macOS Gatekeeper notice", updated)
        self.assertNotIn("Windows SmartScreen notice", updated)
        self.assertEqual(updated.count(release_notes.START_MARKER), 1)
        self.assertEqual(updated.count(release_notes.END_MARKER), 1)

    def test_rerun_adds_warning_when_signing_downgrades(self) -> None:
        old_block = release_notes.render_install_block(
            macos_notarized=True, windows_signed=True, prerelease=False
        )
        new_block = release_notes.render_install_block(
            macos_notarized=False, windows_signed=False, prerelease=False
        )
        updated = release_notes.merge_release_notes(old_block + "\n\nNotes", new_block)
        self.assertIn("macOS Gatekeeper notice", updated)
        self.assertIn("Windows SmartScreen notice", updated)
        self.assertNotIn("signed and notarized", updated)
        self.assertTrue(updated.endswith("\n\nNotes"))

    def test_existing_notes_without_markers_are_preserved_below_block(self) -> None:
        block = release_notes.render_install_block(
            macos_notarized=True, windows_signed=False, prerelease=False
        )
        updated = release_notes.merge_release_notes("Manual changelog\n* fix", block)
        self.assertEqual(updated, f"{block}\n\nManual changelog\n* fix")

    def test_empty_existing_notes_returns_block_only(self) -> None:
        block = release_notes.render_install_block(
            macos_notarized=True, windows_signed=True, prerelease=False
        )
        self.assertEqual(release_notes.merge_release_notes("  \r\n ", block), block)

    def test_cli_update_round_trip(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            existing = root / "existing.md"
            output = root / "updated.md"
            existing.write_text(
                f"Intro\n\n{release_notes.START_MARKER}\nstale\n{release_notes.END_MARKER}\n\nTail\n",
                encoding="utf-8",
            )
            rc = release_notes.main(
                [
                    "update",
                    "--existing",
                    str(existing),
                    "--output",
                    str(output),
                    "--macos-notarized",
                    "true",
                    "--windows-signed",
                    "false",
                    "--prerelease",
                    "false",
                ]
            )
            self.assertEqual(rc, 0)
            text = output.read_text(encoding="utf-8")
            self.assertTrue(text.startswith("Intro\n\n" + release_notes.START_MARKER))
            self.assertIn("Windows SmartScreen notice", text)
            self.assertTrue(text.endswith(release_notes.END_MARKER + "\n\nTail\n"))


if __name__ == "__main__":
    unittest.main()
