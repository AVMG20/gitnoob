; JSX, appended to ../typescript/highlights.scm for TSX and JavaScript. Adapted from Zed.
; Lowercase names are HTML tags, the rest are components.

(jsx_opening_element name: (identifier) @tag
  (#match? @tag "^[a-z][^.]*$"))
(jsx_closing_element name: (identifier) @tag
  (#match? @tag "^[a-z][^.]*$"))
(jsx_self_closing_element name: (identifier) @tag
  (#match? @tag "^[a-z][^.]*$"))
(jsx_opening_element name: (identifier) @type)
(jsx_closing_element name: (identifier) @type)
(jsx_self_closing_element name: (identifier) @type)
(jsx_opening_element name: (member_expression) @type)
(jsx_closing_element name: (member_expression) @type)
(jsx_self_closing_element name: (member_expression) @type)

(jsx_attribute (property_identifier) @attribute)
(jsx_attribute "=" @punctuation.delimiter)
(jsx_opening_element ["<" ">"] @punctuation.bracket)
(jsx_closing_element ["</" ">"] @punctuation.bracket)
(jsx_self_closing_element ["<" "/>"] @punctuation.bracket)
(jsx_expression ["{" "}"] @punctuation.special)
(html_character_reference) @string.special
