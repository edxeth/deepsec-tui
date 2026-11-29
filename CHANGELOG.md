# Changelog

## [Unreleased]

## [0.2.0] - 2026-11-29

### New Features

- **Next step and reminders**: Home tells you what to do next and which changed files deepsec has not looked at. See [How the tool guides you](README.md#how-the-tool-guides-you).
- **Recipes**: Everyday checks, such as your uncommitted changes or a branch like a pull request, open filled in with careful limits. See [Recipes](docs/GUIDE.md#recipes).
- **Send findings to a worktree**: Pick one of your repository's git worktrees and get the open critical and high findings there as markdown files, so a coding agent fixing them in that worktree gets one fixed list per round and never needs your main checkout's `.deepsec`. Pick a lower severity in the form when you want more. See [Recipes](docs/GUIDE.md#recipes).
- **A next step that ends**: Once nothing waits for a review, Home suggests checking what you are about to push, then your branch, and otherwise says that nothing is to be checked now and counts the open findings by severity; `w` opens the open critical and high ones. Uncommitted and staged changes stay reminders and never become a paid next step. See [How the tool guides you](docs/GUIDE.md#2-how-the-tool-guides-you).
- **Large checks say how large they are**: When a push or branch check needs more than one run, the Review shows how many files there are to read and about how many runs that takes, and suggests pushing in smaller pieces. See [How the tool guides you](docs/GUIDE.md#2-how-the-tool-guides-you).
- **How to keep it from becoming endless**: The guide now leads with a workflow that ends: act on critical and high findings, check each push, write known issues into `INFO.md`, and stop when a push check finds nothing critical or high. New routines cover pulled code and a full re-audit on purpose. See [How to keep it from becoming endless](docs/GUIDE.md#1-how-to-keep-it-from-becoming-endless).
- **Recipes renamed**: "Look at everything again with a new pass" is now "Full re-audit (on purpose)"; it says that it pays for every file again and reports known issues again. "Re-check serious findings after a fix" now says that it re-checks every finding in each file that holds a high or critical one.
- **In-app guide**: Learn the deepsec steps in order, what each costs and which mistakes to avoid, without leaving the tool. See [Using deepsec step by step](docs/GUIDE.md).
- **Live run view**: Watch a run inside the tool, with findings by severity, cost and a stop that really stops. See [Using the screens](README.md#using-the-screens).
- **Findings browser**: Search, filter and read findings and their suggested fixes in the terminal. See [Using the screens](README.md#using-the-screens).

### Breaking Changes

- Building now needs Rust 1.88 or newer. The README named 1.85 before. Update your toolchain with `rustup update` before `cargo install --path .`.
- `deepsec` is now found once at start, and only in `PATH` entries that are absolute paths. An empty entry or a relative one such as `.` is skipped, so a file named `deepsec` inside a scanned folder can never be run. If your `PATH` reaches deepsec only through a relative entry, add its folder as an absolute path.

#### The thinking step offers deepsec's own levels only
Refs: `5555cae`

The thinking step no longer has an "off" row, and it no longer offers "max" or custom levels from a Pi config. It shows "deepsec default (xhigh)" and those of deepsec's five levels (minimal, low, medium, high, xhigh) that the model supports.

Before, "off" sent no flag, so deepsec ran at its default, the highest level, and "max" was silently sent as xhigh. If a script relied on `--for` printing "off" or "max", read one of the five levels instead. A missing level means deepsec's default.

#### Script mode prints shell-quoted flags and checks its arguments
Refs: `5555cae`, `f0d7213`, `63847b6`

`--format deepsec` now prints flags quoted for a shell, so a value with a space stays one argument. Use it with `eval`, for example `eval "deepsec process $(deepsec-tui --for process --format deepsec)"`. A script that split the output on spaces must change.

`--format json` gains the keys `argv` and `values`, and `command` now holds the command name where it was `null`. An unknown `--format` and `--format slug` for a command without a model now exit with code 2; before, both fell back to other output. `slug`, `deepsec` and `json` refuse a model id that holds a control character.

`--for` now accepts all twelve commands, and it shows the settings step for every format. See [Script mode](README.md#script-mode).

### Added

- Added the commands `triage` and `init-project`, and every flag deepsec 2.3.16 offers for the twelve local commands, with rarely used flags behind an "Advanced" row.
- Added a project picker (`p` on Home) for workspaces that hold several projects. Commands receive the picked project.
- Added presets: the last settings of each command are remembered per workspace, and you can save, load, rename and delete named presets (`s` in a settings form). They live in `~/.config/deepsec-tui/presets.json` and never hold a run id, the project or request header values.
- Added the recipe "Send findings to a worktree". It lists the worktrees with `git worktree list` (git hints must be on), leaves out the checkout of the code folder and worktrees that are gone, and runs `deepsec export --format md-dir --out <worktree>/.deepsec-findings`. Before the export it writes `.deepsec-findings/.gitignore` holding `*`, so git ignores the folder by itself. This folder is the only place deepsec-tui writes into a repository, and only when you run this recipe in a worktree you picked. See [What it reads and writes](README.md#what-it-reads-and-writes).
- Added a findings browser: search with `/`, filter by severity, check result, type, path and agent, and read the full text and the suggested fix. Owner names stay hidden until you press `o`.
- Added a past runs screen that shows each run as done, running, ended early or killed, and offers to run a stopped run again.
- Added a review step before every launch. It shows the exact command line, who bills a paid run and the resolved path of `deepsec`, and it starts with the focus on "Back to settings".
- Added a provider pin: for `process` and `revalidate` the app sets `--ai-provider` to the provider of the model you picked, so deepsec does not route the run through Vercel AI Gateway unseen. You can clear it in the form. Script mode does not add it.
- Added an in-app guide (`guide` on Home) and the same text as [docs/GUIDE.md](docs/GUIDE.md): the steps in order, what each costs, routines for a commit, a push and a pull request, and common mistakes.
- Added `?` help on every screen, built from one key table, with a plain explanation of the words that screen can show.
- Added a size line to the Review of a check of chosen files that needs more than one run: how many files there are to read, how many go in this run and about how many runs in all. The push and branch checks add that a large push or branch reads every touched file.
- Added `--help`, `-h` and `--version`, and the options `--ascii` and `--no-color`. `NO_COLOR` is honoured.

#### A next step and reminders on Home
Refs: `e7d7aa5`, `7badb4a`, `a8d4ee6`, `de35e74`, `6c03725`, `63847b6`, `d6dbcdc`

Home now names the next sensible step for the project, read from the workspace: for example continue a setup, investigate waiting files, or re-check serious findings. `w` opens it and `m` lists all hints. Home reads the project again by itself, so a change made outside the tool shows within a few seconds.

Reminders say how many changed files deepsec has not reviewed in their current version: uncommitted files, commits ahead of your copy of the upstream, and the branch against the default branch. The count compares each file with the content hash in its deepsec record.

See [How the tool guides you](README.md#how-the-tool-guides-you).

#### Git hints that stay off until you trust a code folder
Refs: `989fd88`, `7badb4a`, `4c74fdc`, `f0d7213`, `880b091`

The reminders need git, and git can start programs named in a repository's own settings. So the tool runs no git command until you turn git hints on for a code folder with `t`. The trust is saved for the folder and the repository the question showed.

After that it uses only low-level read-only git commands and never fetches. It needs git 2.45 or newer; with an older git the hints stay off and one line says so. In a repository with a split index it shows commit counts but lists no files.

#### Recipes for everyday situations
Refs: `edff9cf`, `3599044`, `33e53c0`, `14b9528`, `a8d4ee6`, `4c74fdc`, `f1be58e`, `d6dbcdc`

The `recipes` row on Home lists thirteen named situations, such as "First audit of this repository", "Check my uncommitted changes", "Check what I am about to push" and "Check this branch like a pull request". Each opens the right command with settings filled in, and you still pass the review.

Paid recipes start with careful values: 50 files for `process`, HIGH and up for `revalidate`, and a first audit that stops before the per-file AI phase. A change check hands deepsec the exact files it counted, at most 50 per run; files already reviewed in their current version are left out.

See [Recipes](docs/GUIDE.md#recipes).

#### A live run view with a stop that really stops
Refs: `5555cae`, `b79c7c3`, `f058464`, `c35f02d`, `f1be58e`

Commands other than `init` and `setup` now run inside the tool, with batches, findings by severity, cost, elapsed time and a scrolling log. Costs below one cent show their digits, a run with no recorded cost shows "unknown", and a recorded zero shows "no cost reported".

deepsec does not stop on an interrupt when it runs the Pi agent: it carries on with the remaining batches. The stop therefore interrupts deepsec and ends it two seconds later. The dialog says which batch is lost, and that deepsec records no cost for a lost batch while the provider may still charge for it.

If the tool itself is ended or killed, the run it was watching is ended too. With a redirected stdout, deepsec's output is copied to it unchanged.

### Changed

- Changed the interface from a three-step wizard that exited after one command to an app with a Home screen. It works on dark, light and no-colour terminals and needs at least 80 by 24 cells; a smaller terminal shows a notice and accepts no action keys.
- Changed `scan`, `report`, `status` and `metrics`: choosing one no longer runs it at once. Each opens its settings and the review first.
- Changed `enrich`, which makes deepsec commit and push the workspace data folder with git. It is refused unless that folder is the top of its own git repository, shows the real push addresses, refuses git settings that would push more or run a program, and asks you to type `push`.
- Changed where the model list comes from: the Pi copy that deepsec ships, so the picker shows the models deepsec can run. Your own providers from `models.json` still appear.
- Changed the Pi config folder lookup to read `PI_CODING_AGENT_DIR`, the name Pi itself uses. `PI_AGENT_DIR` is still read when the other is unset.
- Changed `init` and `setup` to keep deepsec's own full-screen view. The tool hands the terminal over and shows the result on Home afterwards.
- Changed paid commands on Home to carry a `$` mark. Holding Enter never starts a command: Enter is ignored for a moment after a new screen appears.
- Changed the next step on Home after the high and critical findings are re-checked: first the push check, then the branch check, otherwise a line that says nothing is to be checked now with the open findings counted by severity. Uncommitted and staged changes no longer become the next step; they stay reminders.
- Changed "Send findings to a worktree" to export critical and high findings by default (`--min-severity HIGH`). Pick a lower severity in the form for more.
- Changed the recipe "Look at everything again with a new pass" to "Full re-audit (on purpose)".
- Changed the guide: it leads with how to keep the work from becoming endless, the main routine is the check before a push, the weekly full scan is replaced by a check of pulled code and a full re-audit on purpose, and the paid steps are described as deepsec 2.3.16 runs them.
- Changed text that comes from scanned code, deepsec output or config files: terminal control sequences are removed before it is shown.

### Fixed

- Fixed a spend cap such as `0.5`, an empty number field or a mistyped number silently meaning "no limit". A value is now sent as typed or refused with a message that names the field.
- Fixed values with spaces being split into several arguments, for example a path prefix or an output folder. deepsec now receives each value as one argument.
- Fixed the terminal staying in raw mode on the alternate screen after a crash or a signal. It is now restored on every exit, also when the terminal window closes.
- Fixed a deepsec run that was killed by a signal being reported as success. The exit code is now 128 plus the signal number.
- Fixed `setup` failing with "no projects found" when started from the repository root. Every workspace command now runs inside the workspace, which is also found from a sub-folder.
- Fixed `--agent-dir` choosing models from one Pi config while deepsec ran with another. deepsec now gets the same folder.
- Fixed the command banner being printed to stdout, which broke a redirected JSON export. The tool's own text now goes to stderr, and stdout carries only deepsec's output.
- Fixed a filter in the model picker that let you pick a model that did not match, and a typed git ref that a later choice could not replace.
- Fixed `export` allowing the `md-dir` format without an output folder, which deepsec rejects.
- Fixed the model list differing from Pi's own: overrides, `enabledModels` patterns, comments in `models.json` and the default provider now follow Pi's rules.
- Fixed a crash when pressing Right on the "start" row.
- Fixed `--for enrich` being rejected although the menu offered enrich.
- Fixed Home still saying there is no workspace after `init` made one, until the tool was restarted. Home now shows the workspace and projects as they are on disk each time you come back to it, also a project that `init-project` added.

### Removed

- Removed the "off" and "max" rows of the thinking step. See Breaking Changes.
