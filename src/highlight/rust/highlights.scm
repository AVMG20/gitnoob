; Rust. Adapted from Zed's query.
;
; Priority in gpui-component: for the same node the first pattern wins, and a pattern rooted
; at an ancestor beats one rooted at the node itself. Specific patterns first, catch-alls last.

; Comments

((line_comment) @comment.doc
  (#match? @comment.doc "^//[/!]"))
((block_comment) @comment.doc
  (#match? @comment.doc "^/\\*[*!]"))
[(line_comment) (block_comment)] @comment

; Literals

[(string_literal) (raw_string_literal) (char_literal)] @string
(escape_sequence) @string.escape
[(integer_literal) (float_literal)] @number
(boolean_literal) @boolean

; Attributes: #[derive(Debug)], #![allow(x)]

(attribute_item "#" @attribute)
(inner_attribute_item ["#" "!"] @attribute)
(attribute [(identifier) @attribute (scoped_identifier name: (identifier) @attribute)])
(attribute (token_tree (identifier) @attribute
  (#match? @attribute "^[a-z0-9_]*$")))

; Macros

(macro_invocation macro: (identifier) @function.macro)
(macro_invocation macro: (scoped_identifier name: (identifier) @function.macro))
(macro_invocation "!" @function.macro)
(macro_definition name: (identifier) @function.macro)
"macro_rules!" @keyword
(metavariable) @variable
(fragment_specifier) @type

; Lifetimes and labels

(lifetime ["'" (identifier)] @label)
(label ["'" (identifier)] @label)

; Functions

(function_item name: (identifier) @function)
(function_signature_item name: (identifier) @function)
(call_expression function: (identifier) @variant
  (#any-of? @variant "Some" "Ok" "Err"))
(call_expression function: (identifier) @type
  (#match? @type "^[A-Z]"))
(call_expression function: (identifier) @function)
(call_expression function: (field_expression field: (field_identifier) @function.method))
(call_expression function: (scoped_identifier name: (identifier) @function
  (#match? @function "^[a-z_]")))
(generic_function function: (identifier) @function)
(generic_function function: (field_expression field: (field_identifier) @function.method))
(generic_function function: (scoped_identifier name: (identifier) @function))

; Parameters

(parameter pattern: (identifier) @variable.parameter)
(parameter pattern: (_ (identifier) @variable.parameter))
(closure_parameters (identifier) @variable.parameter)
(closure_parameters (_ (identifier) @variable.parameter))

; Types

(primitive_type) @type.builtin
(type_identifier) @type
(enum_variant name: (identifier) @variant)
(scoped_identifier path: (identifier) @type name: (identifier) @variant
  (#match? @type "^[A-Z]")
  (#match? @variant "^[A-Z][a-z]"))
(struct_pattern type: (scoped_type_identifier path: (identifier) @type name: (type_identifier) @variant
  (#match? @type "^[A-Z]")))
(struct_expression name: (scoped_type_identifier path: (identifier) @type name: (type_identifier) @variant
  (#match? @type "^[A-Z]")))
(scoped_type_identifier path: (identifier) @type
  (#match? @type "^[A-Z]"))
(scoped_type_identifier path: (identifier) @namespace)
(scoped_type_identifier path: (scoped_identifier name: (identifier) @namespace))
(scoped_identifier path: (scoped_identifier name: (identifier) @namespace))
(scoped_use_list path: (scoped_identifier name: (identifier) @namespace))
(scoped_identifier path: (identifier) @namespace
  (#match? @namespace "^[a-z_]"))
(scoped_use_list path: (identifier) @namespace)
(use_as_clause path: (identifier) @namespace)
(mod_item name: (identifier) @namespace)
[(crate) (super)] @keyword
(self) @variable.special

; Fields

(field_identifier) @property
(shorthand_field_identifier) @property

; Catch-alls

((identifier) @constant
  (#match? @constant "^_*[A-Z][A-Z0-9_]+$"))
((identifier) @variant
  (#any-of? @variant "Some" "None" "Ok" "Err"))
((identifier) @type
  (#match? @type "^[A-Z]"))
(identifier) @variable

; Keywords

[
  "as"
  "async"
  "await"
  "break"
  "const"
  "continue"
  "default"
  "dyn"
  "else"
  "enum"
  "extern"
  "fn"
  "for"
  "if"
  "impl"
  "in"
  "let"
  "loop"
  "match"
  "mod"
  "move"
  "pub"
  "raw"
  "ref"
  "return"
  "static"
  "struct"
  "trait"
  "type"
  "union"
  "unsafe"
  "use"
  "where"
  "while"
  "yield"
  (mutable_specifier)
] @keyword

; Operators and punctuation

[
  "!="
  "%"
  "%="
  "&"
  "&="
  "&&"
  "*"
  "*="
  "+"
  "+="
  "-"
  "-="
  "->"
  ".."
  "..="
  "..."
  "/="
  "<<"
  "<<="
  "<"
  "<="
  "="
  "=="
  "=>"
  ">"
  ">="
  ">>"
  ">>="
  "@"
  "^"
  "^="
  "|"
  "|="
  "||"
  "?"
] @operator
(unary_expression "!" @operator)
; Not a bare "/": doc comments start with that token too.
(binary_expression "/" @operator)

["(" ")" "{" "}" "[" "]"] @punctuation.bracket
["." ";" "," "::" ":"] @punctuation.delimiter
