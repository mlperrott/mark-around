#!/usr/bin/env python3
"""Render and refresh the install/signing section of GitHub Release notes."""

from __future__ import annotations

import argparse
import pathlib
import sys

START_MARKER = "<!-- markaround-install:start -->"
END_MARKER = "<!-- markaround-install:end -->"
MICROSOFT_STORE_ID = "9PGJRJB4SJKF"
MICROSOFT_STORE_URL = f"https://apps.microsoft.com/detail/{MICROSOFT_STORE_ID}"


def render_install_block(
    *, macos_notarized: bool, windows_signed: bool, prerelease: bool
) -> str:
    """Build the marked install and signing-notice block for a release."""
    lines = [START_MARKER, "### Install", ""]
    if macos_notarized and not prerelease:
        lines.extend(
            [
                "- **macOS (Apple Silicon & Intel, macOS 11+):** signed and notarized universal `.dmg`, or install via Homebrew (also puts the `markaround` Agent CLI on your `PATH`):",
                "  ```sh",
                "  brew install --cask pezzasoft/tap/markaround",
                "  ```",
            ]
        )
    elif macos_notarized:
        lines.append(
            "- **macOS (Apple Silicon & Intel, macOS 11+):** signed and notarized universal `.dmg`."
        )
    else:
        lines.append(
            "- **macOS (Apple Silicon & Intel, macOS 11+):** universal `.dmg` (not notarized; see Gatekeeper notice below)."
        )

    if not prerelease:
        lines.extend(
            [
                f"- **Windows (x64):** install from the [Microsoft Store]({MICROSOFT_STORE_URL}) (Microsoft-signed, automatic updates, adds `markaround` to your `PATH`), via WinGet, or with the per-user `.exe` installer below:",
                "  ```powershell",
                f"  winget install {MICROSOFT_STORE_ID}",
                "  ```",
            ]
        )
    else:
        lines.append(
            "- **Windows (x64):** per-user `.exe` installer (no administrator prompt; adds `markaround` to your user `PATH`)."
        )
    lines.append("- **Linux:** builds and runs from source (see `README.md`).")

    if not macos_notarized:
        lines.extend(
            [
                "",
                "> [!WARNING]",
                "> **macOS Gatekeeper notice:** This macOS `.dmg` was built without full Developer ID signing and notarization, so macOS Gatekeeper may block it on first launch.",
            ]
        )

    if not windows_signed:
        if not prerelease:
            smartscreen_tail = (
                f"Install from the [Microsoft Store]({MICROSOFT_STORE_URL}) to avoid SmartScreen, "
                "or choose **More info → Run anyway** and verify the file against `SHA256SUMS.txt`."
            )
        else:
            smartscreen_tail = (
                "Choose **More info → Run anyway** to install, "
                "or verify the file against `SHA256SUMS.txt`."
            )
        lines.extend(
            [
                "",
                "> [!WARNING]",
                f"> **Windows SmartScreen notice:** The direct `.exe` installer is signed with a temporary self-signed development certificate, so Windows Defender SmartScreen will warn that the publisher is unknown. {smartscreen_tail}",
            ]
        )

    lines.append(END_MARKER)
    return "\n".join(lines)


def merge_release_notes(existing: str, block: str) -> str:
    """Replace the marked install block in existing notes while preserving handwritten text."""
    normalized = existing.replace("\r\n", "\n")
    start = normalized.find(START_MARKER)
    end = normalized.find(END_MARKER, start + len(START_MARKER)) if start != -1 else -1
    if start != -1 and end != -1:
        return normalized[:start] + block + normalized[end + len(END_MARKER) :]
    if normalized.strip():
        return block + "\n\n" + normalized
    return block


def _parse_bool(value: str) -> bool:
    lowered = value.strip().lower()
    if lowered == "true":
        return True
    if lowered == "false":
        return False
    raise argparse.ArgumentTypeError(f"expected 'true' or 'false', got {value!r}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    for name in ("render", "update"):
        sp = sub.add_parser(name)
        sp.add_argument("--macos-notarized", type=_parse_bool, required=True)
        sp.add_argument("--windows-signed", type=_parse_bool, required=True)
        sp.add_argument("--prerelease", type=_parse_bool, required=True)
        sp.add_argument("--output", type=pathlib.Path)
        if name == "update":
            sp.add_argument("--existing", type=pathlib.Path, required=True)

    args = parser.parse_args(argv)
    block = render_install_block(
        macos_notarized=args.macos_notarized,
        windows_signed=args.windows_signed,
        prerelease=args.prerelease,
    )
    if args.cmd == "update":
        existing = args.existing.read_text(encoding="utf-8")
        result = merge_release_notes(existing, block)
    else:
        result = block

    if args.output is not None:
        args.output.write_text(result, encoding="utf-8")
    else:
        sys.stdout.write(result)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
