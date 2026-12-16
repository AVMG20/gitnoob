; Go. Adapted from Zed's query.
;
; Priority in gpui-component: for the same node the first pattern wins, and a pattern rooted
; at an ancestor beats one rooted at the node itself. Specific patterns first, catch-alls last.

; Comments

((comment) @preproc
  (#match? @preproc "^//(go:|line |export |\\s*\\+build)"))
(comment) @comment

; Literals

[(interpreted_string_literal) (raw_string_literal) (rune_literal)] @string
(escape_sequence) @string.escape
[(int_literal) (float_literal) (imaginary_literal)] @number
[(true) (false)] @boolean
[(nil) (iota)] @constant.builtin

; Functions

(function_declaration name: (identifier) @function)
(method_declaration name: (field_identifier) @function.method)
(method_elem name: (field_identifier) @function.method)
((call_expression function: (identifier) @function.builtin)
  (#any-of? @function.builtin
    "append" "cap" "clear" "close" "complex" "copy" "delete" "imag" "len" "make" "max" "min"
    "new" "panic" "print" "println" "real" "recover"))
(call_expression function: (identifier) @function)
(call_expression function: (selector_expression field: (field_identifier) @function.method))
(call_expression function: (parenthesized_expression (identifier) @function))

; Parameters

(parameter_declaration name: (identifier) @variable.parameter)
(variadic_parameter_declaration name: (identifier) @variable.parameter)
(type_parameter_declaration name: (identifier) @type)

; Types

((type_identifier) @type.builtin
  (#any-of? @type.builtin
    "any" "bool" "byte" "comparable" "complex64" "complex128" "error" "float32" "float64"
    "int" "int8" "int16" "int32" "int64" "rune" "string" "uint" "uint8" "uint16" "uint32"
    "uint64" "uintptr"))
(type_identifier) @type

; Names

(package_clause (package_identifier) @namespace)
(package_identifier) @namespace
; A package used in an expression parses as a plain identifier; the common standard ones are
; recognised by name.
(selector_expression
  operand: (identifier) @namespace
  (#any-of? @namespace
    "bufio" "bytes" "context" "errors" "filepath" "fmt" "http" "io" "json" "log" "math" "os"
    "path" "reflect" "regexp" "slices" "sort" "strconv" "strings" "sync" "time" "maps" "slog"
    "atomic" "exec" "url" "utf8" "rand" "sql" "testing"))
(import_spec name: (package_identifier) @namespace)
(field_identifier) @property
(keyed_element . (literal_element (identifier) @property))
(label_name) @label
(const_spec name: (identifier) @constant)
((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]+$"))
((identifier) @variable.special
  (#eq? @variable.special "_"))
(identifier) @variable

; Keywords

[
  "break"
  "case"
  "chan"
  "const"
  "continue"
  "default"
  "defer"
  "else"
  "fallthrough"
  "for"
  "func"
  "go"
  "goto"
  "if"
  "import"
  "interface"
  "map"
  "package"
  "range"
  "return"
  "select"
  "struct"
  "switch"
  "type"
  "var"
] @keyword

; Operators and punctuation

[
  "--"
  "-"
  "-="
  ":="
  "!"
  "!="
  "..."
  "*"
  "*="
  "/"
  "/="
  "&"
  "&&"
  "&="
  "&^"
  "&^="
  "%"
  "%="
  "^"
  "^="
  "+"
  "++"
  "+="
  "<-"
  "<"
  "<<"
  "<<="
  "<="
  "="
  "=="
  ">"
  ">="
  ">>"
  ">>="
  "|"
  "|="
  "||"
  "~"
] @operator

["(" ")" "{" "}" "[" "]"] @punctuation.bracket
[";" "." "," ":"] @punctuation.delimiter
