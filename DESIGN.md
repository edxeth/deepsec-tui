---
name: deepsec-tui
kind: terminal-ui
cell-grid: true
colors: ansi-16 + Reset
sizes: { design: [120x36, 100x30, 80x24], wide-breakpoint-cols: 120, minimum: 80x24 }
prototype: docs/design/prototype.html
screens: docs/design/screens/
---

# deepsec-tui design

This file is the contract for the ratatui implementation. The prototype `docs/design/prototype.html` draws every screen from the same code that wrote `docs/design/screens/*.txt` (run `node docs/design/dump-screens.mjs` after a prototype change; it also runs the clip check of §4 and fails on cut or overflowing text). The prototype and the screen files show the design before the build corrected it (`docs/design/README.md`); this file and the program are the authority, and where a screen file disagrees, this file wins. §11 lists what changed after the look review of 2026-11-24 and in the build.

## 1. Direction

**Default ink, colour only on markers.** Every word is drawn in the terminal's own foreground (`Color::Reset`) with BOLD for emphasis. DIM is decoration only (§2). Colour goes only on one-cell markers (severity, check result, changed, cost, error, ok), on borders and on the progress fill. Focus and selection use REVERSED, a `›` marker and a thick border, never a colour.

Why: the 16 ANSI slots are set by the user's theme. Yellow, green and cyan text fails on light themes, and blue or bright-black text fails on dark ones (interface review F5). Words in the default foreground read on every theme. A marker that loses contrast still sits next to its word, so nothing is lost. The NO_COLOR variant is then the same screen without colour: one layout, three themes.

The layout follows lazygit and k9s: one header line, bordered panes, a context line and a key-hint line. A list and a detail pane sit side by side at 120 columns or wider, and fold into one pane below that.

## 2. Theme tokens

One `theme.rs` with two variants. **neutral** is the default on dark and light terminals. **mono** applies when `NO_COLOR` is set and not empty, when `TERM=dumb`, or with `--no-color`. mono uses no `fg` or `bg` anywhere. Build the mono styles yourself, because crossterm's NO_COLOR handling emits `ESC[;m`, which also resets BOLD and REVERSED (research report §5). Never use `Color::DarkGray`, `Color::White`, `Color::Black`, an RGB colour or an indexed colour. No style sets a background colour; REVERSED supplies every filled cell.

| Token | Used for | neutral | mono |
|---|---|---|---|
| text | all words, labels, paths, instructions, messages | `Style::default()` | same |
| dim | decoration and tertiary text only: rules, column headers, zero counts, resolved findings, the path separators in help, log "Turn" and agent-thinking lines | `Modifier::DIM` | same |
| strong | changed values, names, row titles, keys in the hint line | `Modifier::BOLD` | same |
| head | group headings, section titles | `Modifier::BOLD` | same |
| sel | the selected row of the focused pane, cursor cell | `Modifier::REVERSED` (+BOLD on the `›`); removes DIM from every cell of the row | same |
| sel_unfocused | selected row of a pane without focus | `›` in BOLD, no reverse; removes DIM from the row | same |
| border | pane border without focus | `Modifier::DIM`, plain set | same |
| border_focus | pane border with focus | `fg(Color::Cyan)`, thick set | thick set + BOLD |
| button | button without focus | `BOLD` | same |
| button_focus | focused button | `REVERSED + BOLD` | same |
| button_off | disabled button label | `DIM`; the reason after it is `text` | same |
| input | text being typed | `UNDERLINED`; the real cursor sits after it (`Frame::set_cursor_position`) | same |
| found | a search match in the guide that is not the current one (the current one is `sel`) | `UNDERLINED` | same |
| changed | `●` marker of a changed setting | `fg(Color::Cyan)` | BOLD |
| cost | `$` marker | `fg(Color::Yellow)` | BOLD |
| err | `✗` marker | `fg(Color::Red)` | BOLD |
| ok | `✓` marker | `fg(Color::Green)` | BOLD |
| warn | `!` marker | `fg(Color::Yellow)` | BOLD |
| danger | `!` of the git warning, border of a destructive dialog | `fg(Color::Red)` | BOLD |
| fill | progress bar filled cells | `fg(Color::Cyan)` | default |
| sev.CRITICAL / HIGH / MEDIUM / HIGH_BUG / BUG / LOW | severity marker | Red / Red / Yellow / Magenta / Magenta / Blue | BOLD / – / – / – / – / – |
| chk.* | check-result marker | true positive Red, uncertain Yellow, not checked DIM, fixed Green, accepted risk Yellow, duplicate DIM, false positive DIM | colour dropped; true positive BOLD |

**Markers.** Only the marker cell takes a colour; the word after it uses `text` or `strong`. The word next to a marker never takes a colour, also in a box title (the run box title right is `text`; only its marker cell is coloured). A coloured cell never carries BOLD in neutral: terminals with "bold as bright" swap the colour for the bright slot, which is a grey in Solarized. The CRITICAL word is BOLD in default ink, so bold-as-bright only brightens the foreground there.

**Never DIM.** Context-line text and instructions, safety sentences (cost, git, stop), the default marker, the reason a button is disabled, form and detail labels, file paths, model ids, error text, empty-state text. These use `text`. A default value is written as the value alone, in `text`, with no mark. DIM never carries an instruction or the only copy of a fact: anything DIM may vanish on some theme without loss. A selected row drops DIM from every cell in it.

