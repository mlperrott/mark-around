; Kotlin highlights for tree-sitter-kotlin-ng, whose crate ships no
; queries. Written for MarkAround; node names from its node-types.json.

[
  (line_comment)
  (block_comment)
  (shebang)
] @comment

[
  (string_literal)
  (multiline_string_literal)
  (character_literal)
] @string

(escape_sequence) @escape

(interpolation
  ["$" "${" "}"] @punctuation.special)

[
  (number_literal)
  (float_literal)
] @number

(annotation) @attribute

(function_declaration
  name: (identifier) @function)

(call_expression
  (identifier) @function)

(call_expression
  (navigation_expression
    (identifier) @function .))

(user_type
  (identifier) @type)

(class_declaration
  name: (identifier) @type)

(object_declaration
  name: (identifier) @type)

(type_alias
  type: (identifier) @type)

(package_header
  (qualified_identifier) @module)

(import
  (qualified_identifier) @module)

(this_expression) @variable.builtin
(super_expression) @variable.builtin

[
  "abstract" "actual" "annotation" "as" "as?" "by" "catch" "class"
  "companion" "const" "constructor" "crossinline" "data" "delegate" "do"
  "dynamic" "else" "enum" "expect" "external" "field" "file" "final"
  "finally" "for" "fun" "get" "if" "import" "in" "!in" "infix" "init"
  "inline" "inner" "interface" "internal" "is" "!is" "lateinit" "noinline"
  "object" "open" "operator" "out" "override" "package" "param" "private"
  "property" "protected" "public" "receiver" "return" "return@" "sealed"
  "set" "setparam" "super@" "suspend" "tailrec" "this@" "throw" "try"
  "typealias" "val" "value" "var" "vararg" "when" "where" "while"
] @keyword

[
  "!" "!!" "!=" "!==" "%" "%=" "&&" "*" "*=" "+" "++" "+=" "-" "--" "-="
  "->" ".." "..<" "/" "/=" "<" "<=" "=" "==" "===" ">" ">=" "?:" "?." "||"
  "::"
] @operator

["(" ")" "[" "]" "{" "}"] @punctuation.bracket
["," "." ":" ";"] @punctuation.delimiter
