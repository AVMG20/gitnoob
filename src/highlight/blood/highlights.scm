; Blood. The grammar (crates/blood-grammar) only knows words, strings, comments and calls, so the
; words are told apart here. As in the other queries the first pattern that matches wins, and one
; rooted at a parent beats one rooted at the word itself.

(doc_comment) @comment.doc
(comment) @comment

[(string) (raw_string) (char)] @string
(escape) @string.escape
(number) @number
(attribute ["@" "." (identifier)] @attribute)
; `test "name" { .. }`
(named (identifier) @keyword
  (#eq? @keyword "test"))

; Calls and types: `trim()`, `Vec<T>`, `.Some(x)`

(call (identifier) @keyword
  (#any-of? @keyword "assert" "catch" "continue" "fail" "fn" "if" "is" "loop" "match" "return"))
(call (identifier) @variant
  (#any-of? @variant "Some" "None" "Ok" "Err"))
(call (identifier) @type
  (#match? @type "^[A-Z]"))
(call (identifier) @function)

; `name:`

(label (identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9]*(_[A-Z0-9]+)+$"))
(label (identifier) @type
  (#match? @type "^[A-Z]"))
(label (identifier) @property)

; `.name`

(member (identifier) @variant
  (#any-of? @variant "Some" "None" "Ok" "Err"))
(member (identifier) @type
  (#match? @type "^[A-Z]"))
(member (identifier) @property)

; Other words

((identifier) @type.builtin
  (#any-of? @type.builtin
    "bool" "str" "i8" "i16" "i32" "i64" "u8" "u16" "u32" "u64" "f32" "f64"))
((identifier) @boolean
  (#any-of? @boolean "true" "false"))
((identifier) @keyword
  (#any-of? @keyword
    "assert" "break" "catch" "const" "continue" "defer" "else" "ensures" "enum" "errdefer" "extern"
    "fail" "fails" "fn" "for" "from" "if" "impl" "in" "is" "let" "linear" "loop" "match" "move" "mut"
    "namespace" "needs" "priv" "provide" "pub" "requires" "return" "struct" "trait" "try" "type"
    "view" "where"))
((identifier) @variable.special
  (#eq? @variable.special "self"))
((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9]*(_[A-Z0-9]+)+$"))
((identifier) @type
  (#match? @type "^[A-Z]"))
(identifier) @variable

(operator) @operator
["{" "}" (bracket)] @punctuation.bracket
["." (punctuation)] @punctuation.delimiter
