; Diff highlights, written for MarkAround: tree-sitter-diff's own query
; gives added and removed lines string and keyword colours.

[(addition) (new_file)] @diff.plus
[(deletion) (old_file)] @diff.minus
(commit) @constant
(location) @attribute
(command) @keyword
