# pulldown-cmark defines document structure; tree-sitter only highlights code

The Dialect is "what GitHub renders" (GFM plus alerts, footnotes and math). Live Preview must agree with GitHub, so document structure comes from pulldown-cmark, which is spec-compliant, covers the whole Dialect, and reports a byte range for every element. It is not incremental, so we reparse from the edited top-level block to the next stable block boundary, with a full reparse in the background as a safety net. tree-sitter is used only to highlight fenced code blocks, with grammars loaded lazily.

## Considered Options

- **tree-sitter-md for everything** (the PRD's original plan, and what Zed uses for its editor): incremental, but its own README warns against using it where correctness matters, it lacks footnotes, and it diverges from the spec on inline edge cases. Zed itself renders Markdown with pulldown-cmark.
- **comrak / markdown-rs**: spec-compliant, but they give line/column positions or a heavier AST, which fits a byte-offset editor less well.
