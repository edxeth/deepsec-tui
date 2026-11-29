# Screens: how to add one

A guide for adding a screen to deepsec-tui or changing one. DESIGN.md says what a screen must look like and say; this file says how the code is put together. Every name below is in the code today (src/app/, src/ui/, src/tui.rs).

## The shell in one paragraph

`App` (src/app/mod.rs) holds a stack of screens, the `Ctx` they share, the current context-line note and the help overlay. The event loop in src/tui.rs feeds it key events, resizes and ticks, draws it, and acts on the `Outcome` it returns (`Continue`, `Quit(code)`, `Handoff(plan)`, `Print(draft)`). The app has no terminal code, so a whole flow runs under tests with ratatui's `TestBackend`.

## Where the screens are

One file per screen under src/app/screens/ (larger ones have a folder with helpers and `tests.rs`):

| Screen | Type and constructor | Pushed by |
|---|---|---|
| Home | `home::HomeScreen::new()` | the app at start |
| Error screens | `error::ErrorScreen::pi(ctx, from_command)`, `no_workspace(ctx, at_start)`, `no_deepsec(ctx)` | startup; `screens::start_command` |
| Model | `models::ModelsScreen::new(draft, ctx)` | `screens::first_step` for commands that use a Pi model |
| Thinking | `thinking::ThinkingScreen::new(draft, pi_levels, ctx)` | Model |
| Settings form | `form::FormScreen::new(draft, ctx)`; `form::DiscardDialog::new(changed)` | Thinking, or `first_step` for commands without a Pi model; the Review's Back from Past runs or the run view (`Replace`) |
| Presets | `presets::PresetsScreen::new(settings, ctx)` | Settings form, key `s` |
| Review | `review::ReviewScreen::new(draft, ctx)`; the list of a check `review::files::FilesView` (key `v`) | Settings form (`r`), Past runs and the Run view (`r`: a new run of a stopped one, through `runs::Rerunner`) |
| Live run view | `run_view::RunViewScreen::new(plan, ctx)` via `run_view::launch(plan, ctx)` | the app, on `Action::Launch` |
| Project picker | `projects::ProjectsScreen::new(ctx)` | Home, key `p` |
| Findings | `findings::FindingsScreen::new(ctx)`; detail `findings::detail::FindingScreen`, files in error `findings::errors::ErrorsScreen` and `ErrorDetail` | Home, Run view (`enter` after a run with findings) |
| Past runs | `runs::RunsScreen::new(ctx)` | Home; `guidance::activate` |
| What now (hints list), trust dialog | `hints::HintsScreen::new(guidance, ctx)`, `hints::TrustDialog::for_guidance(&guidance)` | Home, keys `m` and `t`; the list's `t`; `guidance::activate` (`trust-git`) |
| Recipes | `recipes::RecipesScreen::new(ctx)`; `recipes::open_recipe(id, &guidance, ctx)` | Home's `recipes` row; `guidance::activate` for a recipe answer |
| Worktrees | `recipes::worktrees::WorktreesScreen::new()`; an offered row opens `recipes::worktree_draft(path, ctx)` | `recipes::prepare` for the recipe Send findings to a worktree |
| Guide | `guide::GuideScreen::new(ctx)`, `guide::GuideScreen::at_section(ctx, id)` | Home's `guide` row; `guidance::activate` (`guide`) |

To add a screen: create its file, add `pub mod <name>;` to src/app/screens/mod.rs, and push it from the screen that leads to it with `Action::Push(Box::new(...))`. Nothing else in the shell needs a change.

## The trait (src/app/screen.rs)

A screen is a value behind `trait Screen`. It changes only its own fields; everything else is an `Action` it returns. Required: `title`, `keys`, `on_key`, `draw`. Optional, with defaults:

