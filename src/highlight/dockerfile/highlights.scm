; Dockerfile (tree-sitter-containerfile). Adapted from its own query and Zed's. Shell commands
; in RUN/CMD/ENTRYPOINT are injected as bash (injections.scm).

(comment) @comment

[
  "FROM"
  "AS"
  "RUN"
  "CMD"
  "LABEL"
  "EXPOSE"
  "ENV"
  "ADD"
  "COPY"
  "ENTRYPOINT"
  "VOLUME"
  "USER"
  "WORKDIR"
  "ARG"
  "ONBUILD"
  "STOPSIGNAL"
  "HEALTHCHECK"
  "SHELL"
  "MAINTAINER"
  "CROSS_BUILD"
] @keyword

(image_spec name: (image_name) @type)
(image_spec (image_tag ":" @punctuation.delimiter))
(image_spec (image_digest "@" @punctuation.delimiter))
(image_tag) @constant
(image_digest) @constant
(image_alias) @variable

[(double_quoted_string) (single_quoted_string) (json_string)] @string
(heredoc_block) @string
[(heredoc_marker) (heredoc_end)] @string.special
(escape_sequence) @string.escape

(expansion ["$" "{" "}"] @punctuation.special)
(expansion (variable) @variable)
(expansion_operator) @operator

(arg_pair name: (unquoted_string) @property)
(env_pair name: (unquoted_string) @property)
(label_pair key: (_) @property)
(arg_pair default: (unquoted_string) @string)
(env_pair value: (unquoted_string) @string)
(label_pair value: (unquoted_string) @string)
(param ["--" "="] @attribute)
(param) @attribute
(mount_param) @attribute
(expose_port) @number
(line_continuation) @punctuation.special
"=" @operator
