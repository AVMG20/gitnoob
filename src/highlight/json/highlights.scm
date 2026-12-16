; JSON. Keys are properties so they stand apart from string values.

(comment) @comment
(pair key: (string) @property)
(string) @string
(escape_sequence) @string.escape
(number) @number
[(true) (false)] @boolean
(null) @constant.builtin
["," ":"] @punctuation.delimiter
["{" "}" "[" "]"] @punctuation.bracket
