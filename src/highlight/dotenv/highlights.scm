; .env files, parsed with the bash grammar: keys, values, quoting and ${...} expansions.

(comment) @comment
"export" @keyword
(variable_assignment name: (variable_name) @property)
(variable_assignment "=" @operator)
(expansion ["${" "}"] @punctuation.special)
(simple_expansion "$" @punctuation.special)
(expansion (variable_name) @variable)
(simple_expansion (variable_name) @variable)
(command_substitution ["$(" ")"] @punctuation.special)
(number) @number
((word) @boolean
  (#any-of? @boolean "true" "false" "TRUE" "FALSE" "null"))
[(string) (raw_string) (ansi_c_string) (word) (string_content)] @string
