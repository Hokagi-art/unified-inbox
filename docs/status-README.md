# Status document

`status-2026-12-23.ar.html` is the source of the Arabic status document, and the PDF beside it is what
was rendered from it with headless Chrome. It has three parts on purpose: what runs today, what is
designed and agreed but not built, and what is deferred with the reason.

Regenerate the PDF after editing the HTML:

    google-chrome --headless=new --disable-gpu --no-pdf-header-footer \
      --print-to-pdf=docs/status-2026-12-23.ar.pdf docs/status-2026-12-23.ar.html

A later version gets a new date in the filename and a new date line at the top, so two versions can be
told apart. Nothing moves from part two to part one until it has actually been run.