- `heading()`: the screen's name in the header (default: `title()`; flow screens give `Settings for <cmd>` and so on). A box on the screen then leaves out a title that would repeat it (`pane(theme, "", …)` draws no title).
- `crumbs()`: the steps it adds to the path that help shows under `Where you are` (the first step of a command flow adds the command name before its own title). The header shows no trail.
- `typing()` / `on_text(ev, ctx)`: type mode. While `typing()` is true every key except F1 goes to `on_text`; ctrl+c arrives there as an Esc and never quits.
- `on_quit(ev, ctx)`: q or ctrl+c; the default quits with `app::QUIT_CODE` (1). The run view asks first.
- `context(ctx)`: the context line when no note is showing. Give whole values; the app wraps them to 1 to 3 rows and ends a fourth with `…`. `widgets::context_parts` keeps the whole parts that fit and drops the rest from the end.
- `on_enter(ctx)`: called once when pushed; start background work here.
- `on_return(value, ctx)`: the value the screen above handed back with `Action::PopWith`.
- `on_resume(ctx)`: the screen is on top again: the screen above it left (`Pop` or `PopWith`; called before `on_return`), or a hand-over to deepsec ended (`App::after_handoff`). Use it to read again what a run or another screen may have changed; Home asks for its guidance here. Not called on the first push (that is `on_enter`).
- `on_message(msg, ctx)`: a message from background work this screen started.
- `on_tick(ctx)`: about four times a second, only for the top screen: clocks, and the refresh of Home, the hints list and the recipes screen (`guidance::watch`).
- `on_focus(ctx)`: the terminal regained focus (the app asks for focus reports; a terminal that does not send them never calls it). Only the top screen gets it.
- `help_extra(ctx)`: extra help sections (legends).
- `quiet_keys()`: keys that act but are not hinted or listed in help, because a listed key does the same (Past runs: enter does what r does). Dispatched after the listed keys.
- `key_help(key)`: this screen's help text for a key when the key table's general text does not fit (Findings: x removes filters, not presets).
- `help_available()`: false in dialogs, filter panels and option lists: no `? help` hint and `?` does nothing.
- `run_going()`: true while a run is going; the too-small screen then says so and ignores q and ctrl+c.
- `overlay()`: a dialog pushed as a screen; the app draws the screen below first.

Actions: `None`, `Push`, `Pop`, `PopWith(value)`, `Replace`, `Quit(code)`, `Launch(draft)`, `Note(note)` (helpers `Action::note`, `ok`, `err`, `warn`; shown until the next key), `NotePaged(note)` (pages when it needs more than 3 rows), `Spawn(job)` (helper `Action::spawn`), `SetProject`, `SetProjects`, `SetPi`, `Batch(vec)`, `StartFailed(reason)` (a launched screen could not start deepsec: the app removes it, puts the wizard back with the Review on top and shows `✗ Could not start deepsec: <reason>.`).

Values handed between screens: `screens::ProjectChosen(id)` (project picker to Home), `screens::FlowBack(draft)` (esc down a command flow keeps the later settings), `presets::Settings` (Presets to the form, applied with `FormScreen::apply_settings`), `findings::detail::OwnersShown` (detail to list).

## Keys (src/app/keys.rs)

One table: each `KeyId` has a key name, an ASCII name, a hint label, a help text (`KeyId::def`) and a matcher (`KeyId::matches`). `keys()` returns the ids that act in the current state, in hint order. The app dispatches a key to the first listed id that matches, draws the hint line from the same list (`? help` first; pairs drop from the low-priority end, never help or the way back) and builds the help overlay from it. Help, esc (`KeyId::Back`) and q / ctrl+c (`on_quit`) are always handled, listed or not.

To add a key: add a `KeyId` variant, its `def` row and its matcher, and keep the key table of DESIGN.md §9 in step (one meaning per key across the app, §5). In type mode list the type-mode ids (`Save`, `Cancel`, `F1Help`; filters `Keep`, `Clear`, `F1Help`; the enrich box `Next`, `Cancel`, `F1Help`).

