; PHP. Adapted from Zed's PHP extension and the tree-sitter-php queries.
;
; Priority in gpui-component: for the same node the first pattern wins, and a pattern rooted
; at an ancestor beats one rooted at the node itself. So specific patterns come first and the
; catch-alls (`(name)`, `(variable_name)`) last. Containers that hold other highlighted nodes
; (strings with interpolation) set `highlight.allow-overlap` so their children still show.

(php_tag) @tag
(php_end_tag) @tag

; Comments

((comment) @comment.doc
  (#match? @comment.doc "^/\\*\\*"))
(comment) @comment

; Strings

((encapsed_string) @string
  (#set! highlight.allow-overlap))
((heredoc) @string
  (#set! highlight.allow-overlap))
(nowdoc) @string
(string) @string
(string_content) @string
(escape_sequence) @string.escape
[(heredoc_start) (heredoc_end)] @string.special
(encapsed_string ["{" "}"] @punctuation.special)
(heredoc_body ["{" "}"] @punctuation.special)

; Literals

(boolean) @boolean
(null) @constant.builtin
(integer) @number
(float) @number

; Attributes: #[Route('/x')]

(attribute_group ["#[" "]"] @attribute)
(attribute (name) @attribute)
(attribute (qualified_name (name) @attribute))

; Variables

((variable_name) @variable.special
  (#eq? @variable.special "$this"))
(property_element (variable_name) @property)
(simple_parameter name: (variable_name) @variable.parameter)
(variadic_parameter name: (variable_name) @variable.parameter)
(property_promotion_parameter name: (variable_name) @variable.parameter)
(argument name: (name) @variable.parameter)

; Members

(member_access_expression name: (name) @property)
(nullsafe_member_access_expression name: (name) @property)
(scoped_property_access_expression
  scope: [(name) @type (qualified_name (name) @type) (_)]
  name: (variable_name) @property)
(member_call_expression name: (name) @function.method)
(nullsafe_member_call_expression name: (name) @function.method)
(scoped_call_expression
  scope: [(name) @type (qualified_name (name) @type) (_)]
  name: (name) @function.method)

; Class constants and enum cases: Foo::BAR, TaskType::Delivery, Foo::class

(class_constant_access_expression (_) "::" (name) @keyword
  (#eq? @keyword "class"))
(class_constant_access_expression (_) "::" (name) @constant
  (#match? @constant "^_?[A-Z][A-Z0-9_]*$"))
(class_constant_access_expression (_) "::" (name) @variant)
(class_constant_access_expression . [(name) @type (qualified_name (name) @type)])
(enum_case name: (name) @variant)
(const_element (name) @constant)

; Functions

(function_definition name: (name) @function)
(method_declaration name: (name) @function.method)
(function_call_expression
  function: [(name) @function (qualified_name (name) @function) (relative_name (name) @function)])

; Types

(primitive_type) @type.builtin
(cast_type) @type.builtin
(named_type (name) @type)
(named_type (qualified_name (name) @type))
(class_declaration name: (name) @type)
(interface_declaration name: (name) @type)
(trait_declaration name: (name) @type)
(enum_declaration name: (name) @type)
(base_clause (name) @type)
(base_clause (qualified_name (name) @type))
(class_interface_clause (name) @type)
(class_interface_clause (qualified_name (name) @type))
(object_creation_expression [(name) @type (qualified_name (name) @type)])
(use_declaration (name) @type)
(use_declaration (qualified_name (name) @type))
(namespace_use_clause (name) @type)
(namespace_use_clause (qualified_name (name) @type))

; Namespaces

(namespace_name (name) @namespace)

; Catch-alls

((name) @constant.builtin
  (#match? @constant.builtin "^__[A-Z][A-Z0-9_]+__$"))
((name) @constant
  (#match? @constant "^_?[A-Z][A-Z0-9_]+$"))
; Left-over PascalCase names are class references (`$x instanceof Foo` and the like).
; Matching `instanceof` itself makes the query much slower to compile.
((name) @type
  (#match? @type "^[A-Z][a-z]"))
(variable_name) @variable

; Keywords

[
  "abstract"
  "and"
  "array"
  "as"
  "break"
  "case"
  "catch"
  "class"
  "clone"
  "const"
  "continue"
  "declare"
  "default"
  "do"
  "echo"
  "else"
  "elseif"
  "enddeclare"
  "endfor"
  "endforeach"
  "endif"
  "endswitch"
  "endwhile"
  "enum"
  "exit"
  "extends"
  "final"
  "finally"
  "fn"
  "for"
  "foreach"
  "function"
  "global"
  "goto"
  "if"
  "implements"
  "include"
  "include_once"
  "instanceof"
  "insteadof"
  "interface"
  "list"
  "match"
  "namespace"
  "new"
  "or"
  "parent"
  "print"
  "private"
  "protected"
  "public"
  "readonly"
  "require"
  "require_once"
  "return"
  "self"
  "static"
  "switch"
  "throw"
  "trait"
  "try"
  "unset"
  "use"
  "while"
  "xor"
  "yield"
  "yield from"
] @keyword

; Operators and punctuation

[
  "="
  "+="
  "-="
  "*="
  "/="
  "%="
  "**="
  ".="
  "??="
  "&="
  "|="
  "^="
  "<<="
  ">>="
  "+"
  "-"
  "*"
  "/"
  "%"
  "**"
  "."
  "=="
  "!="
  "<>"
  "==="
  "!=="
  "<"
  ">"
  "<="
  ">="
  "<=>"
  "&&"
  "||"
  "!"
  "??"
  "?"
  "&"
  "|"
  "^"
  "~"
  "<<"
  ">>"
  "++"
  "--"
  "@"
  "=>"
  "|>"
  "..."
] @operator

["(" ")" "[" "]" "{" "}"] @punctuation.bracket
[";" "," ":" "::" "->" "?->" "\\"] @punctuation.delimiter
