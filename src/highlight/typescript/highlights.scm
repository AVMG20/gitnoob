; JavaScript and TypeScript (tree-sitter-typescript grammar, which JavaScript uses too, like in
; Zed). Adapted from Zed's queries. JSX lives in ../javascript/jsx.scm.
;
; Priority in gpui-component: for the same node the first pattern wins, and a pattern rooted
; at an ancestor beats one rooted at the node itself. Specific patterns first, catch-alls last.

; Comments

((comment) @comment.doc
  (#match? @comment.doc "^/\\*\\*"))
(comment) @comment
(hash_bang_line) @comment

; Strings

(string) @string
((template_string) @string
  (#set! highlight.allow-overlap))
(template_substitution ["${" "}"] @punctuation.special)
(escape_sequence) @string.escape
(regex) @string.regex

; Literals

(number) @number
[(true) (false)] @boolean
[(null) (undefined)] @constant.builtin
[(this) (super)] @variable.special

; Decorators

(decorator
  "@" @attribute
  [(identifier) @attribute (member_expression) @attribute (call_expression function: (_) @attribute)])

; Definitions

(function_declaration name: (identifier) @function)
(function_expression name: (identifier) @function)
(generator_function_declaration name: (identifier) @function)
(function_signature name: (identifier) @function)
(method_definition name: [(property_identifier) (private_property_identifier)] @function.method)
(method_signature name: [(property_identifier) (private_property_identifier)] @function.method)
(abstract_method_signature name: [(property_identifier) (private_property_identifier)] @function.method)
(pair
  key: (property_identifier) @function.method
  value: [(function_expression) (arrow_function)])
(variable_declarator
  name: (identifier) @function
  value: [(function_expression) (arrow_function)])

; Calls

(call_expression
  function: [
    (identifier) @function
    (member_expression property: [(property_identifier) (private_property_identifier)] @function.method)
  ])
(new_expression
  constructor: [(identifier) @type (member_expression property: (property_identifier) @type)])

; Parameters

(required_parameter
  pattern: [
    (identifier) @variable.parameter
    (_ [(identifier) (shorthand_property_identifier_pattern)] @variable.parameter)
    (_ (assignment_pattern left: (identifier) @variable.parameter))
    (_ (object_assignment_pattern left: (shorthand_property_identifier_pattern) @variable.parameter))
  ])
(optional_parameter
  pattern: [
    (identifier) @variable.parameter
    (_ [(identifier) (shorthand_property_identifier_pattern)] @variable.parameter)
  ])
(arrow_function parameter: (identifier) @variable.parameter)
(catch_clause parameter: (identifier) @variable.parameter)
(index_signature name: (identifier) @variable.parameter)

; Types

(predefined_type) @type.builtin
(type_identifier) @type
(class_declaration name: (type_identifier) @type)
(abstract_class_declaration name: (type_identifier) @type)
(class name: (type_identifier) @type)
(extends_clause value: (identifier) @type)
(nested_type_identifier module: (identifier) @namespace)
(internal_module name: (identifier) @namespace)
(enum_declaration name: (identifier) @type)
(enum_body name: (property_identifier) @variant)
(enum_assignment name: (property_identifier) @variant)
(import_specifier name: (identifier) @type
  (#match? @type "^[A-Z][a-z]"))
(namespace_import (identifier) @namespace)
(type_predicate name: (identifier) @variable.parameter)

; Properties

(member_expression
  object: (identifier) @type
  property: (property_identifier) @variant
  (#match? @type "^[A-Z][a-z]")
  (#match? @variant "^[A-Z][a-z]"))
(property_identifier) @property
(private_property_identifier) @property
(shorthand_property_identifier) @property
(shorthand_property_identifier_pattern) @variable

; Catch-alls

([(identifier) (shorthand_property_identifier)] @constant
  (#match? @constant "^_*[A-Z][A-Z0-9_]+$"))
((identifier) @type
  (#match? @type "^[A-Z][a-z][A-Za-z0-9]*$"))
((identifier) @constant.builtin
  (#any-of? @constant.builtin "NaN" "Infinity"))
(identifier) @variable

; Keywords

[
  "abstract"
  "accessor"
  "as"
  "assert"
  "asserts"
  "async"
  "await"
  "break"
  "case"
  "catch"
  "class"
  "const"
  "continue"
  "debugger"
  "declare"
  "default"
  "delete"
  "do"
  "else"
  "enum"
  "export"
  "extends"
  "finally"
  "for"
  "from"
  "function"
  "get"
  "if"
  "implements"
  "import"
  "in"
  "infer"
  "instanceof"
  "interface"
  "is"
  "keyof"
  "let"
  "module"
  "namespace"
  "new"
  "of"
  "override"
  "private"
  "protected"
  "public"
  "readonly"
  "return"
  "satisfies"
  "set"
  "static"
  "switch"
  "target"
  "throw"
  "try"
  "type"
  "typeof"
  "using"
  "var"
  "void"
  "while"
  "with"
  "yield"
] @keyword

; Operators and punctuation

[
  "-"
  "--"
  "-="
  "+"
  "++"
  "+="
  "*"
  "*="
  "**"
  "**="
  "/"
  "/="
  "%"
  "%="
  "<"
  "<="
  "<<"
  "<<="
  "="
  "=="
  "==="
  "!"
  "!="
  "!=="
  "=>"
  ">"
  ">="
  ">>"
  ">>="
  ">>>"
  ">>>="
  "~"
  "^"
  "&"
  "|"
  "^="
  "&="
  "|="
  "&&"
  "||"
  "??"
  "&&="
  "||="
  "??="
  "..."
] @operator
(ternary_expression ":" @operator)
"?" @operator

["(" ")" "[" "]" "{" "}"] @punctuation.bracket
(type_arguments ["<" ">"] @punctuation.bracket)
(type_parameters ["<" ">"] @punctuation.bracket)
[";" "?." "." "," ":"] @punctuation.delimiter