Helpers: `keys::nav(ev)` and `apply_nav(cursor, len, page, nav)` for lists (arrows, j/k, g/G, Home/End, PgUp/PgDn, ctrl+u/d), `keys::horizontal(ev)` for left and right, `keys::is_ctrl_c`, and `app::input::LineInput` for a one-line text input (`handle`; `view_clean(cells, ascii)` gives the cleaned slice and the cursor column, so draw an input with it, never with the raw `view`; the Review's enrich box uses its own `review::clean_view` to the same end; `with_controls()` keeps a typed tab or ctrl+letter, for form fields whose validation refuses it with a message).

## Ctx (src/app/ctx.rs)

What every screen can read: `theme`, `size`, `start_dir`, `agent_dir`, `pi` (`PiState::Loaded`, `Missing`, `Failed`, `NoModels`), `baseline`, `workspace`, `projects`, `project`, `script` (set in `--for` mode: the Review prints instead of launching), `program` (the absolute path of deepsec found at start), `path_env`, `presets_dir`. Methods: `wide()` (120 columns or more), `prose(cells)` (100 cells above 160 columns), `config()`, `project_summary()`, `program_lookup()` (`ProgramLookup::Found(path)`, `OnlyRelative(entries)` or `Missing`, with `problem()` naming the fix; absolute PATH entries only), `program_found()`, `presets_dir()`. `Ctx::for_tests()` gives a context with a fresh temporary presets folder, so a test never touches the real store. The workspace is found at start; each time Home is shown again (after a hand-over, a run or any screen above it) the app reads `workspace` (looked for again from `start_dir` while there is none), `projects` and `project` (kept while it is in the list) as they are on disk now (`App::reread_workspace`), so a workspace made by init or a project added by init-project shows without a restart.

## Drawing (src/ui/)

- Frame: the app draws the header, the context line and the hint line; `draw` gets only the body `area`. Sizes: `widgets::MIN_COLS` and `MIN_ROWS` (80 × 24; below that the app draws the too-small screen), `WIDE_COLS` (120).
- Panes: `widgets::pane(theme, title, right, focused)`, `pane_clean` for a title from outside, `more_marks` for the `↑ n more` and `↓ n more` marks, `scroll_offset(cursor, len, height)`.
- Rows: draw list and form rows into `widgets::row_area(inner)` with `widgets::list_row_cols(theme, selected, focused, marker, spans, cells)`: cursor at b+1, marker at b+2, cells from b+4 (DESIGN.md §6). Headings start one space in.
- Other widgets: `button`, `dialog` (dims behind, clears its box, danger border), `draw_empty`, `draw_error`, `draw_error_scrolled`, `marker`, `tilde`.
- Times: `time::iso_short_local(iso)` and `time::short_local(secs)` give a run's time as `Nov 24 13:15` in local time, the one form of Home, the Project picker and Past runs; `time::short_at(secs, offset)` takes the zone as an argument, for tests.
- Text: `text::width`, `fit(text, cells, Fit::End | Fit::Mid, theme)`, `pad`, `wrap(text, cells, indent)` (breaks at spaces; a word wider than the row breaks after its last `/` that fits), `wrap_path(path, cells)` (breaks after a `/`), `wrap_line` (styled), `fit_clean` and `wrap_clean` for `CleanText`.
- Command lines: never draw them as text. `launch::command_line(argv, ascii)` gives the one-line form (the copy, notes, the log line) and `launch::command_rows(argv, cells, 2, theme.g.broken, theme.ascii)` the rows: each argument byte for byte, `$'...'` for controls and invisible characters (and for non-ASCII text in ASCII mode), breaks only between arguments (DESIGN.md §6 Command line). `ui::text::wrap_command` collapses runs of spaces and is used only by its own tests.
- Text from outside the program (files, deepsec output, the Pi config, preset names) goes through `clean::clean` or `clean::clean_line` first (DESIGN.md §6 Clean text).
- Theme: use only the tokens of `Theme` (`text`, `dim`, `strong`, `head`, `sel`, `sel_unfocused`, `border`, `border_focus`, `button`, `button_focus`, `button_off`, `input`, `changed`, `cost`, `err`, `ok`, `warn`, `danger`, `fill`), the `severity()` and `verdict()` looks, and the glyphs in `theme.g` (Unicode or ASCII). `Theme::on_selected` takes the colour off markers on a reversed row. Never a background colour, never `Color::DarkGray`.
- Clip rule: draw text with `widgets::draw_lines(f, area, lines)`; a line wider than its area is recorded as a fault.

## The top block of Home (src/ui/topblock.rs)

Home draws up to four one-row lines above the command list: the next step, the reminders and the code folder (`HomeScreen::all_top_lines`, cut to the rows there are by `top_lines`, whose last row then reads `<n> more lines` with `m all hints`). The words come from the guidance (below); to add a line:

- build a `TopLine::new(Mark::Warn, text)` (marks: `None`, `Warn`, `Danger`, `Cost`, `Ok`, `Err`); text from outside must pass `clean_line` first; add `.cut(Fit::Mid)` for a line that ends in a path and `.hint(KeyId::…, "label")` for a key that acts on Home (add the key to `HomeScreen::keys` too);
- put it into the vector `top_lines` returns, in priority order: `topblock::MAX_LINES` (4) are drawn, the rest are left out; the list box gives up the rows the block takes (at 80 × 24 it scrolls);
- the block keeps the clip rule itself: one row per line, the hint whole while the text keeps 12 cells, the text cut with `…`. Its tests are in `ui/topblock.rs`; the whole-app tests cover Home at every size.

Background facts for a line are read by the guidance job, never in `draw`.

## The guidance job (src/app/guidance.rs and src/app/guidance/)

The module is split by concern: `guidance.rs` holds the job (`gather`), trust (`trust_of`, `set_trust`), the git reading (`read_git`) and `set_now`; `guidance/request.rs` the `Request`, its `Update` and the `Gather` counter; `guidance/facts.rs` the workspace facts; `guidance/liveness.rs` whether a recorded run lives; `guidance/root.rs` the one root function; `guidance/sets.rs` the file sets; `guidance/watch.rs` the refresh.

`guidance::job(Request::new(ctx, generation))` returns an `Action::Spawn` that sends `Update`s (each with the request's generation) to the screen that started it: first the advice from the workspace facts (`crate::advice::advise`), then, only for a code folder the user trusted (`crate::trust`), a second one with the git facts (`crate::gitfacts`) and the file sets (`Guidance::files`). Home starts it in `on_enter`, `on_resume`, after a project change and after trust was turned on or off, and keeps only the update of its newest request (`HomeScreen::take_update`). The request counter is `guidance::Gather`: Home, the hints list and the recipes screen (and Past runs' `Rerunner`) each keep one; `next(ctx)` or `next_for(ctx, project, root)` makes a request with a newer generation and shares that generation with the job (`Request::with_latest`), so a job whose generation is no longer the newest stops between records instead of reading on, and `takes(&update)` drops an update of an older request. Do not keep a generation by hand.

The refresh (`guidance::watch`): while Home, the hints list or the recipes screen is the top screen, its `Watch` looks for a change every `watch::CHECK_EVERY` (2 s) from `on_tick` and at once from `on_focus`; each screen calls `Watch::on` with the `watch::Cause` (`Tick`, `Focus` or `Key`), and passes every key to it first (`on_key`, and `on_text` on the recipes screen), so a key after an idle spell catches up. A look (`watch::changed`) parses no record and runs no git: it compares the `watch::Stamp` the shown guidance was read from (taken by `gather` before it reads: the metadata of every entry below the project's data folder, the config file, the setup lock and the trust store's folder; whether the processes of the run records that say running or error, and of the setup lock, still live; for a code folder the git reader's own consistency stamp `gitfacts::Stamp`, the metadata of the files the last reading listed, and the work tree stamp: every tracked file of the last full reading, up to `gitfacts::TRACKED_CAP` (20,000), and its folders). Only on a change does the screen gather, quietly (`watch::quiet_job`: only the last update is sent, so the old lines stay until the new ones are ready). With git hints on, a full reading also runs every `watch::GIT_EVERY` (2 minutes), or every `watch::GIT_EVERY_UNSTAMPED` (1 minute) without a work tree stamp (above the cap, a split index). After `watch::IDLE_AFTER` (5 minutes) without a key or focus report the look runs every `watch::IDLE_CHECK_EVERY` (30 s) and no timed full reading runs. A git reading has a cancel signal (`gitfacts::Cancel`, made by `cancel_for` in guidance.rs): a newer generation of its `Gather`, a dropped `Gather` (the screen left) or a trust grant that no longer holds stops it before its next git command and kills a git command that is running; a stopped reading sends no update. One look or quiet gathering at a time; a look answered after the screen lost the top (no tick for a second) gathers nothing. Nothing ticks below the top screen, so nothing is read while a run view is on top.

Liveness: a run's process outranks its record while it lives, the record decides once it is gone (deepsec writes `error` into an interrupted run's record before its process ends, and `done` later). `advice::RunState::of(phase, life)` is the one rule for the state of a run and its word (`done`, `running`, `ended early`, `killed`, and `not known` for a run on another machine past deepsec's hour): `advice::run_facts` (Home's advice), Past runs and the project picker's last-run words use it; the liveness under it is `workspace::RunPhase::life_if_open` (an open record, running or error, asks its process), which `FileSummary::counts`, `launch::check_resume`, the refresh's process list and Past runs' re-check before a re-run share. Use `guidance::life_of` (or `launch::run_life`) for the process, never the phase alone. A screen that shows guidance holds a `Guidance` value (the hints list gets a clone) and never runs git itself. Git is read only through the trust grant: `read_git` looks up the saved `TrustEntry` and calls `gitfacts::Reader::read_granted(&grant, &cancel)`, which refuses a repository other than the granted one, checked again before each git command. On a split index the reader gives the counts ahead and behind but no files; the advice then shows `Upstream::Counted` / `BranchVsDefault::Counted` (the counts, and why the files cannot be listed).

One root function decides the code folder deepsec reads a project's files in: `guidance::list_root(ws, project)` (the root the workspace config declares, else project.json's `rootPath`). A guidance request asks it through `guidance::request_root(ws, project, summary_root)` (falling back to the summary's folder only so that trust and the git facts can say why that one is not used): `Request::new`, Home's first load and Home's project picker all use it, and Home's code folder line shows the request's folder. The guidance computes its git sets against it (`checked_root` refuses another folder), the failed-files set uses it, and the launch side wraps it in `launch::list::list_root(draft, ctx)` (the draft's own `root` first). `launch::list::with_recipe_list` always passes it as `--root` for a file-list draft. Do not resolve a project root anywhere else.

