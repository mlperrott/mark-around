# Lossless save: the file's bytes are the document

Saving a Document must reproduce all Untouched Text byte for byte, including line endings, BOM, trailing whitespace and the final newline. Opening and saving with no edits gives an identical file. The editor therefore edits text in place and never re-serializes the document from a parsed tree. The one deliberate exception is tables: a Cell Edit rewrites only that cell's row, keeping the existing padding style where it can, and a Structural Table Edit (adding, deleting or moving a row or column, or changing alignment) rewrites the whole table in padded GFM form. Users open files that other tools and people own (READMEs in Git repos, shared docs), so any unrequested reformatting shows up as diff noise and breaks trust.

## Consequences

- Features that would be easier as "parse, then pretty-print" (HTML paste, Clear Formatting, list renumbering) must produce minimal text edits instead.
- Syntax outside the Dialect is preserved as literal text, never normalized.
