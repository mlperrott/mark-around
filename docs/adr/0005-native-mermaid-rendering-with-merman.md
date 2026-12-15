# Mermaid Diagrams are drawn natively with merman, not mermaid.js

Diagrams (```` ```mermaid ```` blocks) are turned into SVG by merman, a pure-Rust port of Mermaid. This happens in a GPUI-free crate, `markaround-mermaid`. The app rasterises that SVG with resvg, the same way it draws SVG images. GitHub, every Electron editor, and the reference implementation all run mermaid.js in a browser. We can't: running it needs a DOM that can measure text, which means a webview or V8 plus jsdom (tens of MB, slower startup), or mermaid-cli (Node plus Chromium, about 3 s per diagram). Either breaks the startup and size goals. merman is checked against mermaid.js's own output, and Zed, another GPUI editor, adopted it in 2026 after a lower-fidelity Rust renderer drew complaints.

merman is pinned to an exact version and built with `default-features = false` and `all-diagrams`, `svg`, `layout-dagre` and `layout-cytoscape`. Its ELK layout is EPL-2.0 and its bundled fonts are OFL, so both are left out: `layout: elk` falls back to dagre. Every render runs off the UI thread, with a deadline and inside `catch_unwind`, because merman is not panic-free. Diagrams will not match GitHub pixel for pixel, and syntax newer than merman's target Mermaid version shows as an error until we upgrade. Each upgrade is checked with snapshot tests.

## Considered Options

- **mermaid.js in a webview or embedded JS engine**: best fidelity, but rejected for size, startup and the need for a DOM.
- **mermaid-cli (mmdc)**: rejected; Node plus headless Chromium, and seconds per diagram.
- **mermaid-rs-renderer**: MIT, fewer dependencies and fast, but rejected for poorer fidelity (edges not connecting, missing labels), which is why Zed left it.
