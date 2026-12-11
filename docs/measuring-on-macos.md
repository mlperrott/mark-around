# Measuring on macOS

How to measure startup time, memory or drawing on a Mac, so that results are comparable between versions. The v0.1.3 memory investigation lost a full run to the first trap below.

## Before you start

- **The screen must be unlocked and awake.** macOS hides every window while it is locked, and GPUI then stops drawing after the first frames. Memory, drawable counts and screenshots taken while locked do not show what a user sees. Check that `CGWindowListCopyWindowInfo` lists the app's window as on-screen before you trust a number.
- **Screenshots: the MarkAround window only.** Use `screencapture -x -l <windowid>`. Never capture the full screen: other apps may show credentials.
- **Leave the user's install alone.** Copy each build's `.app` to `/tmp/bench/<version>/` with `ditto` and run it from there. This keeps `/Applications/MarkAround.app` untouched and takes DMG mounting and Gatekeeper out of the timing. Discard the first launch after copying, because Gatekeeper checks it.
- **Leave the user's state alone.** Back up `~/Library/Application Support/MarkAround` (settings and the recovery journal) before you start, and restore it when you finish.

## Method

- Open the same Document in every run. A good one has a fenced block in several languages, plus a list and a quote, so highlighting runs.
- Measure 8 s after the window first appears. Run `footprint -v <pid>`; take the total, the IOSurface share and the `Malloc Large` regions. `ps -o rss` also counts clean code pages, so it grows with binary size alone.
- Alternate the versions being compared, 3–5 runs each, and report the median and the range.
- Quit each instance with SIGTERM, not Cmd-Q, so the keystroke cannot reach another app.

## What is normal

- **Two drawables.** A visible window holds two full-window `CAMetalLayer Display Drawable` IOSurfaces (GPUI allows up to three). v0.1.2 holds two as well. One drawable means the window was hidden.
- **A stale drawable after resizing.** After a resize, the old full-size drawable stays alongside the new one, in every version.
- **Freed blocks still counted.** macOS malloc keeps large freed blocks cached, and they still count in `footprint`. `vmmap` shows them as "Malloc Large (empty)". To find where one was allocated, run with `MallocStackLogging=1` and use `malloc_history <pid> -allBySize`.

## Reference numbers (v0.1.4, 2940×1602 window, one Document open)

Startup is about 212 ms to the first window, as in v0.1.2. The `footprint` total is about 71 MB: two drawables of about 18 MiB each, malloc of about 18 MB, and no `Malloc Large`.
