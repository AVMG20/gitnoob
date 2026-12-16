; Everything outside `<?php ... ?>` is HTML. Combined: the text pieces are parsed as one HTML
; document, so a tag opened before a PHP block and closed after it still matches.
((text) @injection.content
  (#set! injection.language "html")
  (#set! injection.combined))