**Contrast** (WCAG ratio on the prototype's palettes; DIM modelled as a 45% mix toward the background; real terminals render faint differently, not verified):

| Palette | text | DIM | DIM on reversed row | red | green | yellow | blue | magenta | cyan |
|---|---|---|---|---|---|---|---|---|---|
| Solarized Dark | 4.75 | 2.39 | 2.35 | 3.25 | 4.69 | 4.68 | 4.08 | 3.30 | 4.75 |
| Tango Dark | 8.67 | 3.79 | 2.87 | 2.15 | 3.58 | 5.04 | 2.13 | 1.92 | 3.59 |
| Solarized Light | 4.13 | 2.01 | 2.38 | 4.29 | 2.97 | 2.98 | 3.41 | 4.21 | 2.93 |
| xterm on white | 21.00 | 4.74 | 6.25 | 5.84 | 2.16 | 1.70 | 9.40 | 4.69 | 1.98 |

Every marker colour falls below 3:1 on at least one common theme (red, blue and magenta on Tango Dark; green, yellow and cyan on xterm white). That is why every marker has its own glyph and a word beside it, and why DIM is decoration only.

## 3. Glyphs

Unicode set by default. The ASCII set applies with `--ascii`, with `DEEPSEC_TUI_ASCII=1`, with `TERM=linux` or `TERM=dumb`, when neither `LC_ALL`, `LC_CTYPE` nor `LANG` names UTF-8, or when the locale language is `zh`, `ja` or `ko` (box drawing, arrows and `●` are East-Asian-ambiguous width and draw two cells wide in CJK terminals). `--help` says: `If a symbol shows as a box or a question mark, start with --ascii.` Every glyph is one cell wide; no emoji. The ascii ellipsis is three cells, and `fit()` counts it.

| Role | Glyph | Name | ASCII |
|---|---|---|---|
| selected row marker, path separator in help | `›` | U+203A single right-pointing angle quotation mark | `>` |
| ellipsis | `…` | U+2026 horizontal ellipsis | `...` |
| changed setting, current project | `●` | U+25CF black circle | `*` |
| error | `✗` | U+2717 ballot x | `x` |
| ok, done, fixed | `✓` | U+2713 check mark | `+` |
| warning | `!` | exclamation mark | `!` |
| cost | `$` | dollar sign | `$` |
| more above / below | `↑` `↓` | U+2191 / U+2193 arrows | `^` `v` |
| key names in hints | `↑↓` `←→` | arrows | `j/k` `h/l` |
| progress filled / empty | `█` `░` | U+2588 full block / U+2591 light shade | `#` `.` |
| radio on | `(•)` | U+2022 bullet | `(*)` |
| radio off, toggle | `( )` `[x]` `[ ]` | ASCII | same |
| section closed / open | `▸` `▾` | U+25B8 / U+25BE small triangles | `+` `-` |
| choice arrows | `‹` `›` | U+2039 / U+203A | `<` `>` |
| separator in text, bullet of a list in the guide | `·` `—` | U+00B7 middle dot / U+2014 em dash | `-` `-` |
| broken token in a command line | `↩` | U+21A9 | `\` |
| newline inside a one-line value | `⏎` | U+23CE | `|` |
| removed control characters | `�` | U+FFFD | `?` |
| rule | `─` | U+2500 | `-` |
| run state running / killed or not known / stopped | `▶` `◇` `□` | U+25B6 / U+25C7 / U+25A1 | `>` `o` `-` |
| borders, plain | `┌─┐│└┘` | box drawing light | `+-+|++` |
| borders, focused | `┏━┓┃┗┛` | box drawing heavy | `+=+|++` (top and bottom `=`) |

Run-state glyphs are not used by severity: `●` means changed or current only, `■` means MEDIUM only. Run done and failed use `✓` and `✗` as everywhere else. Run states appear on Home, Past runs and the run box title, never in a row with a severity or check-result marker, so the ASCII overlaps (`o` BUG, `-` false positive) never meet. Font coverage of `▶ ◇ □ ↩ ⏎` is not verified on Windows fonts; `--ascii` is the fallback.

Severity (marker + word, 6 cells: marker, space, 4-letter word):

| Severity | Marker | ASCII | Word in list | Name in detail |
|---|---|---|---|---|
| CRITICAL | `◆` U+25C6 | `!` | CRIT | Critical |
| HIGH | `▲` U+25B2 | `^` | HIGH | High |
| MEDIUM | `■` U+25A0 | `#` | MED | Medium |
| HIGH_BUG | `●` U+25CF | `@` | HBUG | High bug |
| BUG | `○` U+25CB | `o` | BUG | Bug |
| LOW | `▼` U+25BC | `v` | LOW | Low |

Check result (revalidation verdict; "not checked" = no verdict yet):

| Verdict | Marker | ASCII | Word (120+ cols) | Code (below 120 cols) | Legend (help) |
|---|---|---|---|---|---|
| true-positive | `✗` | `x` | true positive | TP | true positive (a real problem) |
| uncertain | `?` | `?` | uncertain | UNC | uncertain (the check could not decide) |
| (none) | `·` | `.` | not checked | NC | not checked (no verdict yet) |
| fixed | `✓` | `+` | fixed | FIX | fixed (the code no longer has it) |
| accepted-risk | `~` | `~` | accepted risk | ACC | accepted risk (your team chose to keep it) |
| duplicate | `=` | `=` | duplicate | DUP | duplicate (same as another finding) |
| false-positive | `–` U+2013 | `-` | false positive | FP | false positive (not a real problem) |

An unknown verdict or severity string from the data is shown as its cleaned text (§6 Clean text) with the marker `?`.

## 4. Frame, sizes and collapse

Every screen uses the same frame. Rows count from 0; c is the number of context rows (1 to 3).

| Row | Content |
|---|---|
| 0 | Header. Left: `deepsec-tui` (BOLD), two spaces, the name of the current screen (BOLD; `Screen::heading`: `Home`, `Model for process`, `Settings for process`, `Review of process`, `Findings`); a dialog keeps the name of the screen under it. No breadcrumb trail: help starts with `Where you are` and the path taken (`Home › process › Model › Thinking › Settings. esc goes back one screen.`); esc still goes back one screen. Right (`text`), at every width: `<workspace folder>  ·  project <id>`; the id is middle-ellipsised at 24 cells, the folder at the room left; a folder with less than 8 cells of room is left out, then the project if it does not fit. Error screens show neither. Both values are whole in Home's help (`This workspace`). A box whose title would repeat the header has no title. |
| 1 to h-2-c | Body. Panes are boxes with 1 cell of padding left and right inside the border. |
| h-1-c to h-2 | Context line, 1 cell from each edge: the filter prompt, a message, or the full value of the selected row (§6 Ellipsis). Normally 1 row; up to 3 rows when a message or a full value needs them, and the body shrinks by the extra rows. A message is wrapped, never cut; when it needs more than 3 rows it pages (final gate D3: a refusal ended in a cut word at 80x24): row 3 ends with `… any key shows more`, and the next key shows the next rows instead of acting. A message replaces the default content until the next key, except the hand-over result (§8.1), which stays until a key is pressed. |
| h-1 | Key hints: `<key> <label>` pairs, key BOLD, separated by 3 spaces. Each screen lists its hints in priority order (§5); when the line is too narrow, pairs are dropped whole from the low-priority end, never `? help` (browse mode) or the way back. |

**Width bands.** Every width from 60 to 200 and above falls in exactly one band:

| Columns | Layout |
|---|---|
| below 80 | Too-small screen (below) |
| 80 to 119 | **Narrow**: one pane per screen. The detail pane is dropped; its key facts move to the context line, and enter opens the detail as its own screen (finding, file in error), or the list shows a reduced column set. Two-box screens (presets) stack. |
| 120 and above | **Wide**: list and detail side by side. Home has no detail pane (§8.1). Fixed widths: Home list box 72, form box 78, findings list box 70, presets list box 60 on the left; model detail box 46 on the right. The other pane takes the rest: at least 42 cells at 120 (every fixed width + 42 ≤ 120), growing with the window. Above 160 columns, prose (about text, finding detail, help text) wraps at 100 cells inside its pane; tables, the command line and logs use the full width. |

Why 120 and not 100: between 100 and 119 columns the right pane had 22 to 40 cells, which split paths mid-word, cut the command line and pushed the Past-runs header over the border (review #8).

**Height bands.** Below 24 rows: too-small screen. From 24 rows the body has h-3 rows when the context line is 1 row (21 at 24, 27 at 30, 33 at 36). Every list, form, detail and log scrolls inside its pane; §8 says per screen which parts are pinned.

**Minimum 80 × 24.** 60 × 16 is no longer supported. At that size the review hid its cost block, the run summary cut its counts and error text drew on the border (review #1, #2); a separate budget for every screen buys little, because 80 × 24 is the default size of the common terminals. Below the minimum the whole screen shows only (centred, BOLD title, each line wrapped to the width, never cut):

```
Terminal too small

deepsec-tui needs 80 · 24 or more.
Now: <w> columns, <h> rows.

Make the window bigger, or press q to quit.
```

Only `q`, `ctrl+c` and resize events act there. While a run is going, it keeps running and the screen adds `A run is going. It keeps running; make the window bigger to see it.`, and q and ctrl+c do nothing (stopping needs the stop dialog, which needs the room).

**Clip rule.** At every size of 80 × 24 or more:
- No text is cut without the ellipsis. A value is whole, wrapped, or cut by `fit()` with `…` (`...`) in a cell whose width the layout fixes.
- No text is drawn on or over a border, and no line is wider than the screen.
- The focused control (row, field, button, input) is fully on screen, with its error line when it has one. Every change of focus, size or content scrolls its pane so this holds.
- A golden test (`app/whole_tests.rs`) renders every state it can reach with keys at 80×24, 100×30, 120×36 and 160×40, in the neutral and the mono theme, plus the too-small screen at 79×23, and fails on any of these faults; the same states are drawn in ASCII and with poisoned outside text at 80×24 and 120×36, the guide's states (§8.13) at all four sizes. `node docs/design/dump-screens.mjs --check` does the same for the prototype (also at 119, 121, 160 and 200 columns and in ASCII) and is its reference.

## 5. Navigation model

- A screen stack. Every screen is pushed; `esc` pops one. On Home, esc does nothing and the context line says `This is the first screen. q quits.`
- esc order: close the overlay (help, dialog, filters panel, option list) → cancel typing → clear the active filter → leave the detail pane → pop the screen.
- Launching a run replaces the wizard screens: the stack becomes [Home, Run]. Esc from a finished run returns to Home. Esc while a run is going opens the stop dialog, because leaving stops it; its hint reads `esc stop run…`, never `esc back`.
- Browse mode and type mode. In browse mode letters are commands. In type mode (editing a field, typing a filter, the enrich confirmation box, a dialog input) letters, `?` and `q` are text; only enter, esc, backspace, arrows, tab, `F1` and `ctrl+c` act. `ctrl+c` in type mode cancels typing like esc and never quits. `F1` opens help, but it is never the only route: esc leaves type mode, then `?` works, and the help text says so. Hint line in type mode: `enter save   esc cancel   F1 help` (filter: `enter keep   esc clear   F1 help`; enrich box: `enter next   esc cancel   F1 help`). `? help` and `q quit` are not hinted in type mode.
- Arrows and vim keys both work everywhere a list is shown: `↑/k ↓/j`, `g/Home G/End`, `PgUp/ctrl+u PgDn/ctrl+d`; `←/h →/l` move between panes, buttons or choice values.
- `/` filters any list: live, smart case (an uppercase letter makes it case-sensitive), enter keeps it, esc clears it. The context line shows `/ <text>   <n> of <total> <noun> match   enter keeps · esc clears`; the box title right shows `<n> of <total> match`.
- `?` opens help for the current screen, built from the key table: "On this screen", "Everywhere", the severity and check-result legend on findings and run screens, and the symbols that screen can show. `esc` or `?` closes it; `↑↓` scrolls. Dialogs, the filters panel and option lists show no `? help` hint, and `?` does nothing there.
- One meaning per key across the app: `p` project, `s` presets, `r` run (always via review; on a past run or after a run that did not finish, a new run of it, never a resume), `f` filters, `x` remove (every filter on Findings, a named preset after asking, every changed setting on the form), `e` files in error, `a` advanced, `d` default, `c` copy the command line (Review), `n` rename a preset, `o` show or hide owners (Findings), `G` last row / newest log line, `v` the files of a check (Review), `w` the next step, `m` all hints and `t` git hints (Home, the hints list). The guide has its own: `/` searches (it filters nowhere there), `n` and `N` jump between matches (no preset is on that screen), `tab` shows the contents.
- **Held enter** (final gate, `app::held`). deepsec-tui does not ask for the kitty keyboard protocol, so crossterm reports a held key as ordinary presses: the first, then after the terminal's repeat delay (about 250 to 660 ms) one every 25 to 50 ms; release is not reported. An enter therefore waits 150 ms (`held::GAP`) before it acts. An enter less than 150 ms after the one before means the key is held: it, the enter still waiting and every following enter less than 150 ms after the one before are dropped. The first press of a hold has acted by then, so holding enter does exactly what one press does: on the trust dialog it closes the dialog and stops on the screen under it; on Home, the recipes screen and the hints list it opens one screen. Any other key, a release (where reported) or a pause of 150 ms ends the hold; a waiting enter acts before the key that came after it. A repeat reported as such (`KeyEventKind::Repeat`) is dropped the same way. The cost: enter acts 150 ms late, and two presses less than 150 ms apart do nothing.
- `q` quits. It asks first while a run is going (the stop dialog, its second button reading `[ Stop run and quit ]`), and on Settings and Review when settings differ from the defaults and from the loaded preset: dialog `Discard <n> changed settings?` / `They are not saved. s on the settings screen saves them as a preset.` / `[ Keep editing ] [ Discard and quit ]`, safe button first and focused.
- `ctrl+c` in browse mode does what `q` does, except in the run view while running, where it opens the stop dialog. A second `ctrl+c` while the stop dialog is open stops the run; while stopping it sends SIGKILL at once instead of after the grace.
- **Stopping a run** (rule; deepsec 2.3.16, real run of 2026-11-25). deepsec's process and revalidate install one handler for SIGINT and SIGTERM (cli.mjs 48140-48152): it marks the run record `error` with `completedAt` at once and exits only when it is the only listener for the signal (48146). With the Pi agent loaded, signal-exit (from proper-lockfile) is a second listener, so deepsec does not exit: it runs every remaining batch and rewrites the phase to `done` at the end (observed: running, error 1 s after Ctrl-C, done 21 s later, exit 0). SIGTERM does the same as SIGINT. scan and triage install no handler and die of either signal, leaving their record `running`. No signal makes deepsec stop between batches, and a batch's results are written only when it ends, so a stop cannot keep the batch in flight: what its agent did is lost, deepsec records no cost for it (the provider may still charge for the part it did; nothing here can see that), and the next run reads its files (or findings) again and pays again. The stop dialog does not pause the run: a batch that finishes before the user confirms is kept, and the batch running at the moment deepsec is ended is lost (stop run of 2026-11-25: the batch running when the dialog opened finished 1.5 s after the SIGINT and was kept; the batch started just before the SIGKILL was lost). The stop therefore sends SIGINT to the child's process group (deepsec marks the record `error`, which lets a new run take the held files back, isReclaimableLock 72703-72716), waits 2 s, and sends SIGKILL to what is left of the group. A file the stopped run held stays `processing` and locked by it; a new `process` takes it back, but `process --run-id <id>` of the stopped run does not (it skips the files its own run holds, 72756, and marks the run done), so nothing here resumes a stopped run. The one way to keep the batch in flight is to let the run finish: the dialog's safe button `[ Keep running ]`. A run that still exits 0 after the request finished and is shown as done.

**Hint priority** (first = kept longest; `? help` and the way back are never dropped):

| Screen | Hints in priority order |
|---|---|
| Home | help, move, open, next step, all hints, git hints, project, quit |
| What now (hints list) | help, move, open, git hints, back |
| Trust dialog | buttons, press, back |
| Recipes | help, move, open, back, quit |
| Guide, text | help, scroll, contents, search, next match (while a search has matches), back, quit |
| Guide, contents list | help, move, open (jumps), contents, back, quit |
| Project picker | help, move, pick, back, filter, quit |
| Presets | help, move, load, back, remove, rename (named preset), quit |
| Model, thinking | help, move, choose, back, filter, quit |
| Settings form | help, review and run, move, edit (press on the button row), back, presets, advanced, default, change and toggle (choice and on/off rows), remove changes, quit |
| Review | help, buttons, press, back, copy, files (a check with a file list), scroll, quit |
| Run view, running | help, stop run…, scroll log, newest, quit |
| Run view, ended | help, open findings / review and run, back, scroll log, newest, quit |
| Findings | help, move, open, filters, back, filter, files in error, remove, other pane (wide), owners (when the finding names people), quit |
| Past runs | help, move, review and run (only where it runs something again), back, filter, quit |
| Help | scroll, back |
| Dialogs, option lists | buttons or move, press or pick, back |

## 6. Rules

**Clean text.** Every string from outside the program passes one shared helper, `clean(text) -> CleanText`, before it is measured, stored for display or drawn: deepsec log lines, file paths, finding titles, descriptions, reasoning, owners, run ids, project ids and roots, preset names and values read from disk, error text, Pi provider and model ids and names, config values. Draw helpers accept `CleanText` only, so a raw `String` from outside cannot reach the buffer. `clean()`:
- removes ESC with every escape sequence that follows it (CSI, OSC, DCS and their parameters), then every other C0 control (U+0000–U+001F except newline), DEL and every C1 control (U+0080–U+009F); a removed run in the middle of text becomes one `�` (ASCII `?`), so the user sees that something was there; deepsec's own colour codes at the ends of a log line are removed without a placeholder;
- replaces a tab with spaces to the next multiple of 4;
- removes bidi embeddings, overrides and isolates (U+202A–U+202E, U+2066–U+2069) and invisible format characters without a mark: soft hyphen U+00AD, Arabic letter mark U+061C, Mongolian vowel separator U+180E, zero-width space, joiners, LRM and RLM (U+200B–U+200F), line and paragraph separators (U+2028, U+2029), word joiner and invisible operators (U+2060–U+2065), U+206A–U+206F, BOM U+FEFF, interlinear annotation marks U+FFF9–U+FFFB and tag characters U+E0000–U+E007F;
- shows marks that strike through or enclose the character before them (U+0334–U+0338, U+20D2–U+20D3, U+20D8–U+20DA, U+20DD–U+20E0, U+20E2–U+20E4) and blank fillers as wide as a letter (U+115F, U+1160, U+3164, U+FFA0) as the removal mark `�`;
- keeps at most two combining accents (U+0300–U+036F, U+1AB0–U+1AFF, U+1DC0–U+1DFF, U+20D0–U+20FF, U+FE20–U+FE2F) on one letter; further accents become one `�` before the next visible character, and an accent with no letter before it (at the start, after a space, tab or newline) is dropped;
- ends an escape sequence that has no final byte at the next newline: the cut is marked with `�` and the next line is kept;
- in one-line places (list cells, header, context line, recap) shows a newline as ` ⏎ `;
- strips deepsec's own leading status glyphs (`✔ ✘ ✖ ⚠ ℹ`) from log lines, because the gutter shows the status;
- in ASCII mode replaces every other non-ASCII character in data, accents included, with `?`.

The same rules clean every message written to stderr (Pi config warnings, config errors, script-mode refusals, the terminal error).

Width is measured per character with `unicode-width` (wide East Asian characters count 2, combining marks 0). `fit()` and `wrap()` cut only at character boundaries and never split a wide character: when a 2-cell character does not fit in the last cell, that cell is a space. The clip test has a fixture with wide characters, combining marks, an ESC sequence, a tab and a bidi override in a path and a title.

**Command line.** The command line is never cleaned: the Review, the form's Command line box, the first log line of the run view, the hand-over echo and launch-failure notes show the exact argv, built by one helper (`launch::shown_arg`, `command_rows`). Each argument is shown byte for byte: a safe word bare, else in POSIX single quotes (`'it'\''s'`); spaces inside an argument are kept as they are. An argument that holds a C0 control, DEL, a C1 control or one of the invisible or bidi characters above is written in the `$'...'` form of bash, zsh and POSIX.1-2024 sh: `\t`, `\n`, `\r`, `\\`, `\'`, `\xHH` for the other ASCII controls, and each invisible non-ASCII character as its UTF-8 bytes, `\xHH` each (never `\u`: bash under LC_ALL=C keeps `\u202E` as text), so a shell reads the line back in any locale; the character after an ESC that starts a sequence (`[`, `]`, `P`, `X`, `^`, `_`) is written as `\xHH` too, so `\x1B\x5B31m` never shows as `[31m`. In ASCII mode (§3) an argument with any non-ASCII character takes the `$'...'` form as well, and each non-ASCII character is written as its UTF-8 bytes, `\xHH` each, which a shell reads back in any locale. Rows break only between arguments; an argument longer than a row is broken with `↩` (`\`) at the end of each piece, and rows after the first are indented 2 cells. A copied line passes the same bytes to deepsec. dash and older sh have no `$'...'` form: where the copy is offered (the Review) and such a form is on screen, the Review's context line adds `The $'...' form in the command line needs bash or zsh.`, and so does the copy note (`launch::needs_bash`). The form's Command line box, the run view's first log line and the hand-over echo do not add it. Script mode's `--format deepsec` prints POSIX single quotes only.

**Ellipsis and full values.** One helper `fit(text, width, mode)` on `CleanText`. Mode `end` for titles and labels, `mid` for paths, model ids, run ids and project ids (keeps 40% head and 60% tail, so the file name stays). `fit()` applies to one value, never to a line built from several. Truncation is allowed only in a cell whose width the layout fixes (a list column, a header part, a recap field). Everything else wraps: help text, errors, detail text, messages, the command line, log lines (continuation lines keep the original indent). `wrap()` breaks at spaces; a word wider than the row breaks after its last `/` that fits, so a path breaks between folder names (the enrich refusals name long paths), and only a word without such a `/` breaks at the cell limit. Labels are written to fit their column (form labels ≤ 30 cells), so they never need the ellipsis. Nothing scrolls horizontally.

Every value that can be cut has one route to its full text:

| Value cut by `fit()` | Where | Full value |
|---|---|---|
| project id, workspace path | header | Home help (`?`, This workspace); the id also on the Project picker context line |
| model id | model list row | detail pane (wide), context line (narrow, wraps) |
| model id | form recap, run summary | Command line box (wide form), Review command line, first log line, Past runs context line |
| code folder, last run | Project picker row | context line of the selected row |
| finding title, path | Findings row | detail pane (wide); detail screen on enter (narrow); the path also on the narrow context line |
| run id, model | Past runs row | context line of the selected row |
| path, run id | Files in error row | error detail screen on enter |
| text value of a setting | form row | context line of the selected row, before its help, and help (`?`): `Value <full value>`, wrapped; also the Command line box and the Review |
| preset name, setting value | preset row, preset detail | detail box title (wraps); detail values wrap |

A context line built from several parts lists them in priority order (the id or path first); parts that do not fit are dropped whole from the end, and the first part alone may wrap to 3 rows. The line breaks only between parts: a later part starts a new row rather than split (`r runs it again` never becomes `r` / `runs it again`); only a part longer than a whole row is broken inside.

**Row columns.** In every list and form, counted from the box border at column b: column b+1 is the cursor `›` (focus), column b+2 is the row marker (`●` changed setting or current project, else blank), b+3 is blank, and the label or first cell starts at b+4. Lists with no row marker (Home, models, thinking, findings, past runs, presets, files in error) leave b+2 blank, so every list shares the same columns. Headings, column headers and the form recap start at b+2. The cursor and a marker never share a cell. The Review input row uses the form-row columns.

**Focus.** Exactly one pane has focus: thick border (cyan in neutral). Its selected row is REVERSED across the full inner width with `›` in column b+1. In a pane without focus the selected row keeps only a BOLD `›`. A focused button is REVERSED + BOLD. A focused text input shows the terminal cursor after the text. Tab, ←/→ or h/l move focus between panes at 120+ columns. While a non-modal overlay (the filters panel) is open, every pane under it uses the unfocused border. Focus is never off screen (§4 Clip rule).

**Default versus changed.** A setting at its default shows the effective default value alone, in `text`, and no marker; the word `(default)` is never written (owner decision 2026-11-25), also not in option lists and radio rows. A changed setting shows `●` in column b+2 and its value in BOLD. `d` resets the selected one. A required setting with no value says so in its default text (`none (required)`). `x` removes every change at once (`✓ Every setting is back to the deepsec default.`); the provider pin (§8.4) comes back with it, and the message then names it. The Advanced row shows `<n> more settings, <k> changed` (`1 more setting` for one) and carries `●` when k > 0, so a closed section never hides a change. The form never shows flag names as labels; the help text of the selected row is on the context line (up to 3 rows), and help (`?`) adds a section named after the setting with the whole help, `Flag` (`Flags` for a group, `Argument`), `Default` and, when changed, `Value`. The form box has no help area.

**Choice rows and enter.** Enter never changes a value. On a text or number row enter starts typing (context line `enter, then type`). On a choice row, toggle, exclusive-group heading or radio row, ←/→ (h/l) step the value and space steps forward (on a radio row: picks that option); enter opens an option list under the row: a small box with every option, the current one marked `(•)` and under the cursor; enter picks the option under the cursor and closes, esc closes without a change. Holding enter therefore opens and closes the list on the current value. The option list is drawn below the row, or above it when there is no room, and never covers the row itself.

**Validation.** Checked on every change. The error line is drawn directly under the field or sub-field that has it, starting at the label column: `✗ <label>: <message>` (marker in err, text BOLD), wrapped. A closed Advanced row shows `✗ <n> to fix`. `r` or the Review button with errors does not leave the form; the context line says `✗ Fix <n> setting(s) before the review: <labels>.` and the cursor jumps to the first one (opening Advanced if needed) with its error line on screen. The button then reads `[ Review and run ]` disabled, followed by `<n> field(s) need fixing first` in `text`. Dialog inputs show their error under the input.

**Confirmation.** Scaled to the risk:
- Command without AI cost: review screen, focus starts on `[ Run <cmd> ]`; one enter.
- Paid command: review screen with the cost block; focus starts on `[ Back to settings ]`; the user moves to `[ Run <cmd> · costs money ]` and presses enter.
- enrich: review screen with the git block and a text box `Type push to confirm`; focus starts in the box. `[ Enrich and push ]` is disabled (label DIM, then `type push first` in `text`) until the box holds exactly `push`. Enter in the box with the text `push` moves focus to the safe button `[ Back to settings ]`, never to `[ Enrich and push ]` (final gate D8): the push button is reached only with a move key (→ or l from there), so a held enter cannot push. Context line in the box: `Type push, then enter.`; on the safe button with `push` typed: `push is typed. Move right to Enrich and push to run it; enter here goes back to the settings. Nothing has run.`
- After a refusal (final gate D1): when the launch is refused for any reason (the file list changed, the git facts of enrich changed, a check too old, a list or a folder refused, a run held, a start that failed, a hand-over that could not start), the reason is on the context line and the focus goes back to `[ Back to settings ]` (`Screen::on_refused`). The Review shows the new numbers (the new file list, the remote read again with an empty box for enrich); the user moves to Run again and confirms. One enter after a refusal never starts anything.
- Stop a run, delete a preset, discard settings: a dialog with the safe button first and focused (`[ Keep running ]`, `[ Keep it ]`, `[ Keep editing ]`); danger border.

Dialogs: width min(64, w-4), centred; the screen behind gets `Modifier::DIM` on every cell; the dialog area is cleared (`Clear` widget). Text wraps; buttons left-aligned on the last inner row.

**Scrolling.** A list longer than its pane keeps the cursor row near the middle. The border shows `↑ <n> more` at the top right and `↓ <n> more` at the bottom right, BOLD, on the border line itself. When a scroll marker needs the space of a box title right, the marker wins and the title right moves to the context line.

**Empty states** name why the list is empty and the key that fixes it (see each screen). **Errors** name the cause and the fix (§8.10). **Loading** and other states: §8.11.

**Motion.** None. The run view redraws on new output and once per second for the elapsed time. No spinner (screen readers and `TERM=dumb`); the status word `running` is static.

- **Money** (one formatter, `ui::money::usd`, for every cost on screen): no cost recorded (or not a usable number) reads `unknown`; exactly 0 reads `no cost reported` (`unreported` in a table column, Past runs' Cost), never `$0.00`, because deepsec records 0 when the model reports no price (cli.mjs 70411-70415, 72900), so a zero does not say the run was free; from ten cents, cents (`$0.75`); below ten cents, two significant digits without trailing zeros (`$0.0036`, `$0.002`, `$0.014`, `$0.05`; final gate D10: `$0.0144` drawn as `$0.01` hid a third of it); above zero and below $0.0001, `<$0.0001`. A positive amount is never drawn as `$0.00`, and nothing is.

## 7. Data shown and where it comes from

- Projects: `data/*/project.json` of the workspace. Findings, files in error and cost: `data/<id>/files/**.json` (findings, `status: "error"`, `analysisHistory[].costUsd`). Runs: `data/<id>/runs/*.json`. "Found in" = `producedByRunId`; "Checked in" = `revalidation.runId`. Every string read from these files passes `clean()` (§6).
- Records are read off the UI thread; the screen shows progress (§8.11 Loading) and keeps answering keys. Every record (findings, files in error, projects, runs, the live run's records and the thinking level Past runs reads again) is opened through one reader, `workspace::open_record`: it walks from the data folder one name at a time without following a link, opens only a regular file (never a FIFO or a device), and reads at most 64 MiB. A record behind a link, outside the data folder or too big is not read; Findings counts it as could not be read (§8.11). A record that fails to read or parse is counted and listed, never fatal (§8.11 Unreadable records).
- Live run: batch counts from the stdout batch lines (cleaned); findings so far and cost so far from the file records of the run id, re-read when a batch completes. process prints no cost itself.
- Enrich remote, read in the background when the Review opens:
  - A `GIT_*` variable that the workspace `.env.local` or `.env` sets and the environment does not refuses enrich: deepsec loads those files before it runs git.
  - `git rev-parse --show-toplevel`, run in `<workspace>/data`, must be the data folder itself. Else enrich is refused: `<data> is inside the git work tree <top>, not the top of its own repository. deepsec's git add -A would also commit and push files outside the data folder. Make the data folder its own repository (git init there), then open this review again.` No repository at all reads as no remote.
  - Then every URL of `git remote get-url --push --all origin`, the addresses `git push origin` really sends to (they can differ from the fetch URL), each without credentials (`user:token@` removed) and cleaned. No origin: no remote. An empty answer is refused (`git did not say where origin pushes in <data>. Check git remote -v there.`).
  - The branch is `DEEPSEC_DATA_BRANCH` from deepsec-tui's environment, else `main`. A value deepsec refuses (empty, or a character other than letters, digits and `. _ / -`) is shown as an error and blocks enrich.
  - Push settings, read with git in the data folder: push.followTags on, remote.origin.mirror on, push.recurseSubmodules on-demand or only (or submodule.recurse on without it), a setting git cannot read, or any executable hook in git's hooks folder (core.hooksPath when set; .sample files do not count) refuses enrich, naming the setting and the git command that fixes it. remote.origin.push and remote.pushDefault are shown on one line (`… set; git ignores them here, because deepsec names origin and HEAD:<branch>.`).
  - At the launch every one of these facts and DEEPSEC_DATA_BRANCH is read again, with a digest of every git setting (`git config -z --list`, all scopes; `GitFacts::settings`, never shown, since values can hold secrets), so a value changed under a key the Review did not name (an SSH command, a proxy, a filter) refuses too; any difference refuses the launch (`the git push settings` names a setting change): `The git facts you confirmed for enrich changed since the review (<what>). Nothing was started; open the review again and check what it shows.` An enrich draft that never passed the Review is refused too. What happens after the launch cannot be checked: deepsec pushes when enrich has finished, minutes later, and the repository, the git config, the hooks, the `.env` files or deepsec's environment can change in that time; deepsec-tui cannot hold the repository (`git_scope::recheck`).
  - Git's output never reaches the screen uncleaned, and nothing in the workspace data changes what the git block shows.
- Owners are personal data: names are hidden until `o` is pressed (§8.8), and e-mail addresses are never shown, in lists or in the detail. The prototype uses invented names, providers, models and paths only.

## 8. Screens

Plain-text renderings of every state are in `docs/design/screens/` (`<nn>-<state>.<w>x<h>.txt`): every state at 120x36 and 80x24, the screens whose layout changes with width also at 100x30, the review screens with many settings at 80x24, and the too-small screen at 79x23. 80x24 is the minimum size. The notes below give the layout and the wording that the files do not make obvious.

### 8.1 Home (`01-home`, `37-home-resumable`, `38` to `40` hand-over results)
- Top block (`ui::topblock`), at the top of the body at every width: up to 4 one-row lines: marker at b+2, text from b+4, optional key hint at the right end (key BOLD). Clip rules: the hint stays whole while the text keeps 12 cells, else it is left out; the text is cut by `fit()` (`Fit::Mid` for a path, else `Fit::End`), one cell from the right edge. The lines come from the guidance job (`app::guidance`, §8.12), in this order (`HomeScreen::all_top_lines`):
  1. `✗ cannot read projects: <reason>`, only when the project list failed;
  2. the next step: `Next: <words>`, marker `$` when the step is paid, hint `w open`; before the first update arrives the line reads `Looking at this project…`;
  3. the reminders in the advice's order (uncommitted, ahead of the upstream, the branch against the default branch, then the information lines): a counted reminder has the marker `!` and ends with its tally (`<n> not reviewed in their current version`, `, <u> may have changed since their last review`, `, <k> left out (deepsec-tui does not pass them; m lists why)`, `, <r> reviewed already`, `, <s> skipped by deepsec's ignore rules`; the parts add up to the headline's count, final gate D5), an information line none (the files of the deepsec workspace inside the repository are left out before any count, and the uncommitted line says how many: `3 files changed, not committed (0 staged, 2 unstaged, 1 new; 2 workspace files left out)`, so the headline, the breakdown and the list under `m` count one set; a set whose files are all left out, refused or not checked, is an information line with its tally; a set git listed only in part is an information line that says to narrow it, for example with a process run and a path filter; when the unstaged or new files cannot be listed but the staged ones can, the staged files get their own counted line `<n> files staged, not committed` with the recipe Check what is staged; no remote and no upstream each get their own line; on a split index the upstream and branch lines keep their counts and say why no files are listed, `1 commit ahead of your copy of origin/main; git cannot list their files here (the git setting core.splitIndex is on, and reading that index writes to the git folder; with it off, git hints list them)`, an information line); the line that offers git hints (`Git hints are off for this project: turn them on to see changes deepsec has not reviewed`, or why they are off: the repository changed since it was trusted, or the list of trusted folders cannot be used) has the hint `t turn on`; while git is read, `Reading git for changes deepsec has not reviewed…`;
  4. `Code folder  <root>` (`loading…` while the project list is read, `unknown` without one), only with a workspace.
  Overflow: the block takes `min(4, body height − 8)` rows, at least 1 (`HomeScreen::top_rows`; the Commands box keeps 6 rows inside its border, `MIN_LIST_ROWS`). When the lines do not fit, the last row reads `<n> more lines` with the hint `m all hints`, so the code folder goes first, then the last reminders; the next step stays. At 80 × 24 the block keeps its 4 rows and the list scrolls. Without a workspace the next step is the first audit (or installing deepsec when it is missing) and there is no code-folder line.
- When the guidance is gathered: on entering Home, whenever Home is on top again (`Screen::on_resume`: a screen above it left, or a hand-over to deepsec ended), after the project changes, and after git hints were turned on from Home. It also refreshes by itself while Home, the hints list or the recipes screen is on top (`guidance::watch`): every 2 s, and when the terminal regains focus (focus reports), it looks for a change without parsing a record or running git (the metadata of the project's data folder, the config file, the setup lock and the trust store's folder; whether the processes of the run records that say running or error, and of the setup lock, still live; with git hints on, the repository's HEAD, index and refs and the files git listed, and the work tree stamp: the metadata of every file git tracked at the last full reading, `git ls-files`, up to 20,000 (`gitfacts::TRACKED_CAP`), and of every folder from the code folder down to each, so an edit to a tracked file shows within about 3 s), and gathers again, quietly, only on a change. With git hints on, a full reading also runs every 2 minutes (`watch::GIT_EVERY`), for what no stamp sees (an edit that keeps size and times, a new file in a folder that holds no tracked file, a change to git's config or ignore files); without a work tree stamp (more than 20,000 tracked files, a split index, an index git could not list) every minute (`watch::GIT_EVERY_UNSTAMPED`). After 5 minutes without a key or a focus report (`watch::IDLE_AFTER`) the look runs every 30 s and no timed full reading runs; a change the look sees still gathers, and the next key or focus report looks at once (`Watch::on` with `Cause::Key`; Home, the hints list and the recipes screen pass every key to it first). The old lines stay until the new ones are ready. Nothing is read while a run view is on top. Each request has a generation number; Home shares the newest one with the job (`Request::with_latest`), so a superseded gathering stops between records, and an update of an older request is dropped. A git reading stops too (`gitfacts::Cancel`): a newer request, a screen that left (`Gather` dropped), git hints turned off or a trust grant that no longer holds stop it before its next git command and end a git command still running (SIGKILL to its process group); a stopped reading sends no update. Nothing is read in `draw`.
- Keys of the top block: `w` opens what the next step names (`guidance::activate`: a recipe with its values filled in, or a screen: the guide, the guide at its setup section after a pause at the coverage check, past runs, findings, status, scan, init-project, the trust dialog); `m` opens the full list (§8.12), listed once the first update arrived; `t` opens the trust dialog (§8.12) while git hints are off, and turns them off at once while they are on (then Home reads its guidance again); it is listed whenever the project has a code folder. Nothing runs from these keys: every command still passes its Review.
- Below it the box `Commands`. At 120 columns and more it keeps its 72 cells, left-aligned under the full-width top block, with nothing beside it: the explanation pane is gone, the summary is on the context line and the facts are under `?`. Below 120 it takes the full width; at 80 × 24 the list scrolls.
- Context line at every width: the one-line summary of the selected row (≤ 78 cells). Help adds a section for the selected row (summary, Cost, Runs, Needs, Command) and `This workspace` (Folder, Project, Projects).
- Rows: group heading (BOLD, from b+2) then commands from b+4: name 13 (BOLD), description, cost tag 13. Paid: the bare cost mark `$` (cost style), no words; the context line of a paid row ends with `$ Uses AI and costs money.` and the help symbols say `Uses AI and costs money on your provider account. A command without this mark has no AI cost.` enrich: `! git push`. Every other row has no tag: no mark means no AI cost, which the `$` row of the help symbols says once. Wide puts a blank line between groups; narrow does not (5 headings + 14 commands = 19 rows = the inner height at 80 × 24).
- Groups: Start here (recipes `Ready-made checks for everyday cases`, guide `How deepsec works, step by step`; neither has a mark), Set up (init, setup, init-project), Find (scan, process), Check (revalidate, triage), Share (enrich), Read results (findings, past runs, report, export, status, metrics). recipes opens §8.14, guide §8.13. With the two new rows the list no longer fits at 80 × 24 and scrolls.
- No last-run and no unfinished-run line: a stopped run shows as the next step (`run it again`), and Past runs has the times.
- Cursor starts on process. enter starts the flow of the row.
- Hand-over: init and setup hand the terminal to deepsec after the review. On return the context line shows the true result and keeps it until a key is pressed:
  - exit 0: `✓ deepsec <cmd> finished.`
  - exit code n ≠ 0: `✗ deepsec <cmd> stopped with exit code <n>. Nothing more was started. Run setup to continue.`
  - exit 2: `! deepsec <cmd> stopped because it needs input it was not given, such as a model choice (exit code 2). Nothing more was started. Run setup to continue.`
  - exit 3: `! deepsec <cmd> stopped at its cost or time limit (exit code 3). Nothing more was started. Run setup to continue.`
  - SIGINT or exit 130 (ctrl+c inside deepsec): `□ deepsec <cmd> was stopped with ctrl+c. Run setup to continue from the last finished step.`
  - exit 143: `✗ deepsec <cmd> was ended by SIGTERM (signal 15). Run setup to continue.`
  - any other signal: `✗ deepsec <cmd> was ended by <SIGNAME> (signal <n>). Run setup to continue.`
  - deepsec could not start: no hand-over happens; the Review stays (§8.11 Launch failure).
- Hints: `? help   ↑↓ move   enter open   w next step   m all hints   t git hints   p project   q quit` (w, m and t only when they act; at 80 columns the last pairs drop).

### 8.2 Project picker (`02-projects`, `41-projects-empty`)
- One box `Projects in <workspace>`, right: `<n> projects`. Columns wide: current marker at b+2 (`●` = current), Project 24 (mid), Code folder (fill, mid), Files 7 (right), Findings 10 (right), Last run 26 (end). Narrow: Project 24 (mid), Files 7, Findings 10, Last run (fill, end); the context line holds `<id>  ·  <code folder>  ·  last run <last run>` built from parts (§6). Last run is `<kind>, <Mon D HH:MM>, <state>` in local time, the same form as Home and Past runs (`ui/time.rs`); the state is the word of `advice::RunState`, the one rule of Home's advice and Past runs (§8.9): `done`, `running`, `ended early`, `killed`. The picker reads no file records, so a run recorded on another machine reads `running` there.
- enter picks and pops (hint `enter pick`); context: `✓ Project is now <id>.` Filter empty state: `No project matches "<text>".` / `esc clears the filter.` No projects: `No projects in <workspace>.` / `Run init-project from Home to add one.`

### 8.3 Model picker and thinking (`03` to `06`, `42-error-no-models`)
- Box `Models from your Pi config`, right `<n> models` or `<n> of <total> match`. When the list is scrolled into a provider's models, the first row shows that provider's heading. Rows grouped by provider (heading BOLD; a user-defined provider adds `added by you in models.json`). Row from b+4: model id (fill, mid), display name 30 (wide only), `thinking` / `no thinking` 11. Natural sort of ids.
- The cursor starts on the model of the last launch of this command; if none, on Pi's default model, whose row ends `(your Pi default)`; if Pi has none, on the first row.
- Wide: an untitled detail box 46 wide: full id (wrapped, BOLD), Name, Provider (its origin is on the list heading), Thinking (supported levels or `not supported; the level has no effect`), then who pays, by the Review's paid-block rule (§8.6) for the draft as the pick makes it: `The cost goes to the <provider> account in your Pi config.` / `The cost goes to your Vercel AI Gateway account.` / `The cost goes to the service at the Provider base URL you set.` / `deepsec sends it through Vercel AI Gateway, which bills it, not your <provider> account.` / `Which account pays is decided by deepsec. <reason>` (init, setup, a workspace config route, unknown catalog or gateway key); the other-provider line of §8.6 follows when it applies (`ModelsScreen::cost_note`). Narrow: the context line holds the full id (wraps).
- Filter matches `provider/id` and the display name. No match: centred `No models match "<text>".` / `esc clears the filter.`; enter does nothing.
- Thinking (only after the model step; triage has neither): box `Thinking level`; intro `Model <id>. Deeper thinking finds subtler problems but takes longer and costs more.`; rows: label 28 (BOLD) + explanation (wraps under itself). Only levels the model supports appear, plus the default row; when some are missing a line says `This model supports <levels>; the other levels are not offered.` The Pi `defaultThinkingLevel` row reads `<level>  (your Pi default)` and holds the cursor at start; when Pi has no default, the cursor starts on `medium` (or the nearest supported level below it), never on the deepsec default row.
- No enabled models: error screen (§8.10).

### 8.4 Settings form (`07`, `08` process; `09` export; `43-form-error`, `57-form-option-list`)
- One untitled box (header `Settings for <cmd>`; 78 wide at 120+, full width below). With a model, row 1 is the recap `Model <id>   Thinking <level>` (the project is in the header and on its own row), then a blank row. Then the field rows, the Advanced row and the button, which scroll; scroll marks sit on the border. No help area: the context line holds `Value <full value>` when the selected value is cut, then the row's help text (typing: the help, repeatable fields first `Type one line; enter adds it, enter on an empty line saves them all.`; Advanced `Settings most runs leave alone.`; button `Shows the full command and what it costs. Nothing runs before you confirm there.`). The wide Command line box holds the command line only.
- Field row (§6 Row columns): `›` b+1, `●` b+2, label from b+4 in a 31-cell column, value (fill, `fit(mid)` for paths, `fit(end)` otherwise). Choice values show `‹ value ›` when the row is selected. Toggles: `[x] on` / `[ ] off`. Text and numbers: enter starts typing, enter saves, esc or ctrl+c cancels, an empty value returns to the default.
- Choice rows, toggles and radio rows: §6 Choice rows and enter.
- Exclusive group (process `Files to investigate`, export `Format`): at 120+ columns a heading row plus one radio row per option, the default option unmarked; an option with a value shows an indented sub-field row under it once chosen. Below 120 columns the group is one choice row with the short option label (`All waiting files`, `Changed since a ref`, `Staged changes`, `Uncommitted files`, `Only these files`, `Files from a list`; export `One JSON file`, `Markdown folder`) and the sub-field row under it.
- Errors: directly under the field or sub-field (§6 Validation).
- Wide right box `Command line`: the live command line by the rule of §6 Command line (exact bytes, breaks only between arguments, long arguments broken with `↩`, 2-cell continuation indent, never cut); with errors it reads `Fix the settings marked ✗ to see the command.` Then `<n> changed setting(s):` and one `● <label>` per change, or `All settings use the deepsec default.`
- Provider pin (process and revalidate): when a Pi model is picked, deepsec-tui fills `Provider for the overrides` (`--ai-provider`) with the model's provider, so deepsec uses that account and not a copy of the model on Vercel AI Gateway (deepsec 2.3.16 prefers the gateway copy whenever its catalog has one). The row reads `<provider> (set by deepsec-tui)` and the changed list `● Provider for the overrides (set by deepsec-tui)`. The pin is not set when the model is a Vercel AI Gateway model, when the user set a provider or a Provider base URL, when the workspace config may set an `ai` route (deepsec-tui sets the pin only when it can show that the config's default-exported object has no top-level `ai` key, no spread and no computed key; anything else, an unreadable file included, counts as a route; `config_route.rs`), in script mode (`--for`; scripts print what they printed before the pin existed), or after the user cleared the field; it follows a new model; `d` on the row or an empty value clears it for this draft, `x` brings it back. It is never saved in presets or the last used settings, and `q` does not count it as a change. init and setup never get it: there `--ai-provider` alone selects the gateway route.
- `q` with changes: the discard dialog (§5, `56-discard-dialog`).
- Not shown: `--agent` (always pi, emitted for AI commands), `--cyber-access-program` (Codex only), `--exclude-false-positive` (deprecated no-op).
- Field wording: tables in §9.

### 8.5 Presets (`10`, `11`, `44-preset-stale`)
- Wide: list box `Presets for <cmd>` 60 wide (right `<n> saved`) + box `What it sets`. Narrow: the two boxes are stacked (list height = rows + 3, at most half the body).
- Rows: `+ Save the current settings as a preset`, `Last used settings` (saved after every launch, date right), then named presets (name, date right). Detail: Model, Thinking level, every saved setting (label 32, value wrapped), then `Everything else: deepsec default.` On the save row the detail explains: `Saves the model, the thinking level and every changed setting under a name. Presets live in this file, never in the workspace:` and then the real path of `presets.json` on rows of its own, broken after a `/`. When the current settings hold values that are never saved, the detail adds `Never saved (project, run or secret values): <labels>.`
- enter on a preset loads it into the form and pops (hint `enter load`): `✓ Loaded preset <name>.` / `✓ Loaded your last settings.` enter on the save row opens dialog `Save as preset`: `Saves the model, the thinking level and <n> changed settings for <cmd>.`, input `Name`, buttons `[ Cancel ] [ Save preset ]`; empty name: `✗ Give the preset a name.` under the input. `x` on a named preset: dialog `Delete preset?` / `Delete the preset <name>? This cannot be undone.` / `[ Keep it ] [ Delete ]`. x on the first two rows: `This row cannot be deleted.` `n` on a named preset: dialog `Rename preset` / `A new name for the preset <name>.`, input `Name` filled with the old name, `[ Cancel ] [ Rename ]`; context `✓ Renamed preset <old> to <new>.`; a name already in use is refused under the input. n on the first two rows does nothing.
- Stored values are the form map (field id → raw text) plus keys `model` and `thinking-level`, without the values that are never saved: `project-id`, `run-id` (bound to one workspace and run) and `ai-header` (can hold a credential), and without the provider pin. Old files that hold such values are cleaned when Presets opens and when the last used settings are recorded. Loading never restores them; the form keeps its own. Every change re-reads the file under an exclusive lock (`.presets.lock`, mode 0600) and writes it atomically, so two deepsec-tui windows do not lose each other's presets. A change waits at most 1 s for the lock (`presets::LOCK_WAIT`), then fails with a note that another deepsec-tui is changing the presets. The last used settings are recorded by a background job at each launch, never on the interface thread: a store error, the busy lock included, arrives later as the warning `! Could not save these settings as the last used ones: <reason>` (added after any note already on the context line, such as the hand-over result) and never blocks or delays the launch (`App::record_last_used`). Stale fields on load: §8.11.

### 8.6 Review and launch (`12` process, `13` enrich, `14` export, `45-review-invalid`, `46-review-init`, `47-review-enrich-no-remote`, `58-review-many-settings`)
One box `Review: <cmd>` in three bands. Label column 12 (`text`).

1. **Pinned top** (never scrolls):
   - `Command line` (BOLD heading), then the exact argv by the rule of §6 Command line (it follows ASCII mode; never cut). `c` copies the same line with OSC 52; context: `✓ Sent the command line to the clipboard. Some terminals ignore this; select it with the mouse there.`
   - Then exactly one block:
     - **Paid** (process, revalidate, triage): a head (BOLD, after `$`) that names who bills the run, from deepsec 2.3.16's model resolution:
       - the provider pin, a provider set by the user that equals the model's provider, or a model with no gateway copy and no gateway key in sight: `This run uses AI and costs money on your <provider> account.`; with the pin, the next line says `deepsec-tui set Provider for the overrides (--ai-provider) to <provider>, so deepsec uses your <provider> account and not a copy of the model on Vercel AI Gateway. Clear it under Advanced in the settings to let deepsec choose.`
       - a Vercel AI Gateway model: `This run uses AI and costs money on your Vercel AI Gateway account.`
       - a Provider base URL that applies to the model's provider: `This run uses AI and costs money: deepsec sends it to the Provider base URL you set, and the service there bills it.`
       - no pin and deepsec's catalog (the full catalog, before `enabledModels`) has the model on Vercel AI Gateway (`vercel-ai-gateway`, id `<provider>/<id>`): `This run uses AI and costs money: deepsec sends it through Vercel AI Gateway, which bills it.` / `deepsec's model list has <provider>/<id> on Vercel AI Gateway too, and deepsec picks that copy, not your <provider> account. To use your <provider> account, set Provider for the overrides (--ai-provider) to <provider> under Advanced.`
       - when it cannot be told (no catalog could be read; the workspace config may set an `ai` route, which reads `The workspace config <file> decides the route: it sets an AI route (ai), or deepsec-tui cannot show that it does not, and deepsec applies that route to this run.`; `AI_GATEWAY_API_KEY`, `VERCEL_OIDC_TOKEN` or a gateway base URL in the environment or the workspace `.env` files with no pin): `This run uses AI and costs money. Which account pays is decided by deepsec.` and the reason, plus the fix above unless a config route applies;
       - triage, which has no Pi model: `This run uses AI and costs money on your provider account.`
       - when Provider for the overrides names another provider than the model's: `Provider for the overrides (--ai-provider) is <o>, not <p>: the run goes to your <p> account (or: Vercel AI Gateway), not to <o>, and the override settings apply to <o> only.` (`review::other_provider_line`)
       Then one of `deepsec has no spending cap for <cmd>. <limit> (<n>) limits the work.` / `Nothing here limits the cost. <limit> is the simplest cap.` / `deepsec has no spending cap for <cmd>.` (commands without a limit), where `<limit>` is the label of the command's `--limit` setting (process: Most files to investigate; triage: Finding limit); then, when a past run of the command on this project recorded a cost above zero, `Your last <cmd> run here that recorded a cost: $<x> (started <Nov 25 17:29>).` from the newest such run, by the money rule of §6 (a newer run without a cost or with 0, such as a killed run, does not hide it; run records hold no batch counts)
     - **Hand-over** (init, setup): `$ This run uses AI and costs money. Which account pays is decided by deepsec.` / `deepsec <cmd> chooses how it reaches the model itself (its credential route, --model-auth), and the workspace config can set that route; it can be Vercel AI Gateway.` / `deepsec has no spending cap for <cmd>. It takes over the screen until it ends; ctrl+c inside it stops the run, and setup continues it.`
     - **Git** (enrich), its own label column 10 indented 2: `! enrich commits and pushes with git when it ends` (marker in danger, text BOLD); `Remote    origin <url>`, one row (or more, wrapped) for each push URL of §7; `Branch    <branch>` (`DEEPSEC_DATA_BRANCH` or main; a refused value shows `✗` and the reason); `This publishes your findings (file paths, code snippets, owner names) to that remote. Anyone with access to it can read them.` (with several push URLs: `to each of these URLs. Anyone with access to one of them can read them.`); `In <workspace>/data, its own git repository, deepsec then runs:` and the four git commands indented 2 (`git add -A`, `git commit -m "enrich: <project> (<n> files)"`, `git pull --rebase origin <branch>`, `git push origin HEAD:<branch>`); `Set DEEPSEC_DATA_BRANCH to push another branch.`; then the input row `Type push to confirm   <input>` in form-row columns. While git is read the Remote row reads `checking…` and the button is disabled with `checking the git remote…`. Preflight, each refusing enrich: no remote (`✗ No git remote in <workspace>/data. enrich would fail at the push.`, button reason `add a git remote first`); the data folder is not the top of its own repository (button reason `make the data folder its own git repository first`); a `GIT_*` variable in the workspace `.env.local` or `.env` (`remove <name> from <file> first`); an empty push URL list (`fix the git remote first`); a push setting or hook of §7 (`turn off push.followTags first`, `turn off remote.origin.mirror first`, `turn off pushing submodules first`, `remove the git hooks first`, `fix the git setting <key> first`). In each case the Remote row shows `✗` and the whole reason from §7, the git commands and the input row are not drawn, and `[ Enrich and push ]` stays disabled. A refused `DEEPSEC_DATA_BRANCH` keeps the block but disables the button with `fix DEEPSEC_DATA_BRANCH first`.
     - Commands without AI cost have no block; the pinned top is the command line alone.
     - **Script** (`--for`): `✓ Nothing runs: deepsec-tui prints the selection for your script.`; the button reads `[ Print the selection ]`, focus starts on it, and enter prints and quits.
     - **Invalid** (values fail validation, §8.11): `✗ Fix <n> settings first: <labels>.` Nothing can run.
2. **Details** (scrolls with ↑↓ whatever has focus): a rule row `─ Details ─`, then Command (`<cmd> — <description>`), Program (the absolute path of the deepsec every launch starts, shortened with `~`, or why there is none; not in script mode), Project (`<id>  (<code folder>)`), Model, Thinking (`deepsec default (xhigh)` when unset), Resumes (`run <id>`, when run-id is set), Settings (one row per changed setting: label, value BOLD, the pin marked `(set by deepsec-tui)`; then `Everything else uses the deepsec default.`; or `All deepsec defaults.`). The run id and the project appear once, in Resumes and Project, never again under Settings. Paths (Program, Project, path settings) break after a `/`. When the band is shorter than its content, the bottom border shows `↓ <n> more` and, once scrolled, the rule row shows `↑ <n> more` at its right end.
3. **Pinned bottom**: a blank row, then the button row on the last inner row: `[ Back to settings ]` (every flow has a settings screen; from Past runs or the run view it opens the form on the same settings), then `[ Run <cmd> · costs money ]` / `[ Run <cmd> ]` / `[ Enrich and push ]` / `[ Hand over to deepsec <cmd> ]` (paid, focus starts on Back).

**Height rule.** Inner rows: 31 at 120x36, 25 at 100x30, 19 at 80x24. Pinned top + Details rule + pinned bottom (2) are drawn first; Details gets the rest, at least 1 row. Measured in the prototype at 80 × 24: the enrich pinned top is 15 rows (heading, a 1-row command line, a blank row, the git block of 12 rows), leaving 1 Details row; process with eight changed settings and a 45-cell model id has a 5-row command line and a 3-row paid block plus the last-run line (11 rows), leaving 5 Details rows (`58-review-many-settings.80x24`). The paid and git blocks therefore never leave the screen at the minimum size. If the pinned top alone does not fit (a command line of more than 8 rows at 80 × 24), the pinned top becomes scrollable too, focus starts on `[ Back to settings ]`, and the Run button stays disabled with `scroll to the end of the command first` until the last row of the pinned top has been on screen once in this visit. The button row is always pinned.

**Focus and scroll.** The focusable controls are the input (enrich, in the pinned top) and the buttons (pinned bottom), so focus is never off screen. Opening the review never puts focus on a control that is not drawn.

**A recipe draft** (`Draft::recipe`). Details adds `Recipe <name>` after Project. A recipe with a file list (the four change checks and the failed files) also gets `Files <n> to read`, or `Files 50 of <N> to read in this run (at most 50; run it again for the next)` when the check holds more than one run takes, and, when some files are left out, `Left out <k> files deepsec-tui does not pass (v lists why)` (`<k>` counts the files the guidance left out with a reason, a symbolic link, not a regular file, too large, unreadable, a name deepsec cannot read from a list, not checked, plus any name of the list a list file cannot carry). Its Project row shows the code folder deepsec reads (`launch::list::list_root`), which the draft always passes as `--root`. The command line shows `--files-from <lists>/<recipe>.<pid>.<nanos>.<seq>.list`, where `<lists>` is `<cache>/lists` with a cache folder that is a link resolved once (`launch::list::lists_dir`); that one path is the name the Review shows, the folder the launch writes in (opened once, the file made with `openat`) and the folder the removal works in (`unlinkat`, only while the entry is still the file the launch made). A link pointed elsewhere after the Review refuses the launch. The context line adds `The list of files is written when you start.` Key `v files` opens `Files of this check`: `<n> files to read:` (or `<n> files to read in this run, of <N> (at most 50; run it again for the next):`), each name cleaned and broken after a `/`, then `Left out, <k> files that deepsec-tui does not pass:` with each name and its reason; its context line reads `deepsec reads only these files, and still skips those its ignore list names.` Run on such a draft first checks the files again off the interface thread (`launch::list::check_job`): while it runs the Run button is disabled with `checking the files…`, so a second press does nothing, and the launch follows when the check ends (§8.11 for its refusals). A recipe draft is never recorded as the last used settings. A pull-request comment asked for without a path (`comment-out` empty) gets a generated name in the cache folder, `<cache>/pr-comment-<project>.<pid>.<time>.<n>.md` (`launch::list::comment_path`). When a run already wrote the file of a generated name, a new Review of the draft (r on the run view) and the Review the user goes back to give it a fresh name (`review::fresh_comment`, `launch::list::generated_comment`); a path the user chose is kept. The launch refuses a generated name that a file already holds (`The pull-request comment file <path> already exists, so this run's comment could not be told from it; it was left as it is. Open the Review again for a new name. Nothing was started.`) and never removes one. The settings of a recipe that lists files do not offer the fields deepsec ignores in a check of chosen files (file limit, path filter, and the other fields with a conflict rule against the file choices; a field that holds a value stays and shows its error), and the cost line of the Review reads `deepsec has no spending cap for process. A check of chosen files reads exactly those files; the file limit does not apply to it.` The failed-files list is made against the folder the launch passes as `--root`, checked against `guidance::list_root`; another folder is refused (`guidance::set_now`).

**Context line per focus:** Back `enter goes back to the settings. Nothing has run.` (from Past runs or the run view: `enter opens the settings. Nothing has run.`); Run in script mode `enter prints the selection and quits.`; Run (paid) `$ enter starts the paid run.`; Run (free) `enter starts the run.`; input `Type push, then enter.`; Enrich button `enter runs enrich, which then commits and pushes the data folder.`; Hand over `$ enter hands the terminal to deepsec <cmd>; it costs money.`; a disabled button: its reason.

### 8.7 Live run view (`15` to `21`, `48-run-quiet`, `49-run-stopping`, `50-run-start`, `51-run-nobatch`)
- Summary box titled `<cmd> · <project>`, right: status marker + word in `text` (`▶ running`, `✓ done`, `! done, 11 new findings`, `□ stopped`, `✗ failed`, `! out of credits`, `□ stopping…`). Inner rows, label column 10:
  1. status sentence (BOLD, marker first; wraps to a second row when needed and the box grows by one row),
  2. `Batches` bar (40 cells at 120+, 20 below) + `<done> of <total> done · <n> running, agent turn <t>, <k> tool calls · <n> failed` (the agent part from the `Pi turn` and `tool:` lines since the last batch line); the failed count is never dropped; before the first batch of a direct check `<n> files to check, waiting for the first batch…` (its `Files: <n>` line),
  3. `Findings` six severity counts `<marker> <WORD> <n>` separated by 2 spaces (zero counts DIM; at most 60 cells, fits at 80),
  4. `Cost $<x> so far   Time <m>m <ss>s` (the amount by the money rule of §6; an unknown cost reads `not known yet` while running and `unknown` after the end, never `$0.00`; a cost known for only part of the run reads `$<x> + unknown`; after a stop that lost a batch `$<x> recorded; the lost batch's cost is not included`, with Time on a row of its own when the row is too narrow). The agent's cost line comes before its batch line, which counts the batch's findings, so a cost from the output is shown only once its batch line came (`Facts::batch_cost`); new findings the output counted that the file records do not hold yet read `Findings  <n> new; severities are still being read from the run records` (stop run of 2026-11-25: one frame showed `$0.002 so far` beside 0 findings), and at 120+ on the same row `   Model <id> · <level>` with the model `fit(mid)`,
  5. narrow only: `Model <id> · <level>`, model `fit(mid)`.
  The box is 7 rows tall at 120+ and 8 below; +1 when the status wraps. The log gets the rest (at least 11 rows at 80 × 24).
- Log box (focused, rest of the body), right: `following newest` or `paused · G jumps to newest`, bottom right `↓ <n> newer` when paused. The first log line is the command line (gutter `$`). Column 0 is a gutter: `✗` on lines with "failed" / errors, `✓` on "complete" lines. Every line is cleaned (§6); agent "thinking" lines are DIM. Long lines wrap. Scrolling up pauses following; `G` resumes it. Keep the last 5,000 lines.
- Status sentences and end states: table in §9. Keys while running: `? help   esc stop run…   ↑↓ scroll log   G newest   q quit` (ctrl+c also opens the stop dialog). After the end: `enter open findings` (findings), `r review and run` (stopped, out of credits, failed, ended by a signal), scroll, newest, `esc back` to Home. After a process, revalidate or triage run that did not finish (any end but done, nothing to do and findings), r opens what Past runs offers for that kind (§8.9, the one mapping `runs::stopped_offer`): a new run through its re-run recipe with the run's model and level, or for a change check the matching check with its list made again. Otherwise r opens the same settings on the Review. r never sets `run-id`. The help of esc and r says so on this screen (`RunViewScreen::key_help`).
- Stop dialog: `Stop this run?` / `deepsec cannot stop between batches, so it is ended when you confirm. A batch still running then is lost; a batch that finishes before that is kept.` / `deepsec records no cost for a lost batch; the provider may still charge for the part it did.` / what running it again does (`model::Again::kept`): `Finished batches are kept; running it again continues with what is left.` for a full process, revalidate (without `--force`) or triage run; `Finished batches are kept; running it again continues the same pass (<N>) with what is left in it.` for `process --reinvestigate <N>`; `Finished batches are kept, but running it again with the same settings reads every file again, also those it finished.` for `--reinvestigate` without a number; `Finished batches are kept; running it again with the same settings checks its findings again, also those it finished.` for a revalidate with `--force`; for a change check by how its list comes back (`model::CheckAgain`, from `advice::rerun_of`): a list the recipe makes again `Finished batches are kept; running the check again makes its list again and leaves out the files already reviewed.`, `--diff <ref>` `Finished batches are kept, but running the check again reads all its files again: deepsec lists them against the same ref and claims every one.`, a list nobody kept `Finished batches are kept; deepsec kept no list of its files, so running it again means you choose the files again.`; nothing for other commands / `To keep a running batch, choose Keep running.` / the live batch line, `Now: <the Batches counts>` (`Now: waiting for the first batch…` before one), redrawn while the dialog is open so a batch is seen to finish / `[ Keep running ] [ Stop run ]` (`[ Stop run and quit ]` after q). A command without batches that costs money: `deepsec is ended when you confirm: the work in progress is lost, and the provider may still charge for the part it did.` / `To keep it, choose Keep running.`; one that costs nothing: `deepsec is ended when you confirm.` Stop sends SIGINT to the child process group and SIGKILL 2 s later (§5 Stopping a run); the view then shows Stopping (§8.11). The stop ends the whole group, not only deepsec (`run::end_groups`): after the SIGINT it waits up to 2 s for every process of the group to end (on Linux the group is listed from `/proc`), sends SIGKILL to the group while any member is left, and checks once more. deepsec stays unreaped until the last group signal, so no signal can reach another program's group that reused the number. A process that still runs after the SIGKILL, or that had left the group (setsid) when the stop began, is named in the log (`!`) and on the context line (`Leftover::words`): `<n> process(es) of deepsec's process group still run after SIGKILL (pid <p>). Look at them with ps.` / `<n> process(es) started by deepsec had left its process group, so the stop could not reach them (pid <p>). Look at them with ps.`; where the group cannot be listed (not Linux) the group gets SIGKILL after deepsec ends and the line reads `deepsec-tui cannot list deepsec's process group on this system, so it cannot confirm that every process of it ended.`
- Mapping from exit, in this order (deepsec 2.3.16 exits 0 or 1 for every command it runs in this view; 2 and 3 have a meaning only for init and setup, which hand over instead): a stop the user asked for and a non-zero exit = stopped; a "quota/credits exhausted" line = out of credits; ended by a signal = failed, `Failed: deepsec was ended by <SIGNAME>.` plus the r sentence of §9 Run end states; exit 0 with new findings = findings, with deepsec's "nothing to do" line = `Nothing to do: <reason>.`, else done; exit 1 with findings in direct mode (`--diff`, `--files`, … exit 1 on findings) and no errored batches = findings, else failed; exit 130 or 143 (deepsec's own handler after a SIGINT or SIGTERM it got from elsewhere) = failed as ended by SIGINT or SIGTERM; any other code = failed, `Failed: deepsec exited with code <n>.` plus the failed batch count, with the last error line on the context line `✗ Last error: <line>` (wraps to 3 rows; the whole line is in the log).
- `q` on a finished run quits deepsec-tui with deepsec's own exit code (`--help`, Exit codes).
- stdout: the child's stdout and stderr lines go to the log. When deepsec-tui's own stdout is not a terminal (`deepsec-tui > out.json`), the child's stdout bytes are also copied there unchanged, for every command of this view, so `export` or `status` output can be captured. The copy runs on its own thread behind a bounded queue; a slow reader slows only stdout, never the log of stderr. A write error, or a copy still running 10 s after the child's exit, puts `✗` in the log and adds `The copy of deepsec's output to stdout is incomplete.` to the end state, and `q` then exits with 74 instead of 0 (a non-zero code of deepsec is kept). A reader that closes the pipe stops the copy with `The reader of stdout closed early; copying stopped there.` and keeps deepsec's code. init and setup inherit the terminal's stdin, stdout and stderr.
- Process groups: the monitored child leads its own process group; leaving the run view (quit, a panic) and every end of the app itself (a SIGTERM or SIGHUP to the app, a terminal that went away, a terminal error, the watchdog) send the stop's signals to that group, as the stop does: SIGINT, so deepsec writes its `error` mark, and SIGKILL after 2 s to what is left of the group (`run::STOP_GRACE`, `run::end_groups`, `tui::end_watched_children`); what it could not end is printed on stderr after the terminal is restored. Not the app's own signal: deepsec treats SIGTERM as SIGINT and, with the Pi agent, goes on, so a longer wait would only run (and pay for) more batches. init and setup run in their own process group too, which is the terminal's foreground group while they run, so ctrl+c and ctrl+z reach deepsec, not deepsec-tui; a SIGTERM or SIGHUP to deepsec-tui during the hand-over goes to the whole group, and what is left of it after 5 s gets SIGKILL. When deepsec-tui itself is killed with SIGKILL, only the direct child gets the parent-death signal (Linux): SIGKILL for a monitored child (owner's decision, 2026-11-25: a process or revalidate run would only mark its record `error` on SIGTERM and run on to its end unobserved; with SIGKILL its record stays `running` with a dead pid, which Past runs shows as killed and a new `process` takes back), SIGTERM for a hand-over child, which keeps the terminal and stays in view (in setup's AI review it marks its record and goes on, as on any SIGTERM). Helper processes that deepsec started can stay.

### 8.8 Findings (`22` to `27`, `36-findings-ascii`, `52-findings-loading`, `53-findings-unreadable`, `54-error-detail`)
- Wide: list box `Findings in <project>` 70 wide + detail box `Finding`. Row 1 of the list: `<n> of <total> shown   Severity: <any | X and up>   Check result: <open (<k> resolved hidden) | any | verdict>   Search: "<text>"`, wrapped to 2 rows rather than cut. Row 2: DIM column headers. Rows from b+4: severity 6, check 15 (marker + word), title (BOLD, fill, `fit(end)`); at 120+ columns each finding takes two lines, the second holds the path (`text`, `fit(mid)`) under the title. Narrow: check column 5 (marker + code), one line per finding, path of the selected one on the context line, enter opens the detail screen.
- Default filter: Check result `open` = not checked, true positive, uncertain (the resolved ones are hidden as deepsec export does). Sort: severity, then path.
- Detail (wrapped at spaces; a path that must break breaks after a `/`; ↑↓ scroll when the detail pane has focus): title BOLD; Severity, Check (+ reasoning), File (`<path>  lines <a>–<b>`), Type (`<slug>, confidence <c>`), Owners (teams, then `<n> people hidden, o shows names`; after `o` the names, the first recent committer marked `(last committer)`, and `<n> without a name`; e-mail addresses are never shown; the choice carries between the list and the narrow detail screen), Found in (`run <id>`), Checked in (`run <id>` or `not checked yet`); headings `What is wrong`, `How to fix it`. Label column 11.
- `f` opens the filters panel (box `Filters` top right, 60 wide): Severity, Check result, Type, Path prefix, Agent, Sort, Search; ←→ change, enter types on Path prefix and Search, `x` removes all, enter or esc closes; shows `<n> of <total> findings match.` While it is open the list uses the unfocused border. `x` on the list removes every filter: `✓ Filters removed: all <n> findings shown.`
- `e` opens `Files that ended in error`: intro `These files were not investigated because their batch failed. process retries them on its next run.`; rows `✗ <path>` (+ run id at 120+); the context line holds `<path>  enter shows what is known`. In `Records that could not be read` each record shows its first error on the row under its path (`fit(end)`; the detail holds the whole text). enter opens `Error in <file name>`: Path, Last run, Scanned, Spots (candidate spots from the scan), then where the message can be found: deepsec 2.3.16 keeps no error text in the file record; the log of the process run that failed has it, on a line that starts with `Batch` and says `failed`. Last run is the newest run that read or scanned the file. The text scrolls; esc goes back. Empty: `No files ended in error.` A second section `Records that could not be read` lists the records that gave no finding at all (I/O error, bad JSON, a FIFO or device, a link outside the data folder, too big or too deep); a third, `Records read with problems (some findings or fields left out)`, lists records that were read with a skipped finding or field (§8.11).
- Empty, filtered: `No findings match these filters.` / `<n> findings are hidden by them. x removes every filter.`
- Empty project: the list box shows only `No findings in <project> yet.` / `Run scan to find candidate spots,` / `then process (costs money) to investigate them.` / `esc goes back to Home, where both commands are.`; no filter row, no column headers, no detail pane; hints `? help   esc back   q quit`; the context line is empty.

### 8.9 Past runs (`28`, `55-runs-empty`)
- One untitled box (the header names screen and project), right `<n> runs`, hints `? help   ↑↓ move   r review and run   esc back   / filter   q quit` (r only where it runs something again; enter does what r does and is not hinted), newest first, cursor at b+1 and rows from b+4 like every list (§6 Row columns), 1-cell gaps. Started is local time, `Nov 24 13:15`, the same form as Home and the Project picker (`ui/time.rs`). Columns wide: Started 14, Command 12, State 15 (marker + word, the words of `advice::RunState` that Home's advice and the project picker use too: `✓ done`, `✗ ended early`, `◇ killed`, `◇ not known`, `▶ running`; a phase deepsec-tui does not know shows as `?` and its text), Files 9 (right; files scanned or processed, because run records hold no batch counts), Outcome 12 (right), Cost 11 (right; the money rule of §6; `unreported` for a recorded 0, with the context line part `no cost reported: deepsec records 0 when the model reports no price, so the run may still have cost money, and --max-cost-usd cannot stop such a model`; `—` for a scan without a cost, `unknown` when the record has no cost). A process run that ended early or was killed has no totals in its record (deepsec writes them at an orderly end); its Files, Outcome and Cost are then summed from the file records of its run id (files with an analysis entry of the run, findings it produced, their `costUsd`; `workspace::recorded_so_far`), each marked `+` (at least these figures: a batch lost at the stop is not in them), and the context line adds `so far recorded: <n> file(s), <k> new findings, $<x>` and `deepsec wrote no totals for this run; a batch lost at its end is not included`; `unknown` stays only when the file records hold nothing of the run, Model 22 (mid), Run id (fill, mid; 12 or more at 120). Narrow: Started 14, Command 12, State 15, Outcome 12 (right), Cost 9 (right) = 66 cells; each header is aligned with its values on the same edge. Context line, parts in priority order: `run <full id>`, `<model> · <level>`, then `still running in another terminal`, `running on <host>`, `recorded as running on <host>, which deepsec-tui cannot see; check it first, r runs it again here`, or `r runs it again` (a process, revalidate, triage or change check that ended early, was killed or is not known; a scan that ended early or was killed); narrow adds `<n> files`; then `took <duration>`.
- The process decides, not the phase alone (§5 Stopping a run; one rule, `advice::RunState::of`): a record whose phase is running or error shows `▶ running` while its pid is alive and is a deepsec process on this host. A record that says done is `✓ done`, also when it finished after a stop request. A record that says error with its process gone is `✗ ended early`: deepsec writes error both when it is stopped and when it fails, and the record cannot tell which. A record that still says running with its process gone (or the pid now another program) is `◇ killed`: SIGKILL, a signal deepsec does not handle (SIGHUP; SIGINT for scan and triage) or a crash ended it. Both run again as a new run with r. A run whose record says running or error on another host shows `▶ running` for an hour after it took its files (its newest file stamp; deepsec stamps a run's files once, when it takes them, cli.mjs 72801-72827), or, holding none (revalidate and triage take none), for an hour after its record was made (`guidance::life_of`, the same rule as Home); it is not run again from here: `This run is recorded as running on <host>; deepsec-tui cannot check that machine. Look at it there.` After that hour (`Life::ElsewhereOld`) deepsec lets a new run take its files back (isReclaimableLock), but whether it still runs is not known: the row shows `◇ not known` with the context line above, and r runs it again.
- r or enter on a run that ended early, was killed or is not known opens a new run, never a resume (no `run-id`): a full process run the recipe rerun-process (`--limit 50`), run as the run that stopped (`runs::rerun_process`): from the run view with its settings (`--reinvestigate`, `--filter`, the only and skip slugs, `--root` and its limit); from a record, which does not say whether the run was a new pass, with the pass its own history entries in the file records name (`RecordedSoFar::pass`), so a stopped `--reinvestigate <N>` runs again as pass N and does not leave the files it held in that pass; when no file of the run finished, nothing tells, the draft is a plain review and the Review shows `No file of the stopped AI review finished, so deepsec-tui cannot tell whether it was a new pass (--reinvestigate): deepsec does not record that in its run record. This runs it as a plain review. If it was a pass, go back and open 'Look at everything again with a new pass' instead: files reviewed outside the pass are paid for again when the pass reaches them.` (Home's next step does the same); revalidate rerun-revalidate (`--min-severity HIGH`; deepsec records neither the severity, `--force` nor the filter of a re-check, so a note says so: `deepsec does not record the severity, the force setting or the path filter of a re-check, so this one re-checks HIGH and up that have no verdict yet. Change the settings if the stopped one checked more.`; from the run view the stopped run's `min-severity`, `force` and `filter` are kept, `runs::RECHECK_KEEPS`); triage rerun-triage; a change check the matching check with its list made again (note `deepsec did not keep the list of files of that check, so it is made again now. Reading the changed files…`, then the check opens once the guidance is read); for `git-diff:<ref>` process `--diff <ref>` with `A new check: deepsec lists the files changed against <ref> again itself.`; for a list nobody can make again the settings with `deepsec kept no list of the files of this run; choose the files again in the settings.`; a scan that ended early or was killed: scan. The re-run drafts carry the recipe link (never saved as last used settings) and the code folder as `--root` (`recipes::rerun_check_draft`). The run's model and level are kept when the Pi config has the model; the draft opens on the Review (the settings for a lost list). Messages: `This run is still going in another terminal. Run it again once it stops.` / `This run finished; there is nothing to run again.` / `deepsec-tui cannot run this <kind> run again.` The run view uses the same mapping (§8.7). Help, States: one line each for done (also after a stop request), ended early, killed, not known (another machine, locks an hour old) and running (also when the record says error after a stop request).
- Empty: `No runs yet.` / `Run scan or process from Home.`

### 8.10 Help, too small, errors (`29`, `33`, `30` to `32`, `42`)
- Help replaces the body with box `Keys: <screen title>`, right `esc or ? closes`; two columns at 120+ (this screen | everywhere + legends), one column below; key column 10; every line wraps in its column. The Symbols section lists every symbol of §3 that the current screen can show, with its word. Context line: `↑↓ scroll · esc closes`.
- Error screens are full-body, a centred block (≤ 72 wide), wrapped, scrolling with ↑↓ when taller than the body; content never touches a border. `✗ <title>` BOLD, the cause, `How to fix it`, bullets. The header shows no project and no workspace.
  - No Pi config: `No Pi config found` / `deepsec-tui reads providers and models from Pi. There is no Pi config at <path>.` / `· Run pi once; it creates the config.` `· Or start deepsec-tui with --agent-dir <folder> if your Pi config is somewhere else.` `· Commands that need no model (scan, report, export, status, metrics, findings) work without it: enter continues.` Keys: help, enter continue, r check again, q quit.
  - Pi config unusable: `The Pi config cannot be used` / `deepsec-tui reads providers and models from Pi, and reading them failed: <message>` / `· Fix the file and setting named above, then press r to check again.` and the enter line as above.
  - Opened from a command that needs a model (not at start), the last bullet of the three Pi errors reads `This command needs a model; esc goes back.` (No Pi config: `This command needs a model. Commands that need no model (…) work without it: esc goes back.`) and there is no enter key.
  - No models: `No models in your Pi config` / `Pi found no enabled models in <path>.` / `· Check enabledModels in settings.json, then press r.` `· Commands that need no model still work: enter continues.` Keys as above. `<path>` is the Pi config folder.
  - At start (before Home was ever shown) the header names the error (`deepsec-tui  No Pi config found`); the enter hint names where it leads: `enter go to Home` (Pi errors), `enter open init` (no workspace).
  - No workspace: `No deepsec workspace here` / `deepsec-tui looked in <start folder> and in every folder above it for deepsec.config.ts (or .mjs, .js, .cjs), or a .deepsec folder holding one or a data folder, and found none.` (the search: in each folder from the start folder upwards, nearest first, a config file in the folder itself, else its `.deepsec` child when that holds a config file or a `data` folder) / `· Start deepsec-tui inside a folder that has a .deepsec workspace, or one of its parents.` `· Or set one up here with the first audit (uses AI, costs money): enter opens the recipe First audit of this repository.` enter opens the recipe First audit of this repository (init, stopping after its coverage step) at its model step, key hint `enter first audit`; nothing runs before its Review. esc leads to Home, whose top block then names the first audit as the next step.
  - deepsec not executable (`ProgramLookup::NotExecutable`): `deepsec is not executable` / `deepsec is on your PATH at <path>, but that file is not executable, so nothing can run.` / `· Make it executable: chmod +x <path>` `· Or install deepsec again: npm install -g deepsec`; r checks again. The Review and launch errors say the same (`deepsec at <path> is not executable, so nothing was started. …`). Home's next step when deepsec cannot start: `deepsec cannot be started (not installed, not on your PATH, or not executable): fix that first`.
  - deepsec missing: `deepsec is not installed` / `The command deepsec is not on your PATH, so nothing can run. Nothing was started.` / `· Install it: npm install -g deepsec` `· Then press r to check again, or restart deepsec-tui.`
  - deepsec only on a relative PATH entry: `deepsec is only on a relative PATH entry` / `deepsec was found only through the relative entry <e> in PATH (or an empty entry (a leading, trailing or doubled :)). Such an entry points into whatever folder deepsec runs in, so deepsec-tui does not use it. Nothing was started.` / `· Put the folder that holds deepsec on PATH as an absolute path, or install deepsec: npm install -g deepsec` `· Remove relative and empty entries from PATH.` `· Then press r to check again, or restart deepsec-tui.` r: `✓ deepsec found.` or `✗ deepsec is still not in an absolute folder on your PATH.`
  - deepsec is looked up once at start, in the absolute PATH entries only (an executable file named deepsec); every launch starts that absolute path (the Review's Program row), and the Pi catalog is read from the Pi copy bundled with that deepsec. Each launch checks it again; a launch that finds it unusable stays on the Review with the reason.

### 8.11 Other states

| State | When | Copy and behaviour |
|---|---|---|
| Loading (`52`) | opening Findings or Past runs while records are read | Findings: the list box title right reads `Reading <n> records…` and the context line `Reading <n> records… esc cancels.`; the list appears when every record is read; `esc` cancels reading. Below 300 ms nothing extra is drawn. Past runs: the box shows `Reading run records…` in its centre. |
| Unreadable records (`53`) | a record in the data folder cannot be read or parsed, or was read with a skipped finding or field | a row under the filter row: `! <n> records could not be read. Findings may be missing. e lists them.`; when records were also read with problems, `! <n> records could not be read and <k> were read with problems. Findings may be missing. e lists them.`; with only those, `! <k> records were read with problems; some findings or fields may be missing. e lists them.` The counts are the rows of the two sections of Files in error (§8.8). Past runs: a warning on the context line, `<n> run records could not be read and are not listed. ? lists them.`, and help lists each file with its error. |
| Run quiet (`48`) | no output line for 60 s while running | status: `Running. No output for <m>m <ss>s. A batch can take several minutes.` Back to the normal sentence at the next line. |
| Before the first batch (`50`) | a batch command started, no batch line yet | `Batches   waiting for the first batch…` with no bar; Findings counts all 0. |
| Stopping (`49`) | after the stop dialog, until the child exits | title right `□ stopping…`; status `□ Stopping. deepsec is ended within 2 s; a batch still running then is lost; deepsec records no cost for it.` (`the batches still running then are lost; deepsec records no cost for them.` when the newest batch line has more than one in flight; no loss is named when none is in flight); hints `? help   ctrl+c end now   ↑↓ scroll log   G newest`; ctrl+c sends SIGKILL at once. The end state is stopped unless deepsec still exited 0, which is done. |
| Commands with no batches (`51`) | scan, report, export, status, metrics, enrich, init-project | summary box: status sentence, `Time` and, for a command that can cost, `Cost`; no Batches bar, no severity counts; the log gets the rest. |
| Stopped run on Home (`37`) | a process, revalidate or triage run that ended early or was killed, or one on another machine past deepsec's hour, exists | the next step says to run it again as a new run (§8.1); a change check holds that step only while its list can be made again with files in it (`advice::rerun_holds`). A run recorded as running on another machine an hour after it took its files (`Life::ElsewhereOld`) is never called stopped: for a process run the step reads `<An AI review / A check of …> is recorded as running on <host>, started <time>, and deepsec-tui cannot see whether it still runs: check that machine first. Running it again here takes its files back, even if that machine still works on them`; for a revalidate or triage run, which takes no files, a free `Cannot tell whether a re-check of findings recorded as running on <host>, started <time> still runs: …` that opens Past runs (`advice::elsewhere_step`). |
| Hand-over result (`38` ok, `39` exit code, `40` signal) | return from init or setup | §8.1 |
| Preset with stale fields (`44`) | loading a preset or the last used settings whose model left the Pi config, whose level the model does not offer, whose field no longer exists, or whose value now fails validation | load what is valid; context line, one sentence per problem (up to 3 rows): `! Model <id> is no longer in your Pi config; kept <current>.` / `! Thinking <level> is not offered by <model>; kept <current>.` / `! <n> saved settings no longer exist and were skipped: <labels>.` Values that fail validation are loaded and shown with their error lines (§6), so the form shows them, never the Review. |
| Review-step validation (`45`) | a run again from Past runs or the run view, or any path into Review, with invalid values | the Review re-validates on open; Invalid block in the pinned top; Run disabled with `fix the settings first`; focus on `[ Back to settings ]`, which opens the form with the cursor on the first error. |
| Empty Projects (`41`), Past runs (`55`), Files in error | nothing to list | §8.2, §8.9, §8.8 |
| No models in Pi config (`42`) | config exists, no enabled models | §8.10 |
| Option list (`57`) | enter on a choice row | §6 Choice rows and enter |
| Discard dialog (`56`) | q on Settings or Review with changes | §5 |
| Launch failure | deepsec fails to start (spawn error) | stay on the Review; the pinned top keeps the command line; context line `✗ Could not start deepsec: <reason>.`; nothing ran, no run record. |
| Resume refused at launch | Run pressed with a run id set (`--run-id`) | checked just before the launch: the run must be a record of the project on the command line (with one project in the workspace it is that one); a record whose phase is running blocks while its process is alive (`Run <id> is still going in another terminal, so nothing was started. Resume it once it stops.`) or when it ran on another host; a run of another command is refused (`Run <id> is a <kind> run, not a <cmd> run, so <cmd> cannot resume it and nothing was started.`). A resume (process, revalidate) takes an exclusive lock on `<config>/locks/<hash of the run folder>-<run id>.lock` before it reads the record and holds it until its child has exited, also when the launch fails before a child exists; a second launch of that run from any deepsec-tui of this user on this machine is refused: `Run <id> is already running from deepsec-tui (here or in another terminal), so nothing was started. Resume it once that run has ended.` A resume started with deepsec itself, by another user or on another machine is not covered by the lock; against those only the running-record check applies, and it is not atomic with the launch. report's `Only this run` is a filter and is not checked. Each case stays on the Review with one sentence on the context line; nothing runs. |
| Check list refused at launch | Run on a recipe draft with a file list (`launch::list::prepare_list`) | the launch takes the set the Review read again off the interface thread just before (`launch::list::check_job`, §8.6); without one: `The files of <set> were not checked just before this start; press Run to check them. Nothing was started.`; one older than 20 s (`CHECK_FRESH`, on a monotonic clock that does not count a suspend): `The files of <set> were checked <n> s before this start, too long ago to pass on; press Run again to check them again. Nothing was started.` A check that reaches the Review too old is made again in the background, at most twice more, then `The files were checked 3 times, and each check took longer than 20 s, too long to pass on. Nothing was started; press Run to try again.` Any difference from the Review refuses: `The files changed since the review: <n> added, <m> gone. Nothing was started. The review now shows the new list: <words>.` and the Review takes the new list; `There is nothing to check in <set>. Nothing was started.`; `git listed only part of <set> (<n> more files than deepsec-tui reads), so the check cannot pass them all. Nothing was started.`; `The files of <set> cannot be listed now: <why>. Nothing was started.` (hints off, the repository changed, no code folder, a git error); `None of the <n> files of <set> is a plain file inside the code folder now (a link, a folder, gone or larger than <limit> bytes). Nothing was started.`; `deepsec-tui cannot use its cache folder for the list of files: <why>. Nothing was started.`; `The list of files must be written by deepsec-tui in <lists>; files-from names another file. Nothing was started.` (a cache link pointed elsewhere since the Review names the list) A name that stopped being a plain file inside the code folder after the Review is left out of the written list, and the note after the start says `Left out of the list: <n> files (<a> as the review showed, <b> no longer a plain file inside the code folder).` |
| Resized below the minimum | resize while any screen shows | too-small screen; a run keeps running (§4); the state comes back unchanged at the next big-enough resize. |

### 8.12 What now: the hints list and the trust dialog (`hints.rs`)
- **Hints list** (`m` on Home; header `What now`, one untitled box): the next step (marker `$` when paid), every reminder (`!` when counted) with up to 8 of the files a check passes under it, indented and cut in the middle (`and <n> more` after them, counted from all the files the check passes over its runs; file names come raw from git and pass `clean()`), then, when it leaves files out, `left out, <k> not passed:` and up to 8 of them as `<path>: <reason>` (`and <n> more`), then `Git hints are on for this code folder: t turns them off` (or the reading-git line), then `Code folder  <root>`. Rows in the shared columns (§6). Context line: the selected line in full. enter opens what the line names (`guidance::activate`, as `w`); on an information line: `This line is information only.` `t` asks first to turn hints on (the dialog), or turns them off at once: `✓ Git hints are off for this project. Nothing reads git here now.` Hints `? help   ↑↓ move   enter open   t git hints   esc back`.
- **Trust dialog** (`t` on Home or in the list, or the next step's `trust-git` screen): title `Turn on git hints?`, rows `Code folder  <root>`, `Repository   <git folder>` (`none found yet`, or `cannot tell: <why>`) and, for a linked work tree, `Shared with  <common git folder>`, each cut in the middle; the folder and the repository are resolved when the dialog opens (`trust::resolve`), then: `Git hints make this tool run read-only git commands in this folder to count changes deepsec has not reviewed. A repository's own git settings can make git run programs, so only do this for code you trust.` Buttons `[ Not now ]   [ Turn git hints on ]`; the focus starts on `Not now`; enter held down never turns hints on (a repeated press on the yes button is ignored, and yes needs a move to it first). Context: `enter closes; git hints stay off and no git command runs.` / `enter turns git hints on for this code folder.` q and esc close it. Yes stores exactly what the dialog showed in the trust list in the tool's config folder (`crate::trust`, next to the presets): it resolves both again under the lock and stores nothing when either changed; when the repository cannot be pinned, yes refuses with `Git hints stay off: the repository here cannot be pinned (<why>).` Then: `✓ Git hints are on. Home reads git now.`; a failure: `✗ Could not change git hints: <reason>`.
- **When hints are off**: until the user says yes for that code folder; again when the repository in the folder is not the one trusted (replaced, created or removed; the offer line says so); when the trust list cannot be read; after `t` on Home or in the list while they are on (the list then reads its guidance again). While off, no git command runs in the code folder. While on, git runs only through `gitfacts`: git 2.45 or newer (older: `git hints need git 2.45 or newer (found <v> at <path>)`), low-level read-only commands, only in the repository trust is bound to, the repository's configured programs switched off, no network; in a git folder with a split index the staged, unstaged and new files are not read, because git writes there when it reads one, and neither are the files ahead of the upstream or on the branch; their counts are still read and shown (`Upstream::Counted`, `BranchVsDefault::Counted`). Each reading compares the work tree, the git folder and the shared git folder git reports with the saved grant (`Reader::read_granted`) and reads nothing when one differs; it checks the folder on disk again before each git command, so a repository replaced during a reading gets no further command. A reading can be stopped (`gitfacts::Cancel`, §8.1): before each command, and during one, whose process group then gets SIGKILL; a stopped reading shows nothing. A trust grant withdrawn by another program is seen at the next command. With the other facts the reader lists the tracked files (`git ls-files -z --cached`, at most 20,000, none on a split index) for the refresh's work tree stamp (§8.1). The tool's config folder (`$XDG_CONFIG_HOME/deepsec-tui`, else `$HOME/.config/deepsec-tui`, absolute values only) may be a symbolic link; the folder it points to must be the user's own and writable only by them.

### 8.13 Guide (`guide.rs`, `ui/markdown.rs`)
- Shows docs/GUIDE.md, built into the program (`include_str!`). Opened from Home's `guide` row and by the next step or a reminder whose answer is the guide; `GuideScreen::at_section(ctx, id)` opens it at a section (ids: the heading words, lower case, joined with `-`, without the number, e.g. `for-a-pull-request`; an unknown id opens the top with `✗ The guide has no section <id>; it opens at the top.`).
- Renderer: headings (heading style), paragraphs, bullet lists (`·`, ASCII `-`) and numbered lists with continuation rows under the words, bold (`strong`), inline code (default ink, without backticks), tables, HTML comments (hidden). Anything else is shown as plain text. Prose wraps at the prose width (§4: the box width, 100 cells above 160 columns); no row is ever wider. A table is a grid (header in the heading style, a DIM rule, columns 2 cells apart) when every column gets at least 16 cells, its cells wrapping inside the column with a blank row between rows when any wrapped; below that each row becomes an entry: the first cell in BOLD, the others under it (`  <header>: <cell>`, the header left out with two columns).
- Layout: at 120 columns and more the box `Contents` (32 cells; level-2 headings, level-3 indented 2, cut with `…`) on the left, the text in an untitled box beside it; tab moves the focus. Below 120 the text takes the body, and tab shows the contents in its place. In the contents, enter jumps to the section (its first row at the top, or the last page) and gives the focus back to the text; the cursor follows the text while the text has focus. Scroll marks on the border; ↑↓, PgUp/PgDn, g/G scroll within the text.
- Search: `/` starts typing (hints `enter keep   esc clear   F1 help`); matches are found in the rendered rows as you type, smart case as the filters; the current match is `sel`, the others `found`, and the view moves to the current one. Context line: `/ <text>   match <i> of <n>   n next · N previous · esc clears` (while typing `enter keeps · esc clears`; none: `no match   esc clears`); the typed text passes `clean()`. n and N wrap around. Without a search the context line names the current section.
- esc: cancels typing (back to where the search started), clears a kept search, closes the contents (narrow) or gives the focus back to the text (wide), then goes back.

### 8.14 Recipes (`recipes.rs`)
- One untitled box, right `<n> recipes` (`<n> of <total> match` while filtered); the listed recipes only (the re-run recipes are reached from the next step, Past runs and the run view). Two rows per recipe in the shared columns (§6): row 1 the cursor, the bare `$` on a paid recipe, the name (BOLD) and at the right a fact of at most 22 cells; row 2 the `when` line, indented 2 and cut with `…`. `/` filters (empty: `No recipes match "<text>".` / `esc clears the filter.`).
- Facts: a check with a file list shows `<n> files` or `50 of <N> files`; the new pass `pass <N>: <k> left` while the newest pass has files left, else `new pass <N>`; `reading` while facts are read. A recipe that cannot run shows a short refusal in the warning style, with the whole sentence on the context line: `no workspace` (`There is no deepsec workspace here. Start with the recipe First audit of this repository.`), `no project` (`No project is chosen. Choose one with p on Home.`), `git hints off` (`Git hints are off, so deepsec-tui has not listed these files. Turn them on with t on Home.`), `no code folder`, `reading git`, `git cannot list` (`Git cannot list these files here: <reason>.` with the reason the git reader gave, for example `the branch has no upstream`, or on the default branch `this is the default branch, so there is nothing to compare (a pull request compares a branch with origin/main)`; without a reason `Git did not list these files here, and gave no reason.`), `list incomplete` (`Git listed only part of these files (<n> more), so this check cannot know them all. Narrow it, for example with a process run and a path filter on one folder.`), `nothing to check` (by cause: `Nothing to check: no file failed.`, `… there are no files in this set.`, `… nothing in this set is left to review that deepsec-tui can pass (<k> left out).`, `… nothing in this set is left to review.`, `… deepsec cannot read any of these file names from a list.`), `cannot read`.
- Context line, whole parts: the full `when` text, then the refusal (`!` marker) or `Files: <up to 5 names> and <n> more` and, for the new pass, `Continues pass <N>: <k> of <total> files left.` / `Starts pass <N>: every file is read again (<total> files).`, then `$ Uses AI and costs money.` for a paid recipe.
- enter opens the recipe (`recipes::open_recipe`): its settings are loaded the way a preset is, then the model and thinking steps where needed, the form (head line `Recipe <name>`; a file-list recipe shows one read-only row `Files to read  <n files> (computed by the recipe)`), and the Review (§8.6). A refusal is a warning note. Choosing other files, `x` or loading a preset drops the link: `The recipe no longer applies: its list of files is dropped, and this run uses the settings chosen here.` Recipes that need workspace facts first show `Reading the workspace.` briefly.

## 9. Wording tables

Generated from the prototype data (the single source for the prototype; copy into the Rust tables). Labels are sentence case, ≤ 30 cells, plain words; flags only in the help area.

### Home commands

| Group | Row label | Description | Cost tag | Flow |
|---|---|---|---|---|
| Start here | recipes | Ready-made checks for everyday cases | (none, in-app) | in-app screen (§8.14) |
| Start here | guide | How deepsec works, step by step | (none, in-app) | in-app screen (§8.13) |
| Set up | init | Create a workspace, run the first audit | `$` | Model > Thinking > Settings > Review > hand over terminal |
| Set up | setup | Continue an interrupted init | `$` | Model > Thinking > Settings > Review > hand over terminal |
| Set up | init-project | Add another project to this workspace | (none) | Settings > Review > Run view |
| Find | scan | Find candidate spots with pattern rules | (none) | Settings > Review > Run view |
| Find | process | Investigate candidates with AI | `$` | Model > Thinking > Settings > Review > Run view |
| Check | revalidate | Re-check findings for false positives | `$` | Model > Thinking > Settings > Review > Run view |
| Check | triage | Sort findings into P0, P1 and P2 | `$` | Settings (its own Claude model field) > Review > Run view |
| Share | enrich | Add git history and owners, then push | (none) | Settings > Review > Run view |
| Read results | findings | Browse findings in this project | (none, in-app) | in-app screen |
| Read results | past runs | See past runs, run stopped ones again | (none, in-app) | in-app screen |
| Read results | report | Write a markdown and JSON report | (none) | Settings > Review > Run view |
| Read results | export | Save findings as JSON or markdown files | (none) | Settings > Review > Run view |
| Read results | status | Show file and finding counts | (none) | Settings > Review > Run view |
| Read results | metrics | Totals and cost across all projects | (none) | Settings > Review > Run view |

About text (right pane at 120+ columns):

- **init**: Creates a .deepsec workspace for a codebase and runs the whole first audit: install, threat model, scan, AI investigation. deepsec draws its own full-screen dashboard while it runs.
- **setup**: Picks up an init that stopped and resumes at the first unfinished step. deepsec draws its own full-screen dashboard while it runs.
- **init-project**: Registers one more codebase in this workspace. Run setup for it afterwards.
- **scan**: Runs pattern rules over the project and records every candidate spot. No AI, no cost. Run it before process.
- **process**: An AI agent reads each candidate file and writes findings with a severity, a description and a fix.
- **revalidate**: An AI agent reads each finding again and marks it true positive, false positive, fixed, uncertain or duplicate.
- **triage**: A light AI pass that ranks findings by priority without reading code. Cheaper than revalidate.
- **enrich**: Adds recent committers and owners to files with findings. When it ends, it commits the workspace data folder and pushes it with git.
- **findings**: Lists findings with severity and check result. Filter, search and read each one.
- **past runs**: Lists every run of this project with its cost. A run that ended early or was killed can be run again as a new run.
- **report**: Writes report.md and report.json for the project from the current findings.
- **export**: Saves findings as one JSON file or as a folder with one markdown file per finding.
- **status**: Prints the state of the project: files, findings by severity and recent runs.
- **metrics**: Prints finding totals, cost and tokens for every project, by agent and model.

### Settings: process

| Section | Label | Kind | Default text | Flag | Help line |
|---|---|---|---|---|---|
| common | Files to investigate | one of (exclusive) | All files waiting for investigation | `--diff`, `--diff-staged`, `--diff-working`, `--files`, `--files-from` | Which files the AI reads. With a changed-files choice the command exits with code 1 when it finds something, so scripts can stop on it. |
| | All files waiting for investigation | option | | no flag |  |
| | Files changed since a git ref + sub-field "Git ref" | option | | `--diff <value>` | Files that differ between this ref and your working folder, uncommitted edits included; new untracked files are not. Example: origin/main. Error when empty: "Enter a git ref, such as origin/main or HEAD~3." |
| | Staged changes (git index) | option | | `--diff-staged` | Files whose staged version differs from HEAD. The AI reads them as they are in your working folder, unstaged edits included. |
| | Unstaged and untracked files | option | | `--diff-working` | Files with unstaged edits, and new untracked files. Changes you already staged are not included. |
| | Only these files + sub-field "Paths" | option | | `--files <value>` | Comma-separated paths, relative to the project root. Error when empty: "Enter at least one path." |
| | Files listed in a text file + sub-field "List file" | option | | `--files-from <value>` | A text file with one path per line. Error when empty: "Enter the path of the list file." |
| common | Most files to investigate | whole number | all files | `--limit` | Stops after this many files. A lower number makes a cheaper run. |
| common | Batches in parallel | whole number | CPU cores minus 1 | `--concurrency` | How many batches the AI works on at once. Higher is faster, not cheaper. |
| common | Only paths starting with | text | all paths | `--filter` | A path prefix such as src/api/. Files outside it are skipped. |
| advanced | Files per batch | whole number | 5 | `--batch-size` | How many files the AI reads in one conversation. |
| advanced | Most agent turns per batch | whole number | 150 | `--max-turns` | Caps the back-and-forth per batch. Lower can cut cost but may leave work unfinished. |
| advanced | Redo finished files | text | off | `--reinvestigate` | A wave is one earlier re-investigation pass. space redoes every file; a wave number N skips files already done in wave N. |
| advanced | Only these vulnerability types | text | all types | `--only-slugs` | Types are names such as xss or sql-injection; separate them with commas. |
| advanced | Skip these vulnerability types | text | none | `--skip-slugs` | Skips a file when all of its candidate types are in this list. |
| advanced | File list (JSON) | text | none | `--manifest` | A JSON file with an array of paths to work on instead of all waiting files. |
| advanced | Include test and build files | on/off | off | `--no-ignore` | Changed-files choices skip tests, dist and similar folders. Turn on to include them. |
| advanced | Write PR comment to | text | none | `--comment-out` | Writes a pull-request comment in markdown to this file, only when there are findings. |
| advanced | Project folder override | text | from project.json | `--root` | Reads the code from another checkout. Rarely needed. |
| advanced | Resume run with id | text | start a new run | `--run-id` | Continues the stopped run with this id. deepsec-tui never fills it in; running the run again from Past runs is usually better. |
| advanced | Provider for the overrides | text | the model provider; prefilled with it and marked `(set by deepsec-tui)` (§8.4) | `--ai-provider` | deepsec-tui sets it to the model's provider: the run uses that account, not Vercel AI Gateway. The next three settings change this provider. |
| advanced | Provider base URL | text | from your Pi config | `--ai-base-url` | Sends requests to another URL, such as a gateway. |
| advanced | API key variable name | text | from your Pi config | `--ai-api-key-env` | The name of an environment variable that holds the key. Never the key itself. |
| advanced | Extra request headers | lines | none | `--ai-header` | One name=value per line. Each becomes its own flag. |

### Settings: export

| Section | Label | Kind | Default text | Flag | Help line |
|---|---|---|---|---|---|
| common | Format | one of (exclusive) | One JSON file | `--format md-dir` | One JSON file, or a folder with one markdown file per finding. |
| | One JSON file | option | | no flag |  |
| | A folder of markdown files | option | | `--format md-dir` |  |
| common | Save to | text | show in the run log | `--out` | A file name for JSON, a folder for markdown files. |
| common | Projects | text | all projects | `--project-id` | Comma-separated project ids to export. |
| common | Lowest severity | choice | any severity / Low / Bug and up / High bug and up / Medium and up / High and up / Critical and up | `--min-severity` | Leaves out findings below this severity. |
| common | Include resolved findings | on/off | off | `--include-resolved` | Resolved means fixed, false positive or accepted risk. They are left out unless this is on. |
| common | Only confirmed true positives | on/off | off | `--only-true-positive` | Keeps only findings that revalidate confirmed. |
| advanced | Only this severity | choice | any severity / Critical / High / Medium / High bug / Bug / Low | `--only-severity` | Keeps findings of exactly this severity. |
| advanced | Only found today | on/off | off | `--discovered-today` | Keeps findings whose latest analysis ran today, local time. |
| advanced | Only found on or after | text | any date | `--since` | An ISO date or time, such as 2026-11-01. |
| advanced | Only these vulnerability types | text | all types | `--only-slugs` | Types are names such as xss or sql-injection; separate them with commas. |
| advanced | Skip these vulnerability types | text | none | `--skip-slugs` | Comma-separated types to leave out. |
| advanced | Only findings with an owner | on/off | off | `--require-owner` | Leaves out findings with no assignee and no team. |
| advanced | Only from agent | choice | any agent / pi / codex / claude | `--only-agent` | Keeps findings that this agent backend produced. |
| advanced | Only from wave | whole number | any wave | `--only-marker` | Keeps findings from this re-investigation wave number. |

### Settings: enrich

| Section | Label | Kind | Default text | Flag | Help line |
|---|---|---|---|---|---|
| common | Only paths starting with | text | all paths | `--filter` | A path prefix such as src/api/. |
| common | Lowest severity | choice | any severity / Low / Bug and up / High bug and up / Medium and up / High and up / Critical and up | `--min-severity` | Only files with a finding at this severity or above. |
| common | Enrich finished files again | on/off | off | `--force` | Redoes files that already have git history. |
| advanced | Owner lookups in parallel | whole number | CPU cores minus 1 | `--concurrency` | Parallel requests to the ownership lookup. |

### Key table

| Id | Key | ASCII form | Hint label | Help text |
|---|---|---|---|---|
| help | `?` | `?` | help | Show every key for this screen. While typing, press esc first, or F1. |
| move | `↑↓` | `j/k` | move | Move up and down. j and k work too. g and G (or Home and End) jump to the first and last row; PgUp and PgDn (or ctrl+u and ctrl+d) move a page. |
| open | `enter` | `enter` | open | Open or choose the selected row. |
| pick | `enter` | `enter` | pick | Make the selected project the current one. |
| load | `enter` | `enter` | load | Load the selected preset into the settings, or save a new one. |
| choose | `enter` | `enter` | choose | Choose the selected row and go to the next step. |
| back | `esc` | `esc` | back | Go back one screen. Closes a dialog, cancels typing or clears the filter first. |
| quit | `q` | `q` | quit | Quit deepsec-tui. Asks first while a run is going or when changed settings would be lost. ctrl+c does the same outside the run view and outside typing. |
| filter | `/` | `/` | filter | Filter the list as you type. enter keeps the filter, esc clears it. |
| pane | `tab` | `tab` | other pane | Move focus to the other pane. ← and → (or h and l) do the same. Only at 120 columns or wider. |
| project | `p` | `p` | project | Pick another project in this workspace. |
| edit | `enter` | `enter` | edit | Start typing in a text setting, or open the list of options of a choice setting. On a section row, opens or closes the section. enter saves the typed value, esc cancels it. |
| toggle | `space` | `space` | toggle | Turn the selected setting on or off, step a choice, or pick the selected option. |
| change | `←→` | `h/l` | change | Step a choice setting to the previous or next value. |
| pickoption | `enter` | `enter` | pick | Pick the option under the cursor and close the list. |
| save | `enter` | `enter` | save | Save the typed value. |
| cancel | `esc` | `esc` | cancel | Cancel typing; the value stays as it was. ctrl+c does the same. |
| f1help | `F1` | `F1` | help | Show every key for this screen while typing. |
| keep | `enter` | `enter` | keep | Keep the filter and go back to the list. |
| clear | `esc` | `esc` | clear | Clear the filter. |
| next | `enter` | `enter` | next | Move to the next control. It never presses a button. |
| reset | `d` | `d` | default | Set the selected setting back to the deepsec default. |
| resetall | `x` | `x` | remove changes | Remove every change: set all settings back to the deepsec default. |
| advanced | `a` | `a` | advanced | Show or hide the advanced settings. |
| presets | `s` | `s` | presets | Open presets: load saved settings, or save these settings as a preset. |
| run | `r` | `r` | review and run | Go to the review screen, where the run starts. Nothing runs before you confirm there. On a past run, or after a run that did not finish, prepares a new run of it. |
| press | `enter` | `enter` | press | Press the focused button. |
| buttons | `←→` | `h/l` | buttons | Move between the buttons. tab works too. |
| scrollv | `↑↓` | `j/k` | scroll | Scroll the text. |
| filters | `f` | `f` | filters | Choose severity and check-result filters. |
| remove | `x` | `x` | remove | Remove: clears every filter, or deletes the selected preset after asking. |
| errors | `e` | `e` | files in error | Show files whose investigation ended in an error. |
| stop | `esc` | `esc` | stop run… | Stop the run, after asking. ctrl+c does the same. deepsec is ended when you confirm: a batch still running then is lost; deepsec records no cost for it, and the provider may still charge for the part it did. Finished batches are kept; a new run continues with what is left. A change check makes its list again without the files already reviewed; only a check against a git ref (--diff) reads all its files again. To keep a running batch, let the run finish. (Without batches: the first sentence only.) |
| force | `ctrl+c` | `ctrl+c` | end now | While stopping: end deepsec now instead of after the few seconds it gets to mark its run as ended. The batch in progress is lost either way. |
| copy | `c` | `c` | copy | Copy the command line to the clipboard (OSC 52; some terminals ignore it). |
| newest | `G` | `G` | newest | Jump to the newest log line and follow new lines again. |
| scroll | `↑↓` | `j/k` | scroll log | Scroll the log. Scrolling up pauses following. |
| scrolld | `↑↓` | `j/k` | scroll | Scroll the details of the review. |
| findings | `enter` | `enter` | open findings | Open the findings of this run. |
| cont | `enter` | `enter` | go to Home | Go on to Home. Commands that need no model (scan, report, export, status, metrics, findings) work there. |
| openinit | `enter` | `enter` | open init | Open init, which sets up a workspace here, starting with its model step. Nothing runs before you confirm on its review screen. |
| close | `enter` | `enter` | close | Close the filters panel. The filters you set stay; esc does the same. |
| retry | `r` | `r` | check again | Check again after you fixed the cause. |
| rename | `n` | `n` | rename | Give the selected preset a new name. |
| nextstep | `w` | `w` | next step | Open what the next step names: a ready-made check with its settings filled in, or the screen to look at. Nothing runs before you confirm on the review screen. |
| allhints | `m` | `m` | all hints | Show the next step and every reminder in a list; enter on a line opens what it names. |
| githints | `t` | `t` | git hints | Turn git hints on or off for this project. Turning them on asks first: the tool then runs read-only git commands in the code folder. |
| search | `/` | `/` | search | Search the text as you type. enter keeps the search, esc clears it. Lower case finds both cases; a capital letter makes the case count. (Guide.) |
| nextmatch | `n N` | `n N` | next match | Jump to the next match of the search; N jumps to the previous one. (Guide.) |
| contents | `tab` | `tab` | contents | Show the list of sections, or go back to the text. In the list, enter jumps to the section under the cursor. (Guide.) |
| files | `v` | `v` | files | Show every file this check passes to deepsec, and the names it leaves out, with the reason. |
| owners | `o` | `o` | owners | Show or hide the names of the people who own the file of this finding. They are personal data; e-mail addresses are never shown. |

### Thinking rows

| Value | Label (28 cells) | Explanation |
|---|---|---|
| (no flag) | deepsec default (xhigh) | Send no thinking level: deepsec uses defaultThinkingLevel from deepsec.config.ts if set, else xhigh. |
| minimal | minimal | Least reasoning. Fastest and cheapest. |
| low | low | Light reasoning. Fast and cheap. |
| medium | medium | Balanced speed, cost and depth. |
| high | high | Deep reasoning. Slower, costs more. |
| xhigh | xhigh | Deepest, written into the command. |

### Run end states

| State | Title right (marker + word) | Status line |
|---|---|---|
| running | `▶ running` | Running. esc or ctrl+c stops it; finished batches are kept. |
| running, quiet | `▶ running` | Running. No output for 1m 12s. A batch can take several minutes. |
| stopping | `□ stopping…` | Stopping. deepsec is ended within 2 s; the batches still running then are lost; deepsec records no cost for them. |
| done | `✓ done` | Done. 40 of 40 batches, no new findings. |
| findings | `! done, 11 new findings` | Done. 11 new findings. enter opens them. |
| stopped | `□ stopped` | Stopped by you after 14 of 40 batches. The batch in progress was lost; the provider may still charge for the part it did. Finished batches are kept; r opens a new run that continues with what is left. |
| failed | `✗ failed` | Failed: deepsec exited with code 1. 1 batch failed; its files are retried on the next run. Finished batches are kept; r opens a new run that continues with what is left. |
| out of credits | `! out of credits` | Stopped: northwind credits ran out after 22 of 40 batches. First add credits; the log says where. Finished batches are kept; r opens a new run that continues with what is left. |

The last sentence depends on the run (`model::Again`): a full process, revalidate or triage run as above; `process --reinvestigate <N>` `Finished batches are kept; r opens a new run of the same pass (<N>), which continues with what is left in it.`; `--reinvestigate` without a number `Finished batches are kept, but a new run with the same settings reads every file again, also those it finished; r opens it.`; a revalidate with `--force` `Finished batches are kept; r opens a new run with the same settings, which checks its findings again, also those it finished.`; a change check whose list is made again `Finished batches are kept; r opens a new check that makes its list again and leaves out the files already reviewed.`, one with `--diff <ref>` `Finished batches are kept, but a new check reads all its files again; r opens it.`, one whose list nobody kept `Finished batches are kept; deepsec kept no list of its files, so r opens the settings to choose the files again.`; any other command `r runs it again.` A written pull-request comment of a check with a file list adds `It covers the files of this run only; a later run of the same check writes a new comment.`

## 10. Build decisions

- **Tree**: Home → (Model → Thinking →) Settings → Review → Run view | hand-over; Home → Project picker; Home → Findings → Finding (narrow) | Files in error → Error detail; Home → Past runs → Review (a new run of a stopped one); Run view → Review (the same); Home → Recipes → (Model → Thinking →) Settings → Review; Home → What now (hints list) → Trust dialog; Home → Guide; Settings → Presets → Save dialog. Overlays: Help, Filters, option lists, dialogs (stop, delete preset, save preset, discard settings).
- **Layout**: §4 and §8. **States**: §8, §8.11 and the screen files. **Copy**: §8 and §9.
- **Shared helpers the build must have**: `clean()` and `CleanText` (§6 Clean text), `fit()` and `wrap()` on cell widths, the width and height bands (§4), the row-column layout (§6 Row columns), and the golden clip test (§4 Clip rule).
- **Coloured marker on a reversed row** (decided in the build, 2026-11-24): on the selected row of a focused pane (REVERSED) every marker drops its colour and shows in the row's reversed default ink, like the words beside it; the glyph and the word keep the meaning. A reversed coloured cell would turn into a coloured block with the glyph in the background colour, a contrast no theme promises (yellow or cyan blocks on light themes). Selected rows without focus keep the marker colour; every selected row drops DIM. mono is unchanged (markers stay BOLD). Code: `Theme::on_selected`, applied by `widgets::list_row` and `widgets::list_row_cols`.
- **Settings wording not in §9**: init, setup, revalidate, triage, scan, report, metrics, status and init-project are built with the same rules (sentence-case label ≤ 30 cells, default text, one-line help ≤ 2 lines at 74 cells, flag in the help area) from `deepsec <cmd> --help`; the wording lives in `src/deepsec/commands.rs`.
- **Text inputs**: one `LineInput` (`app/input.rs`) for form fields, filters, the preset name and the enrich confirmation; form fields, the preset name and the findings filters draw their cleaned text with `LineInput::view_clean`, and the enrich confirmation with the Review's `clean_view`; both keep the typed bytes and count the cursor in cleaned cells. Form fields keep a typed or pasted tab or ctrl+letter as its control character, so validation refuses it with a message (§6) instead of dropping it.
- **Open**: whether Pi lowers deepsec's default `xhigh` for a model that lacks it is unknown; until checked, the default row reads `deepsec default (xhigh)` for every model.

## 11. Changes after review

The look review of 2026-11-24 (`/tmp/deepsec-tui-look-review/report.md`) blocked the earlier version. Each line: review item → what changed, where.

- #1 Review order → three bands: pinned top (command line, then cost / hand-over / git / free / invalid block), scrolling Details, pinned button row; height rule and budgets per size (§8.6).
- #1 Focus on hidden controls → focusable controls live only in the pinned bands; focus is never off screen (§4 Clip rule, §8.6).
- #2 Minimum size → raised from 60 × 16 to 80 × 24; too-small screen text updated (§4).
- #2, F1, F6 Clipping → clip rule: no cut without ellipsis, nothing on borders, no overflow; golden clip test at 80×24, 100×30, 120×36, 200×50 (§4); prototype check in `dump-screens.mjs`.
- #3, F5 DIM → DIM is decoration only; "Never DIM" list; `(default)` in default ink; selected rows drop DIM; labels and paths in `text` (§2).
- #3 Contrast note → replaced by the measured table (§2).
- #4 Hand-over → one message per exit kind (0, code, SIGINT, other signal), kept until a key; hand-over block on the init/setup Review (§8.1, §8.6).
- #5, F6 Full values → table of every cut value and its route; context line up to 3 rows; context lines built from whole parts; error detail screen for files in error (§4, §6, §8.8).
- #6 External text → `clean()` and `CleanText` type, cell widths, wide characters (§6, §7, §10).
- #7 Cursor vs marker → row columns: `›` b+1, marker b+2, label b+4 (§6, §8.4).
- #8 Wide layout too tight → wide breakpoint moved from 100 to 120 columns; width bands 60–200+; prose cap above 160; `↩` for long tokens in the command line (§3, §4, §8.4, §8.6).
- #9 Form → errors directly under the field with the label; pinned error summary in the help area; enter never changes a value, opens an option list; short group labels below 120 (§6, §8.4).
- #10 Defaults → model cursor on last used / Pi default; thinking cursor on Pi default, else medium (§8.3).
- #10 enrich → remote and branch rows, publish warning, no-remote preflight, enter in the box only moves focus (§6 Confirmation, §8.6, §7).
- #10 Paid review → last run cost line (§8.6).
- #11, F14 Colour → coloured cells never BOLD; title-right words not coloured; border_focus without BOLD in neutral (§2).
- #12 Keys → type-mode hints, ctrl+c cancels typing, no `? help` in dialogs, `esc stop run…` while running, second ctrl+c in the stop dialog, discard dialog for `q`, hint priority table (§5, §8.7).
- #13 Missing states → §8.11 (loading, unreadable records, run quiet, first batch, stopping, no-batch commands, resumable run, hand-over results, stale preset, review validation, empty projects/runs/errors, no models, option list, discard dialog, launch failure, resize during a run); `c` copies the command line (§8.6).
- #14 Wording → legend texts, `open (<k> resolved hidden)`, stop dialog sentence, `UNC`, `out of credits`, direct-mode help, wave and type help, `xhigh is the deepest level`, group `Share`, `Workspace folder` / `Code folder`, column `Outcome`, `enter pick` / `enter load`, init review sentence, thinking recap (§3, §8, §9).
- #15a thinking column 11 (§8.3). #15b Past runs columns and header alignment (§8.9). #15c thinking label 28 (§8.3). #15d filters panel unfocuses the list (§6, §8.8). #15e empty project shows only the empty text (§8.8). #15f error screens show no project; no-workspace enter opens the init Review (§8.10). #15g help wraps, lists the screen's symbols (§8.10). #15h help context line (§8.10). #15i run-state glyphs `▶ ◇ □` (§3, §8.7, §8.9). #15j ASCII for CJK locales and `DEEPSEC_TUI_ASCII`, `--help` hint (§3). #15k deepsec status glyphs stripped from log lines (§6).
- F11 → thinking cursor and wording (§8.3, §9). F15 → column widths fixed (#15a–c).
- Solved differently (look review): minimum raised to 80 × 24 instead of narrow budgets at 60 × 16; wide breakpoint raised to 120 instead of a 40-cell floor test per screen; Review keeps the command line first in a pinned band instead of after the facts (the command line already holds project, model and level); no "read first" delay on the Run button except when the pinned top itself must scroll; no bold-as-bright switch in the prototype, because no coloured cell carries BOLD any more.

### Corrections found in the build (2026-11-24)

Where the built app proved this design wrong; each was checked against the code under `src/app/screens/`.

- Error detail → deepsec 2.3.16 does not store the error message of a failed file (the record has only `status: "error"`). The files-in-error context line says `enter shows what is known`, and `Error in <file>` shows Path, Last run, Scanned, Spots and where the message can be found: the log of the failed process run, on its `Batch … failed` line (§8.8; `findings/errors.rs`).
- Owners → hidden until `o` is pressed (`<n> people hidden, o shows names`); e-mail addresses are never shown; the choice carries between list and detail (§5, §7, §8.8, key table; `findings/detail.rs`).
- Presets → `n` renames a named preset through a `Rename preset` dialog (§5, §8.5, key table; `presets.rs`).
- Batch counts → run records hold no batch counts. Past runs shows a Files column (files scanned or processed) instead of Batches; the Home resumable sentence and the Review's last-run cost line give no batch counts (§8.1, §8.6, §8.9; `runs.rs`, `home.rs`, `review.rs`). The live run view still counts batches from deepsec's output.
- Unknown cost → reads `not known yet` while a run is going and `unknown` after it and in Past runs, never `$0`; a scan reads `—` (§8.7, §8.9; `run_view/draw.rs`, `runs.rs`).
- Failed runs → a failed process or revalidate run could be resumed from Past runs like an unfinished one; a failed scan offers `r runs it again` (§8.9; `runs.rs`). Superseded on 2026-11-25: Past runs and the run view run a stopped run again as a new run, never a resume (see Closing the guidance work).
- Gone processes → a run recorded as running whose process is gone (or whose pid now belongs to another program) shows as `◇ unfinished`; one recorded on another host is not run again from here (§8.9; `runs.rs` `life`). Since 2026-11-25 r runs it again as a new run, and a run on another machine quiet for an hour counts as unfinished. Past runs has no `stopped` state: deepsec 2.3.16 records only the phases running, done and error (dist/config.d.ts), so a stopped run has no state of its own.

- Exclusive groups → the process 'Files to investigate' group and the export 'Format' group are `Rule::OneOf` entries in `src/deepsec/commands.rs`; the form builds its heading, radio, choice and sub-field rows from them and validation checks the same table (§8.4; `form.rs`, `rules.rs`). The 'Files listed in a text file' sub-field refuses `-`: the run view gives the child no standard input, so the empty-value error reads `Enter the path of the list file.` (§9).
- Redo finished files → the form has no 'all' text value; space turns the flag on alone (every file), a typed number is the wave (§9; `--reinvestigate [n]`).
- Include resolved → deepsec 2.3.16 `export --help` lists fixed, false-positive and accepted-risk as hidden by default; duplicate is not named there, so the help line does not claim it (§9).
- Header crumbs → (superseded by the clean-up of 2026-11-25: the header has no breadcrumb; the path taken is in help under `Where you are`, §4.) The crumbs are the screens on the stack from Home (`Home › process › Model › Thinking › Settings`). The screen files under `docs/design/screens/` leave out Home and use hand-written per-screen crumbs in `prototype.html` (`crumbs:` of each screen), so fixing them is more than a one-line change and they were not regenerated; §4 wins.
- Field order → the form keeps the argv order of the command table (script output depends on it); export shows Format first, then the other common fields in table order, not the §9 order.
- Start errors (2026-11-25; superseded in the closing pass: enter on the no-workspace error opens the recipe First audit of this repository, key hint `enter first audit`, §8.10) → the no-workspace error opens init at its Model step, not its Review: init needs a model and thinking level before its Review can show the command line, and the existing flow already asks for them (`app::tests::missing_pi_or_workspace_blocks_only_what_needs_it`). Its enter hint reads `enter open init`, the Pi errors' `enter go to Home`; a start error's crumb is its title alone; Home without a workspace says `No deepsec workspace here. Only init works.` (§8.10; `error.rs`, `home.rs`, `keys.rs`).
- Workspace search → in every folder from the start folder upwards the build looks for a config file and then for a `.deepsec` child with a config file or a `data` folder (the repository case deepsec's own upward search misses), so a sub-folder such as `src/` finds the repository's workspace; the no-workspace cause says so (§8.10; `workspace/discovery.rs`).
- Thinking default row → deepsec reads `defaultThinkingLevel` from deepsec.config.ts before falling back to xhigh, so the default row says so (§9 Thinking rows; `deepsec/thinking.rs`).
- Filters panel → its enter closes the panel, so the hint reads `enter close` (key table `close`), matching `enter or esc closes` in the panel (§8.8; `findings.rs`).
- Past runs → enter does what r does; it is no longer hinted after `q quit` (§8.9; `Screen::quiet_keys`).
- Help per screen → a screen can give a key its own help text (`Screen::key_help`): Findings' x removes filters only, Home's enter says what opens; tab is listed only at 120 columns (§5).

### Corrections after the safety fixes (2026-11-25)

Each line: what changed, where it is said, and the code.

- Clean text → invisible format characters, strike-through and enclosing marks, wide blank fillers, more than two accents and unterminated escape sequences are handled; stderr messages are cleaned too (§6; `ui/clean.rs`, `startup.rs`).
- Command line → shown byte for byte, `$'...'` for arguments with controls or invisible characters, UTF-8 byte escapes in ASCII mode, rows break only between arguments; the form box, the Review, the log line, the hand-over echo and launch notes share it (§6 Command line, §8.4, §8.6; `launch::shown_arg`, `command_rows`).
- Enrich remote → the data folder must be its own git repository; every push URL is shown; `GIT_*` in the workspace `.env` files and an empty push URL list refuse enrich; `DEEPSEC_DATA_BRANCH` follows deepsec's check (§7, §8.6; `review.rs` `read_remote`, `data_branch`).
- Provider pin → process and revalidate fill `--ai-provider` with the model's provider, marked `(set by deepsec-tui)`, never saved; init and setup never get it (§8.4, §8.5, §9; `draft.rs` `sync_provider_pin`).
- Paid block → the head names who bills the run (own account, Vercel AI Gateway, a base URL, or decided by deepsec with the reason) (§8.6; `review.rs` `pi_route`, `route_facts`, `Config::in_full_catalog`).
- Program row → the Review shows the absolute path of the deepsec every launch starts; deepsec is looked up once in absolute PATH entries, and the Pi catalog comes from its bundled Pi (§8.6, §8.10; `ctx.rs` `find_program`, `startup.rs`).
- Relative PATH → an error screen of its own when deepsec is only on a relative or empty PATH entry (§8.10; `error.rs`).
- Pi config unusable → its own error screen, and the Pi errors opened from a command say esc goes back (§8.10; `error.rs`).
- Run view exits → exit 130 and 143 read as ended by SIGINT or SIGTERM, `Nothing to do` has its own sentence, `q` on a finished run returns deepsec's code; the child's stdout is copied to a redirected stdout (§8.7; `run_view/model.rs` `classify`, `tui::child_stdout_copy`).
- Hand-over exits → init and setup exits 2 (needs input) and 3 (cost or time limit) have their own messages (§8.1; `app/mod.rs` `handover_note`).
- Presets → project, run id and extra request headers are never saved and are removed from old files; writes are locked and atomic; the save row names the real path (§8.5; `presets.rs`, `screens/presets.rs`, `deepsec::NOT_SAVED`).
- Flows → every command has a settings screen; triage has no model step (§9 Home commands; `screens::first_step`, `thinking.rs`).
- Form wording → `1 more setting`; the init Code folder default reads `the current folder (default)` and a required field shows no `(default)`; `x` is hinted `remove changes` (§5, §6, key table; `form.rs`, `keys.rs`, `deepsec/commands.rs`).
- Review details → the last-cost line comes from the newest run of the command that has a cost; the resume Review names the run and the project once; paths break after `/` (§8.6; `review.rs`).
- Thinking rows → the code uses the §9 explanations (`deepsec/thinking.rs`).
- §9 field wording → help lines and defaults copied from the code where they differed (Batches in parallel, List file, File list, Projects, Provider for the overrides).

### Corrections in the last screen pass (2026-11-25)

Sections 2 to 4, 8.2, 8.8, 8.9, 8.11 and 10 were read against the code. Each line: what changed, where it is said, and the code.

- Golden test → it runs at 80×24, 100×30, 120×36 and 160×40 in neutral and mono, not at 200×50; ASCII and poisoned text at 80×24 and 120×36 (§4; `app/whole_tests.rs`).
- Run times → Home, the Project picker and Past runs show a run's time in local time through one helper; Home and the picker showed UTC before (§8.2, §8.9; `ui/time.rs`).
- Past runs cursor → the `›` sits at b+1 as in every other list; it was one cell to the right (§8.9; `runs.rs`).
- Filters panel → it has seven rows: Severity, Check result, Type, Path prefix, Agent, Sort, Search (§8.8; `findings.rs` `PANEL_ROWS`).
- Unreadable records → a FIFO, a link outside the data folder, a too big or too deep record count as "could not be read", and the warning names both counts when some records were read with problems, so the numbers add up to the Files in error list (§8.8, §8.11; `findings/data.rs` `is_file_level`, `findings.rs` `problem_sentence`).
- Loading → findings show `Reading <n> records…` in the box title and on the context line and appear when all are read, not record by record; Past runs shows `Reading run records…` (§8.11; `findings.rs`, `runs.rs`).
- Past runs reread → the thinking level is reread from the record with the reader's checks (inside the data folder, no FIFO, no final link, at most 64 MiB) instead of a plain file read (§8.9; `workspace::read_record`, the anchored reader of §7).
- Presets path → the detail box puts the presets file on rows of its own, broken after a `/` (§8.5; `screens/presets.rs`).
- Text inputs → form fields keep a typed or pasted tab or control character and show the validation message; the preset name and the findings filters draw clean text with the cursor counted in it (§10; `app/input.rs` `view_clean`, `form.rs`, `screens/presets.rs`, `findings.rs`).
- Open items → the settings wording of the commands outside §9 is built; only the xhigh question stays open (§10).

### Corrections in the final pass (2026-11-25)

Each line: what changed, where it is said, and the code.

- Command line → invisible non-ASCII characters are written as UTF-8 `\xHH` bytes, never `\u`; the Review says when the `$'...'` form needs bash or zsh (§6; `launch::shown_arg`, `launch::needs_bash`).
- Wrapping → a word wider than its row breaks after its last `/` that fits, so the enrich refusals no longer split a folder name (§6; `ui/text.rs` `wrap`).
- Records → one anchored reader for every record, no links followed, no FIFOs, 64 MiB at most (§7; `workspace/read.rs`).
- Enrich → push settings and hooks are refused or shown, and every git fact is read again at the launch; what happens after the launch cannot be checked (§7, §8.6; `git_scope.rs`).
- Provider pin → only when the workspace config is shown free of an `ai` route, and never in script mode (§8.4; `launch::config_sets_ai_route`, `config_route.rs`).
- Who pays → the model picker's detail uses the Review's rule; the Review adds a line when Provider for the overrides names another provider; the hand-over line says the workspace config can set the route (§8.3, §8.6; `models.rs` `cost_note`, `review.rs` `other_provider_line`).
- Presets → a held lock gives up after 1 s; the last used settings are recorded in the background at launch (§8.5; `presets.rs`, `App::record_last_used`).
- Resumes → a run lock per resumed run (a run id typed in the settings), held until the child has exited; a run of another command is refused (§8.11; `launch::RunLock`, `App::release_holds`, `App::after_handoff`).
- Run view → the stdout copy has its own thread and exit code 74 when it fails; process groups for the monitored and the hand-over child (§8.7; `run/process.rs`, `run/process/handoff.rs`, `run_view/model.rs`).

### Guidance on Home and the guide (2026-11-25)

Each line: what changed, where it is said, and the code.

- Top block → the next step, the reminders, the git-hints offer and the code folder, 4 rows at most, overflow line with `m all hints`; the last-run and unfinished-run lines are gone (§8.1; `home.rs`, `ui/topblock.rs`).
- Guidance job → gathered on enter, on resume, on a project change and after trust; stale updates dropped (§8.1; `app/guidance.rs`, `Screen::on_resume`).
- Keys → `w` next step, `m` all hints, `t` git hints; the guide's `/` search, `n N` next match, `tab` contents (§5, §9 key table; `keys.rs`).
- Hints list and trust dialog → new screens; git hints off until a code folder is trusted (§8.12; `hints.rs`, `trust.rs`, `gitfacts`).
- Home rows → group Start here with recipes and guide; the cost tag is the bare `$` (§8.1, §9; `home.rs`).
- Guide → docs/GUIDE.md in the app with contents, search and section entry points (§8.13; `guide.rs`, `ui/markdown.rs`); theme token `found` (§2).
- Recipes → a list screen (§8.14; `recipes.rs`).
- No workspace → Home names the first audit instead of `Only init works.` (§8.10).
- Golden tests → the guide's states in ASCII and with poisoned typed text at all four sizes (§4; `app/whole_tests.rs`).

### Clean-up of the screens (2026-11-25, owner decision)

Each line: what changed, where it is said, and the code.

- Home tags → only paid commands keep a mark, the bare `$`, enrich keeps `! git push`; the `free` tag is gone; help says once that no mark means no AI cost (§8.1, §9; `home.rs`, `app/mod.rs` symbols).
- Defaults → the word `(default)` is gone everywhere; a default value is shown alone, a changed one keeps `●` and BOLD (§2, §6, §8.4; `form.rs`).
- Explaining text → Home's about box is gone, the summary is on the context line, the facts under `?`; the form's help area is gone, the field help is on the context line and in full under `?`; the model detail drops `Runs … through Pi` and the provider origin (§8.1, §8.3, §8.4; `home.rs`, `form.rs`, `models.rs`).
- Header → `deepsec-tui  <screen name>` left, folder and project right at every width; the path taken is in help (`Where you are`) (§4; `widgets::draw_header`, `Screen::heading`, `app/mod.rs`).
- Home layout → Workspace box gone; top block (`ui/topblock.rs`) with the code folder and the last or unfinished run; at 120+ the Commands box keeps 72 cells with nothing beside it (§4, §8.1).
- Repeats cut → box titles that repeat the header (form, presets list, review, thinking, findings, past runs, projects, files in error, help `Keys: <screen>`, model detail `Selected model`); help box right `esc or ? closes`; recap `Project`; form command box changed list; Review `Command` row and the free block; key hints repeated on context lines (form, models, presets, error detail); thinking `This model supports …` (§8; screen files).
- Review → a disabled button's reason that does not fit ends with `…` instead of being cut at a word (§4 Clip rule; `review.rs`).


### Closing the guidance work (2026-11-25)

Each line: what changed, where it is said, and the code.

- Stopped runs → never resumed: the next step, Past runs and the run view open a new run through a re-run recipe, or the matching change check with its list made again; one mapping serves both screens (§8.7, §8.9, §9 Run end states; `runs::stopped_offer`, `Rerunner`, `run_view::run_again`).
- Stop dialog and end states → say what running it again does per run kind; an out-of-credits stop says to add credits first (§8.7, §9; `run_view/model.rs` `Again`).
- Runs on another machine → running for an hour after they took their files, then unfinished but never called stopped or quiet: the words say where and when the run started and that deepsec-tui cannot see that machine; a revalidate or triage there gets a free cannot-tell step (review round 2 F14; §8.9, §8.11; `guidance::life_of`, `advice::elsewhere_step`).
- Setup → a stop inside the AI review gives no setup step; a pause at the coverage check opens the guide at its setup section, with no AI cost; a later full scan that finished, or a process run, ends the setup step; setup's own runs (the run ids the state names, a scan that is not done) never do (review round 2 F12; §8.1; `advice::setup_step`, `guidance::moved_on`).
- Change checks → at most 50 files per run, `50 of <N>` shown on Home, the hints list, the recipes screen and the Review; files the tool refuses or could not check are left out with their reason; files scanned again since their review are offered as "may have changed" (§8.1, §8.6, §8.12, §8.14; `guidance::read_git`, `advice::counted`).
- Review of a check → rows Recipe, Files and Left out, key `v`, the "checking the files" state before the launch, the launch refusals (§8.6, §8.11; `review.rs`, `review/files.rs`, `launch/list.rs`).
- Code folder → one root function for the guidance, the recipes and the launch; file-list drafts always pass it as `--root` (§8.6; `guidance::list_root`, `launch::list::list_root`).
- Trust → bound to what the dialog showed, including the shared git folder of a linked work tree; `t` on Home turns hints off when they are on (§8.1, §8.12; `trust::resolve`, `TrustStore::trust_shown`, `home.rs`).
- Git reader → git 2.45 or newer, only the trusted repository, a split index not read (§8.12; `gitfacts`).
- New pass → continues the newest pass while files are left in it (§8.14; `workspace::Passes::next`).
- Recipes screen → rows, facts and refusal words settled (§8.14; `recipes.rs`, `recipes/open.rs`).
- Key table → `r` prepares a new run, `v` files added, the unused `resume` row removed; the process option `--diff-working` is labelled unstaged and untracked, as its help says (§5, §9).

### Second review round of the guidance (2026-11-25)

Each line: what changed, where it is said, and the code.

- Setup killed in its own scan → still "continue setup": setup's own runs (the ids the state names, a scan not done) are not the user moving on (§8.1; `guidance::moved_on`).
- Runs on another machine → never called stopped or quiet; the step says where and when the run started and to check that machine first; a remote revalidate or triage gets a free cannot-tell step (§8.9, §8.11; `advice::elsewhere_step`, `Life::ElsewhereOld`).
- Stopped change check → its cost said by kind: a list made again leaves out the files already reviewed; only `--diff <ref>` reads all its files again (§8.7, §9; `model::CheckAgain`).
- Stopped re-check → from the run view the re-run keeps severity, `--force` and filter; from a record, which holds none, a note says it re-checks HIGH and up without a verdict (§8.9; `runs::RECHECK_KEEPS`).
- Sets at their limits → a set whose files are all left out keeps its line; a set git listed only in part has no paid mark and says how to narrow it; the content check takes its window with likely unreviewed files first, in byte order, so repeated runs reach files past it (§8.1; `advice::counted`, `workspace::check_paths_in`).
- Staged files → their own fact; a failed unstaged or untracked listing no longer hides them (§8.1; `advice::GitSummary::staged`, `REMINDER_STAGED`).
- Failed-files check → listed and launched against one folder (§8.6; `guidance::set_now`).
- Pull-request comment → covers one run's files; the end state says so. Decision for the launch code (`launch/list.rs`, now `launch/list/comment.rs`; not changed in that round): one comment file per run, with a number in its name, never removed before a run, not one appended file: deepsec overwrites the file it is given (cli.mjs 79359-79362), and a file per run also keeps two runs from removing each other's comment.

### Closing round 3 (2026-11-25)

Each line: what changed, where it is said, and the code.

- The app's own end → a SIGTERM or SIGHUP to the app, a lost terminal, a terminal error and the watchdog end a monitored deepsec with the stop's sequence, SIGINT and SIGKILL after 2 s, instead of passing the signal on and waiting 5 s (§8.7 Process groups; `tui::end_watched_children`, `run::STOP_GRACE`).
- Parent-death signal → SIGKILL for a monitored child, SIGTERM for a hand-over child (§8.7 Process groups; `run::process::end_with_parent`). Owner's decision: a monitored deepsec must not go on unseen when the tool itself dies.
- Run states → one rule, `advice::RunState`, for Home's advice, Past runs and the project picker: done, running, ended early, killed; a record from another machine past deepsec's hour reads `not known` (was `unfinished`). A record that says error on another machine within the hour is running, as the advice always counted it (was `ended early` in Past runs) (§8.2, §8.9; `advice::RunState::of`).
- Pull-request comment files → without a path of your own, a new file `<cache>/pr-comment-<project>.<pid>.<time>.<n>.md` for each run, never deleted, so they collect in the cache folder (README, GUIDE "For a pull request"; `launch::list::comment_path`).

### Closing round 5 (2026-11-25)

Each line: what changed, where it is said, and the code.

- Stop dialog → speaks of the moment you confirm, shows the live line `Now: <batches>`, and says that deepsec records no cost for a lost batch; the stopped end state says the lost batch's cost is not included (§8.7, §9; `run_view/draw.rs`, `model::lost_cost`).
- Money → a recorded 0 reads `no cost reported` (`unreported` in Past runs), never `$0.00` (§6; `ui::money`).
- Stopped runs in Past runs → files, findings and cost summed from the file records, marked `+` as at-least figures (§8.9; `workspace::recorded_so_far`).
- Stopped pass → runs again as that pass; when the records cannot tell, the Review says so (§8.9; `runs::rerun_process`, `RecordedSoFar::pass`).
- Pull-request comment → a written generated name gets a fresh one for the next run (§8.6; `review::fresh_comment`).
- Stop → ends the whole process group and names what it could not end (§8.7; `run::end_groups`, `run::Leftover`).
- Git reading → stopped by a newer request, a screen that left, hints turned off or trust withdrawn, also mid-command (§8.1, §8.12; `gitfacts::Cancel`).
- List file → one resolved lists folder for the name, the write and the removal (§8.6; `launch::list::lists_dir`).
- Refresh → a work tree stamp without git every 2 s, git on a change or every 2 minutes (every minute above 20,000 tracked files or on a split index), a slower look after 5 idle minutes, and a key catches up (§8.1; `guidance::watch`).
- enrich → any git setting changed between the Review and the launch refuses it (§7; `GitFacts::settings`).
- Liveness → one rule, `RunPhase::life_if_open`, under `advice::RunState::of`, the resume check and Past runs' re-check before a re-run (§8.9).
- Code → `launch/list.rs` split into `set.rs`, `comment.rs` and `write.rs`; the folder check and the lock without waiting moved to `privfile`.
