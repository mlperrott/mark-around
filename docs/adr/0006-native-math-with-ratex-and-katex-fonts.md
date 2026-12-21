# Math is drawn natively with RaTeX, in KaTeX's fonts

Math (`$…$`, `$$…$$`) is laid out by RaTeX, a pure-Rust port of KaTeX, and filled as pixels with skrifa and tiny-skia, which the app already draws SVG images with. This happens in a GPUI-free crate, `markaround-math`. GitHub runs MathJax in the browser, and most editors run KaTeX there. We can't, for the reasons in [ADR-0005](0005-native-mermaid-rendering-with-merman.md): a webview or a JavaScript engine breaks the startup and size goals.

RaTeX's layout uses KaTeX's own font metrics, so it needs KaTeX's own fonts: about 0.5 MB, embedded in the binary. They are licensed under the SIL Open Font License 1.1, which is neither permissive in the sense of our dependency rule nor MPL-2.0. **The rule gets one exception, for these fonts alone.** The OFL allows bundling them with any software, as long as they are not sold by themselves, keep their notices, and are not changed under their reserved names. It does not reach the code around them. So:

- `deny.toml` allows `OFL-1.1` for the crate `ratex-katex-fonts` only, and `packaging/licenses/about.toml` does the same. The crate declares only its code's licence (MIT), so both files say what it holds.
- The fonts ship unmodified. Do not subset or convert them: that makes a Modified Version, which may not keep the KaTeX names.
- The About dialog's licence list carries the OFL's text and the fonts' copyright notice.
- merman's bundled fonts stay left out (ADR-0005), and any other OFL dependency needs its own decision.

The RaTeX crates are pinned to an exact version and upgraded together. Every drawing runs on a thread of its own with a deep stack, a deadline and a cap on its source and its pixels, because a Document's TeX is not trusted and RaTeX is not promised to be panic-free. As with Diagrams, a panic there is one formula's error, which relies on `panic = "unwind"` in the dist profile.

What math is comes from pulldown-cmark (ADR-0003), so math with unbalanced braces is text. Math RaTeX cannot lay out, or that uses a character KaTeX's fonts lack (Chinese, say), shows as its source: a gap in a formula is worse than its TeX. mhchem's chemistry (`\ce`) is left out. A ```` ```math ```` block, which GitHub also draws, is still a code block.

## Considered Options

- **KaTeX or MathJax in a webview or embedded JS engine**: best fidelity, but rejected for size and startup.
- **Keep showing the source**: no dependency and no exception, but the Dialect promises math as GitHub renders it.
- **RaTeX with a permissively licensed font**: rejected; the glyphs and the metrics the layout uses would not match, and good math fonts (Latin Modern, STIX Two) are not permissively licensed either.
