; HTML.

(comment) @comment
(doctype) @tag.doctype
(tag_name) @tag
(erroneous_end_tag_name) @tag
(attribute_name) @attribute
(quoted_attribute_value) @string
(attribute_value) @string
(entity) @string.special
(attribute "=" @punctuation.delimiter)
["<" ">" "</" "/>" "<!"] @punctuation.bracket
