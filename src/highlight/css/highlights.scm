; CSS. Adapted from Zed's query.
;
; For the same node the first pattern wins, so the custom-property and attribute-selector
; cases come before the general ones.

(comment) @comment

; Selectors

[(tag_name) (nesting_selector) (universal_selector)] @tag
(class_name) @type
(id_selector "#" @function)
(id_name) @function
(pseudo_class_selector ":" @keyword (class_name) @keyword)
(pseudo_element_selector "::" @keyword (tag_name) @keyword)
(attribute_name) @attribute
(attribute_selector (plain_value) @string)
(namespace_name) @namespace

; Declarations

((property_name) @variable
  (#match? @variable "^--"))
(property_name) @property
(feature_name) @property
((plain_value) @variable
  (#match? @variable "^--"))
(plain_value) @constant
(keyframes_name) @function
(keyword_query) @constant
(function_name) @function
(important) @keyword
(string_value) @string
(color_value) @number
[(integer_value) (float_value)] @number
(unit) @number

; At-rules

[
  "@media"
  "@import"
  "@charset"
  "@namespace"
  "@supports"
  "@keyframes"
  (at_keyword)
  (to)
  (from)
] @keyword
["and" "or" "not" "only"] @keyword

; Operators and punctuation

["~" ">" "+" "-" "|" "*" "/" "=" "^=" "|=" "~=" "$=" "*="] @operator
["," ":" "." "::" ";"] @punctuation.delimiter
["{" ")" "(" "}" "[" "]"] @punctuation.bracket
