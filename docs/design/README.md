# Design prototype

`DESIGN.md` and the program are the authority for how deepsec-tui looks and behaves. The files in this folder show the design before the build corrected it, and they were not updated afterwards: labels, wording, flows and some layouts differ from the program (`DESIGN.md` §11 lists the corrections).

What they are for:

- `prototype.html` draws every screen from one data set, so a layout idea can be tried at several sizes and in the ASCII glyph set before it is built. Open it in a browser.
- `dump-screens.mjs` writes the plain-text renderings in `screens/` from the prototype and checks them for cut or overflowing text (`node docs/design/dump-screens.mjs --check`).
- `screens/` holds those renderings (`<nn>-<state>.<w>x<h>.txt`), the reference the look review of 2026-11-24 used.

To see what the program draws today, run it, or read the golden clip test and the screen tests under `src/app/`.
