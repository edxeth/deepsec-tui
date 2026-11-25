# Design prototype

`DESIGN.md` and the program are the authority for how deepsec-tui looks and behaves. The files in this folder show the design before the build corrected it, and they were not updated afterwards: labels, wording, flows and some layouts differ from the program (`DESIGN.md` §11 lists the corrections).

What they are for:

- `prototype.html` draws every screen from one data set, so a layout idea can be tried at several sizes and in the ASCII glyph set before it is built. Open it in a browser.
- `dump-screens.mjs` writes the plain-text renderings in `screens/` from the prototype and checks them for cut or overflowing text (`node docs/design/dump-screens.mjs --check`).
- `screens/` holds those renderings (`<nn>-<state>.<w>x<h>.txt`), the reference the look review of 2026-11-24 used.

They also predate the clean-up of the screens and the guidance work of 2026-11-25: they still show things the program no longer has: the `free` tags, the `(default)` marks, the breadcrumb header, the resume from Past runs and the run view, the Workspace and about boxes on Home, and none of the top block, the hints list, the trust dialog, the recipes or the guide (`DESIGN.md` §8.1, §8.12 to §8.14 and §11 describe those). They are kept only as the record of the look review and are not to be updated; when nothing refers to them any more, the folder can be deleted.

To see what the program draws today, run it, or read the golden clip test and the screen tests under `src/app/`.