## Opening the guide or a recipe

The next step and each reminder carry an `advice::Answer`: `Recipe(id)` or `Screen(id)`. `guidance::activate(answer, &guidance, ctx)` turns it into an action: a recipe goes to `recipes::open_recipe(id, &guidance, ctx)` (the command flow with the recipe's values, or a note why not; never a launch), a screen id to its screen (`guide`, `past-runs`, `findings`, `findings-serious` (the findings browser on the open critical and high findings, `FindingsScreen::open_serious`), `status`, `init-project`, `trust-git`). From your own screen, push `guide::GuideScreen::new(ctx)`, or `GuideScreen::at_section(ctx, id)` with an id of `guide::section_ids()` (the stable ones are `guide::STABLE_IDS`, kept by a test); call `open_recipe` with an id of `crate::deepsec::recipes()`.

A run again is never a resume. `runs::stopped_offer(kind, scope, triage, failed)` maps a stopped run to its `Offer`, and `runs::Rerunner::open` builds the draft: a re-run recipe's careful values with the project and the recipe link (`rerun_draft`), or for a change check `recipes::rerun_check_draft` (process with `--diff <ref>`, or no files when the list is lost; the `rerun-direct` link, so it is never saved as last used, and `--root` from `launch::list::list_root`), or the matching check recipe after a fresh guidance job (`Rerunner::on_message`). The model and level of the stopped run are kept when the Pi config has the model. Past runs and the run view both use it; neither sets `run-id`.

## Private files

`crate::privfile` is the one way the tool's own stores lock, read and write: `create_private_dir` (0700), `lock` (an exclusive `flock` on a lock file, 0600, never through a symbolic link, waited for at most a bound), `try_lock` (the same lock on an open file, without waiting), `owned_private` (a folder of this user that nobody else can write to and that is not a link), `read_private` (no final symbolic link, no FIFO or device, a size bound), `read_regular` (the same through links, for a user's config file) and `write_private_atomic` (a fresh 0600 temp file, synced, renamed over the target). The presets store, the trust store and the run lock (`launch::RunLock`) go through it; use it for any new file in the tool's config folder. The list files of a check live in the cache folder and are written by `launch::list` itself, split by concern: `list.rs` holds `with_recipe_list` and `prepare_list`, `list/set.rs` computes the set (`list_root`, `check_job`, `fit_names`), `list/comment.rs` names the pull-request comment file, and `list/write.rs` makes the lists folder (`lists_dir`: `<cache>/lists`, 0700, a cache link resolved once), writes the file (created exclusively with `openat`, 0600) and sweeps what a crashed copy left (`sweep_lists`).

