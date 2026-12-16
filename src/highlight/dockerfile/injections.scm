; Each shell command is its own bash document (not combined: that would fuse the last word of
; one RUN with the first of the next).
((shell_command) @injection.content
  (#set! injection.language "bash"))
((run_instruction
  (heredoc_block
    (heredoc_content) @injection.content))
  (#set! injection.language "bash"))