## Background work

Return `Action::spawn(|reporter| { ...; reporter.send(MyMsg { .. }); })`. The job runs on its own thread; each message comes back to the screen that started it, in `on_message`, on the UI thread (downcast it). `send` returns false once the app is gone; stop then. Messages for a screen that left the stack are dropped. Never block in `on_key` or `draw`. The app has background work of its own (recording the last used settings at a launch); its result comes back as `Envelope::AppNote` and is shown on the context line, added after a note that is already there.

## Launching a command

`Action::Launch(draft)` hands the draft to the app (`App::launch`). In script mode the app returns `Outcome::Print`. Otherwise it builds the plan with `launch::prepare(draft, ctx)`, which returns the plan and, for a run id typed in the settings, a `launch::RunLock` (argv, folder, the absolute deepsec program from `program_lookup`, the resume guard `check_resume` when run-id is set, which takes the lock, for enrich the git recheck `check_git`, for a check with a file list `launch::list::prepare_list` (the set read again and compared with the Review's, the list file written; the Review runs `launch::list::check_job` first, off the interface thread); `launch::with_current_project` adds the current project where `launch::fills_project` says so); an error stays on the Review as a note; records the last used settings in a background job (`App::record_last_used`, which calls `screens::presets::record_settings`; never on the interface thread, because the presets lock can be busy), and calls `run_view::launch(plan, ctx)`. The app holds the run lock until the child has exited: for the run view until that screen leaves the stack or its `run_going()` turns false (`App::release_holds`), for a hand-over until `App::after_handoff`. A start that fails before a child exists drops it at once.

- init and setup (`spec().takes_over_terminal`) give `Launch::Handoff`; the event loop hands the terminal to deepsec (`RunPlan::run_handoff_until`: the child leads its own process group, which becomes the terminal's foreground group; a SIGTERM or SIGHUP to the app goes to that group, then SIGKILL after 5 s), and `App::after_handoff` returns to Home with one message per exit kind.
- every other command runs in the live run view (`RunMode::Monitored`); the stack becomes [Home, Run view]. When deepsec-tui's stdout is not a terminal, `tui::child_stdout_copy()` makes the plan copy the child's stdout there unchanged. When the app ends (quit, SIGTERM, SIGHUP, panic), dropping `RunViewScreen` ends the child with the stop's sequence (`run::end_groups`): SIGINT to its process group, up to `run::STOP_GRACE` (2 s) for the whole group to end, SIGKILL to what is left; it returns a `run::Leftover` per group, whose `words()` name what it could not end (the run view logs them, the app's end prints them on stderr). A monitored child has SIGKILL as its parent-death signal (Linux), a hand-over child SIGTERM (`run::process::end_with_parent`). A copy to stdout that failed or did not finish turns a 0 exit into 74 when the user quits (`run_view::model::quit_code_after`).

`run_view::RUNS_TEXT` is the `Runs` row of Home's help for the selected command; change it together with `launch`. A new screen that starts its own child must end it the same way when it is dropped. The run view also registers its child with `tui::watch_child(control)`: when the app gets SIGTERM or SIGHUP, or the terminal goes away, the event loop (or the watchdog) ends every child on that list with the same sequence (`tui::end_watched_children`) before the terminal is restored.

## Testing a screen

- Build a `Ctx` with synthetic files in a temp folder (see `fixture_or_skip`, `fixture_with_or_skip` and `fixture_with` in src/app/tests.rs; a test that needs git skips with a line naming it when no git runs, `gitfacts::testgit::git_or_skip`), make an `App` with `App::new(ctx, Box::new(HomeScreen::new()))` or push your screen, run background jobs with `app.wait_jobs()`, feed keys with `app.handle_key`, and assert on `app.titles()`, `app.note()`, the `Outcome` and the drawn rows (the `render` helper draws into a `TestBackend`).
- A launch is checked at a fake `deepsec` script put first in PATH that logs its argv, folder and environment (`ran` and `run_fake` in src/app/tests.rs). Never start a real deepsec run in a test.
- Clip rule: `crate::ui::cliptest::check(w, h, |f| app.draw(f))` returns every cut line and every border that text was drawn over. Add your screen's states to `golden_clip_rule_for_shell_screens` in src/app/tests.rs, or call `check` in your own tests, at 80×24, 100×30, 120×36 and 160×40.
- Assert layout facts (a value is whole, a column starts at a cell, a key is hinted), not whole screens. Put the tests in the screen's own `tests` module or `tests.rs` file.
