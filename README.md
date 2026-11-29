# deepsec-tui

deepsec-tui is a terminal app for [deepsec](https://github.com/vercel-labs/deepsec), a tool that audits code for security problems. You pick a deepsec command, a model and the run settings in a few screens. deepsec-tui shows you the exact command line, runs it, and lets you read the results. It takes its models from the config of the [Pi coding agent](https://github.com/earendil-works/pi-coding-agent).

## Why I built this

I use deepsec to audit my repositories. deepsec uses the Pi agent as one of its backends, and it reads the models from the Pi config. A Pi config can hold many models from many providers. deepsec asks for a model, a thinking level, and run settings as command-line flags.

The flags are hard to remember, and they have real costs. One provider rejects more than two parallel sessions. One model stops with a timeout at the highest thinking level. A wrong setting wastes money or stops a run.

So I built deepsec-tui. It shows the models I actually have, the settings that matter, and the deepsec default for each field. It shows me the full command before anything runs. Then it runs the command, shows the progress, and lets me browse the findings.

## What it does

deepsec-tui covers 12 local deepsec commands: `init`, `setup`, `init-project`, `scan`, `process`, `report`, `revalidate`, `enrich`, `triage`, `status`, `export` and `metrics`. It does not cover `sandbox` and `sandbox-all`. Five commands call an AI service and cost money: `init`, `setup`, `process`, `revalidate` and `triage`. The others use no AI. On Home a paid command carries the mark `$`; a command without a mark has no AI cost.

The app opens on the Home screen. This is a text rendering at 80 by 24 with sample data (a workspace whose 12 files wait for an AI review, git hints not yet on); the list scrolls:

```
 deepsec-tui  Home               ~/src/web-store/.deepsec  ·  project web-store
  $ Next: 12 files wait for an AI review: review them                    w open
    Git hints are off for this project: turn them on to see change…   t turn on
    Code folder  ~/src/web-store
┏━ Commands ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ ↑ 2 more ━┓
┃   guide        How deepsec works, step by step                               ┃
┃ Set up                                                                       ┃
┃   init         Create a workspace, run the first audit         $             ┃
┃   setup        Continue an interrupted init                    $             ┃
┃   init-project Add another project to this workspace                         ┃
┃ Find                                                                         ┃
┃   scan         Find candidate spots with pattern rules                       ┃
┃›  process      Investigate candidates with AI                  $             ┃
┃ Check                                                                        ┃
┃   revalidate   Re-check findings for false positives           $             ┃
┃   triage       Sort findings into P0, P1 and P2                $             ┃
┃ Share                                                                        ┃
┃   enrich       Add git history and owners, then push           ! git push    ┃
┃ Read results                                                                 ┃
┃   findings     Browse findings in this project                               ┃
┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ ↓ 5 more ━┛
 An AI agent reads each candidate file and writes findings with a fix. $ Uses
 AI and costs money.
 ? help   ↑↓ move   enter open   w next step   m all hints   t git hints
```

## How the tool guides you

The top of Home names the next step that fits the state of your workspace, for example files that wait for an AI review or serious findings that were never re-checked, and `w` opens it. Under it, reminders state what deepsec has not looked at: files changed and not committed, commits not pushed, and a branch not yet checked like a pull request. Each counts the files "not reviewed in their current version" (their content differs from what deepsec reviewed, or deepsec never reviewed them), the files that "may have changed since their last review" (deepsec scanned them again after it, so their state is unknown), and the files "left out", which a check never passes (see below). "Ahead of your copy of origin/main" compares with the remote branch as your git last fetched it; the tool never contacts the server. `m` lists every hint with the files it counts and the reason for each file left out.

The changed-files line counts only your code. Files of the deepsec workspace inside the repository (its config, `tech.json`, `revalidation/` and the rest of the data folder) are left out before counting, and the line says how many: "3 files changed, not committed (0 staged, 2 unstaged, 1 new; 2 workspace files left out)". The headline, the breakdown and the list under `m` count the same files.

Home, the hints list and the recipes screen read the project again by themselves while they are on top. Every 2 seconds they look for a change without running git: the workspace's records, its config and setup lock, whether a recorded run's process still lives, and, with git hints on, the repository's HEAD, index and refs and every file git tracked at its last reading (up to 20,000) with their folders. So an edit to a tracked file shows within about 3 seconds. They also look when the terminal regains focus (if the terminal reports focus). They read everything again only when the look sees a change. With git hints on, git also runs at least every 2 minutes, for what the look cannot see, such as a new file in a folder that holds no tracked file. In a repository with more than 20,000 tracked files, or with a split index, the look cannot see an edit to a tracked file, so git runs every minute there. After 5 minutes without a key or a focus report, the screen looks only every 30 seconds and runs git only when that look sees a change; the next key looks at once. The old lines stay until the new ones are ready. Nothing is read while a run is on screen. Turning git hints off, choosing another project or leaving the screen stops a git reading at once, and ends a git command that is still running.

Git hints are off until you trust a code folder. Until then Home reads only the workspace and runs no git command, and `t` asks before it turns git hints on. The dialog shows the code folder and its repository (for a linked work tree also the git folder it shares), and trust is bound to exactly what it showed: the answer is saved in the tool's config folder only if neither changed while the dialog was open. Every reading compares the repository with that saved approval: the work tree, the git folder and the shared git folder that git reports must be the ones saved when you turned hints on, otherwise hints say which one differs and read nothing. The check runs again before each git command, so a repository replaced during a reading, or trust withdrawn during it, gets no further command and shows nothing. `t` turns them off again. Git hints need git 2.45 or newer. The tool then runs only low-level read-only git commands, in the trusted repository only, with the repository's own hooks, filters and other configured programs switched off, and no network. Reading leaves the git folder as it was, with one exception it avoids: git changes a file whenever it reads a split index (`core.splitIndex`). In such a repository the staged, unstaged and new files are not counted, and the lines about commits not pushed and the branch still show how many commits you are ahead and behind, and say that git cannot list their files there: "1 commit ahead of your copy of origin/main; git cannot list their files here (the git setting core.splitIndex is on, ...; with it off, git hints list them)".

The row **recipes** lists everyday situations, such as "Check what I am about to push" or "Re-check serious findings", each opening the right command with careful values filled in (at most 50 files, high and critical findings only, a first audit that stops before the per-file AI work). The checks of your changes pass deepsec an exact list that the tool makes again when you press Run: the files not reviewed in their current version and those that may have changed, at most 50 per run (run it again for the next ones). Files reviewed in their current version are left out. So are files the tool refuses to read (a symbolic link, not a regular file, over 8 MiB, a name deepsec cannot read from a list) and files it could not check; they are counted and named, also when every file of a set is left out. A set git could list only in part (more than 5000 files) gets no paid step. When git cannot list a set at all, the recipe says why ("Git cannot list these files here: ..."). A check of chosen files does not offer the file limit or the path filter, which deepsec ignores there. The recipe "Send findings to a worktree" lists the git worktrees of the code folder's repository (with git hints on) and copies the open critical and high findings as markdown files into `.deepsec-findings/` of the one you pick, so a coding agent fixing findings there gets its own copy and never touches the main checkout's `.deepsec` (see What it reads and writes). A run that stopped is never resumed: the next step, Past runs and the run view open a new run. Every paid step, whether from a recipe, the next step or your own settings, still passes the Review screen before anything runs.

The row **guide** shows [docs/GUIDE.md](docs/GUIDE.md) inside the app: how to keep the work from becoming endless (act on critical and high findings, check each push), the steps of deepsec in order, what each costs, routines for a push, a pull request, pulled code, a full re-audit and fixed findings, and common mistakes. `/` searches it and `tab` lists its sections.

## Using the screens

From Home you go through these steps:

1. **Project.** `p` picks another project in the current deepsec workspace. A workspace is the `.deepsec` folder where deepsec keeps its config and results.
2. **Model.** Commands that use the Pi agent ask for a model. The list groups models by provider and follows your `enabledModels` patterns from the Pi settings.
3. **Thinking level.** This sets how much the model reasons before it answers. You get deepsec's five levels (`minimal`, `low`, `medium`, `high`, `xhigh`) where the model supports them, plus "deepsec default", which sends no flag. There is no "off", because deepsec does not accept it.
4. **Settings.** A form shows the fields the command accepts, each with its deepsec default. Rarely used fields sit in an advanced section (`a`). Presets (`s`) save and load named sets of settings.
5. **Review.** You see the exact command line and what the run will do. Nothing runs before you confirm here. `c` copies the command line. The copied line uses bash/zsh `$'...'` quoting when an argument holds a control or invisible character (or a non-ASCII character in ASCII mode), so paste such a line into bash or zsh, not dash or an older `sh`; the review says so when it applies.
6. **Run.** `init` and `setup` hand the whole terminal to deepsec's own dashboard, and you return to deepsec-tui when they end. The other commands run inside a live view with a log, batch progress, finding counts and cost so far.

Two more screens read results: a findings browser with filters, and a list of past runs, where `r` runs a run that ended early or was killed again as a new run, never as a resume of the old one. Run times in the project picker and in past runs are in local time.

A run's state reads the same on Home, in past runs and in the project picker. While a run's deepsec process lives it is **running**, whatever its record says: deepsec writes "error" into the record of an interrupted run before its process ends, and "done" later. Once the process is gone the record decides: **done**, **ended early** for a record that says error (a stop and a failure cannot be told apart), **killed** for one that still says running (SIGKILL or a crash). A run recorded on another machine counts as running there for an hour after it took its files; after that, past runs shows **not known**, because deepsec-tui cannot see that machine.

Costs from ten cents are shown in cents (`$0.75`); below ten cents with two significant digits (`$0.014`, `$0.0035`), and `<$0.0001` below that, the same during a run and at its end. A recorded cost of exactly zero reads `no cost reported` (`unreported` in the cost column of past runs), never `$0.00`: deepsec records 0 when the model reports no price, so the run may still have cost money, and `--max-cost-usd` cannot stop such a model. A run whose record has no cost reads `unknown`.

`triage` always runs on a Claude model, so it has no Pi model step. You type the Claude model name in its settings form instead.

The model list comes from the copy of Pi that deepsec ships with, not from the Pi you run yourself. So the list can differ from what your own Pi shows. When deepsec-tui cannot find that copy, it uses the first `pi` on your `PATH`.

The model you pick does not always decide who bills the run. deepsec 2.3.16 prefers a copy of the model on the Vercel AI Gateway when its model list has one, and the gateway then bills the run, unless the provider override (`--ai-provider`) names the model's own provider. So in the interactive app, for `process` and `revalidate`, deepsec-tui sets that override to the model's provider. This automatic pin is interactive only. The settings form and the review mark it "set by deepsec-tui", it is part of the command line, and it is never saved in a preset. It is not set when you picked a Vercel AI Gateway model, set a base URL or a provider yourself, or when the workspace config may set the route: deepsec-tui sets the pin only when it can show that the config's exported object has no top-level `ai` key, and treats anything else, an unreadable config included, as a route. You can clear it under Advanced to let deepsec choose. The review always says who bills the run, or that deepsec decides it and why. `init` and `setup` choose their own route, so deepsec-tui does not set the override there. Script mode never sets it: the flags it prints hold `--ai-provider` only when you set it.

## Install

You need:

- Rust 1.88 or newer (the code uses let chains in edition 2024, and ratatui 0.30 needs 1.88 too);
- deepsec 2.3.16 or newer in a folder on your `PATH`. deepsec-tui is written against 2.3.16 and does not check the version, so a newer deepsec may change flags;
- a Pi config, for the commands that use a model.

Then run:

    cargo install --path .

## Usage

### Interactive

Run `deepsec-tui` with no options in your code folder, in one of its subfolders, or inside its `.deepsec` workspace. deepsec-tui looks in the current folder and then in each folder above it. In each folder it takes deepsec's config file (`deepsec.config.ts`, `.mjs`, `.js` or `.cjs`), else a `.deepsec` folder that holds a config file or a `data` folder. The nearest one wins, so from a subfolder such as `src/` it finds the repository's workspace. Every command except `init` needs a workspace. The screen must be at least 80 columns by 24 rows.

deepsec-tui looks up `deepsec` once, at start, in the absolute folders of your `PATH`. It skips relative and empty entries such as `.`, because they point into whatever folder deepsec runs in. Every run starts that exact program, and the review shows its path. When the `deepsec` it finds is not executable, the start screen says "deepsec is not executable", names the path and suggests `chmod +x <path>`; `r` checks again. Without a workspace, `enter` on the start screen opens the recipe "First audit of this repository".

Useful options: `--agent-dir <path>` points to another Pi config folder, `--ascii` draws with plain ASCII characters, and `--no-color` draws without colour. `deepsec-tui --help` lists every option; its "On Home" paragraph sums up the next step, the recipes, the guide and git hints (off until you trust a code folder, saved in `trusted.json`, git 2.45 or newer), and it names the cache folder of the file lists.

### Script mode

Script mode prints and never runs deepsec. `--list` prints the Pi models deepsec can use as text, and `--json` prints the same list as JSON. `--for <command>` walks you through the steps for one command, then prints your choice instead of running it. `--format` picks the output: `human` (the default), `slug`, `deepsec` or `json`. `--format slug`, `deepsec` and `json` print the exact ids; an id with a control character is refused (error on stderr, exit 2). `--format human` is cleaned for the terminal. The automatic `--ai-provider` pin is interactive only; `--for` output is unchanged by it.

List the models you can use:

    deepsec-tui --list

Pick settings for `process`, then run deepsec yourself. The printed flags are shell-quoted, so pass them through `eval`:

    flags=$(deepsec-tui --for process --format deepsec)
    eval "deepsec process $flags"

## Keys

- `?` shows every key for the current screen. While you type in a field, press `esc` first, or `F1`.
- `↑` `↓` (or `j` `k`) move, `enter` opens or chooses, `esc` goes back one screen.
- `/` filters a list as you type; in the guide it searches, and `n` and `N` jump between matches.
- `w` opens the next step on Home, `m` lists every hint, `t` turns git hints on (after asking) or off.
- `r` goes to the review screen. On a past run, or after a run that stopped or failed, it prepares a new run of it.
- `v` on the Review of a check lists every file it passes and every file it leaves out, with the reason.
- `q` quits. It asks first while a run is going, or when you would lose changed settings. deepsec-tui then exits with status 1, which `deepsec-tui --help` lists as "you quit"; `q` on a finished run in the run view exits with deepsec's own code instead. `deepsec-tui --help` lists every exit code.

## What it reads and writes

- **Pi config.** It reads `models.json`, `models-store.json` and `settings.json` from the Pi config folder. That folder is `--agent-dir`, else `$PI_CODING_AGENT_DIR`, else the older `$PI_AGENT_DIR`, else `~/.pi/agent`. It never writes these files. deepsec gets the same folder.
- **deepsec workspace.** It reads projects, findings and past runs from the `.deepsec` workspace. Reading stays inside the data folder: each record is opened one folder at a time from the data folder without following links, only regular files are read (no FIFOs or devices), and a record over 64 MiB is skipped. The findings browser lists such a record as one that could not be read. It never writes in the workspace itself; only the deepsec commands you run change it.
- **Run locks.** A run id typed in the settings of `process` or `revalidate` resumes that run; such a run takes a lock file in the `locks` folder next to the presets file while its deepsec runs. Nothing in deepsec-tui fills in a run id.
- **Git hints.** Only for a code folder you trusted, it runs read-only git commands there (see How the tool guides you). The trusted folders and their repositories are in `trusted.json`, with a lock file `.trusted.lock`, in the same folder as the presets file. Git hints never write to your repository.
- **A worktree you pick.** The one write into a repository, and only when you run the recipe "Send findings to a worktree": in the git worktree you picked from its list (never the checkout of the code folder itself), it makes the folder `.deepsec-findings` and writes `.deepsec-findings/.gitignore` holding `*` before deepsec runs, so git ignores the whole folder by itself; it changes no other file there, no `.gitignore` of yours, no `.git/info/exclude` and nothing git tracks outside that folder. Then `deepsec export --format md-dir --min-severity HIGH --out <worktree>/.deepsec-findings` writes one markdown file per open critical or high finding (set a lower Lowest severity in the form for more) and removes the files of an earlier export that are no longer part of it. The folder is made and opened without following a symbolic link. The launch refuses when `.deepsec-findings` is a link, not a folder, or a folder that holds anything but exactly that `.gitignore` and severity folders of earlier export files (a link inside it included), and when the worktree is no longer registered with git at the same path since the Review. Export files that a branch committed in that folder are replaced by the export. The git folder that git names as the main worktree of a repository with a separate git folder or of a submodule is never offered, nor is a worktree inside the deepsec workspace. The folder can still be replaced between that check and deepsec's write; the tool cannot hold it.
- **File lists.** A check writes its list of files to `lists/` in `$XDG_CACHE_HOME/deepsec-tui/`, else `~/.cache/deepsec-tui/` (folder mode 0700, file mode 0600), passes it with `--files-from` and removes it when the run ends; a list left by a crashed copy is removed at the next start. When the cache folder is a link, it is resolved once, when the Review names the list, and that one folder is used to write the file and to remove it; a link pointed elsewhere after the Review refuses the launch.
- **Pull-request comments.** When you ask the branch check for a pull-request comment without naming a file, it goes to a new file for each run in the same cache folder: `pr-comment-<project>.<pid>.<time>.<n>.md`. deepsec-tui never deletes these files, so they collect there; remove them when you no longer need them (for example `rm ~/.cache/deepsec-tui/pr-comment-*.md`).
- **Presets.** It writes `presets.json` and a lock file, `.presets.lock`, in `$XDG_CONFIG_HOME/deepsec-tui/`, else `~/.config/deepsec-tui/`. Only absolute values count: with a relative `HOME` (and no absolute `XDG_CONFIG_HOME`) there is no config folder, and git hints and presets say so. The folder may be a symbolic link (home-manager, stow); the folder it points to must belong to you and be writable only by you. The cache folder follows the same rules with `XDG_CACHE_HOME` and `.cache`. The last used settings are saved in the background at each launch; when that fails (for example while another deepsec-tui holds the lock for more than a second), you get a warning and the run starts anyway. The file holds your last-used settings and named presets: the model, the thinking level and the values you set in the settings form. The presets file never holds the values of extra request headers (`--ai-header`), the run to resume (`--run-id`) or the project (`--project-id`); a base URL cannot carry a user name or password, and the API key setting is the name of an environment variable, not the key. The provider override that deepsec-tui sets itself is not saved either.
- **Display.** It draws on stderr, so stdout belongs to deepsec. If you redirect stdout (`deepsec-tui > out.txt`), the file receives deepsec's output for every command: the live view shows the output and also copies it to the file unchanged, and `init` and `setup`, which get the terminal, write their dashboard there. When that copy fails or does not finish, the live view says so, and quitting with `q` exits with code 74 instead of 0. A reader that closes the pipe early stops the copy; deepsec's own exit code is kept then. Script mode prints its result on stdout. It drops colour when `NO_COLOR` is set and not empty, when `TERM` is `dumb`, or with `--no-color`. It uses ASCII when you pass `--ascii`, set `DEEPSEC_TUI_ASCII=1`, `TERM` is `linux` or `dumb`, or your locale is not UTF-8 or is Chinese, Japanese or Korean.

## Safety

- **Paid runs.** The review screen marks a paid run and starts with the focus on the "back" button, so a stray `enter` does not start it. You see the exact command line first. After any refusal (the files or git changed, a check too old, a start that failed) the focus goes back to that button, so the next `enter` starts nothing; you move to Run again and confirm. On `enrich`, `enter` in the box moves to the "back" button too: the push button is reached only with a move key. When a new screen or dialog appears, `enter` is ignored for 0.6 seconds (other keys work at once), so a held `enter` stops at the first screen it opens; an `enter` after that acts at once.
- **enrich.** When it finishes, `enrich` commits everything in the workspace data folder with git and pushes it to the remote. deepsec-tui refuses to run it unless the data folder is the top of its own git repository, so that no files outside it are committed. The review shows every address that `git push origin` really sends to, without user names or passwords, and the branch. You must type `push` before Run works. Without a git remote, or when the workspace `.env` files set a `GIT_` variable, enrich does not start. It also refuses git settings that would push more than the data branch or run programs: `push.followTags`, `remote.origin.mirror`, pushing submodules (`push.recurseSubmodules`, `submodule.recurse`), any executable git hook, and a setting git cannot read; the review names the git command that turns each one off. `remote.origin.push` and `remote.pushDefault` are shown, because git ignores them for the push deepsec makes. When you press Run, deepsec-tui reads all of this again and refuses the launch if anything changed since the review, also any git setting of the data folder's repository (it compares all of them, not only the ones the review names). What happens after the launch cannot be checked: deepsec pushes when enrich has finished, minutes later, and the repository, its git settings, its hooks or the `.env` files can change in that time.
- **Resuming a run.** deepsec-tui never resumes a run by itself. When you type a run id in the settings, a second copy of deepsec-tui cannot resume the same run on this machine while the first one runs it; it says the run is already running. The lock covers copies of deepsec-tui run by the same user, not a resume started with deepsec itself.
- **Money, in short.** A stop loses the batch running when deepsec is ended, up to 2 seconds after you confirm, also one deepsec started in those 2 seconds; deepsec records no cost for it and your provider may still charge for it, so let a run finish when you can. Costs are what deepsec recorded: `no cost reported` can still have cost money, a stopped run's figure leaves out its lost batch, and `--max-cost-usd` does not stop a model that reports no cost; bound runs with `--limit` or short lists and read your provider's bill. A full `scan` turns every matched, reviewed file into "may have changed", and the change checks then pay for those files again. A run recorded on another machine is offered here an hour after it started there; if it still runs there, its files are read twice, and each reading costs money. Only on Linux does a SIGKILL of deepsec-tui end deepsec too; on macOS deepsec runs on to its end. Not verified: a SIGKILL that lands while deepsec writes a file record could cut that record short.
- **Your repository.** deepsec-tui writes into a repository only through the recipe "Send findings to a worktree", only into `.deepsec-findings/` of a worktree you picked, and only after you confirm its Review, which shows the exact command and the folder (see What it reads and writes).
- **Change checks.** One run passes at most 50 files, and only files deepsec has not reviewed in their current version. Just before the start the list is made again; if it differs from what the Review showed, nothing starts and the Review shows the new list. A file that stopped being a plain file inside the code folder by then is left out, and the note after the start says so.
- **Stopping a run.** In the live view, `esc` or `ctrl+c` asks before it stops. deepsec 2.3.16 with the Pi agent does not stop between batches after an interrupt (it marks its run as ended and goes on with every batch left), so the stop ends it when you confirm: SIGINT, so that deepsec writes its mark, then SIGKILL 2 seconds later. A batch that finishes before that is kept; the batch still running then is lost. deepsec records no cost for a lost batch, and the provider may still charge for the part it did. To keep a running batch, let the run finish (`Keep running`). Past runs shows a stopped AI review's files, new findings and cost from its file records, marked `+` (so far recorded), because deepsec writes a run's totals only at an orderly end. `r` then opens a new run: for a full run it continues with what is left; a stopped new pass (`--reinvestigate <N>`) runs again as the same pass, so the files it held are not read again by the pass (Home and past runs read the pass from the stopped run's entries in the file records, and when no file of it finished the Review says that it cannot tell); a change check makes its list again and leaves out the files already reviewed, so only a check against a git ref (`--diff`) reads all its files again; a re-check keeps its severity, force setting and path filter. While stopping, `ctrl+c` sends SIGKILL at once. deepsec runs in its own process group, and a stop reaches the whole group: it waits for every process of the group, not only deepsec, sends SIGKILL to what is left, and then checks (on Linux) that none still runs. A process that left the group cannot be reached; the stop names it with its process id. deepsec-tui keeps deepsec unreaped until the group was signalled for the last time, so a signal can never reach another program's group that reused the number. When deepsec-tui itself ends during a run (`q`, SIGTERM, SIGHUP, a closed terminal), it ends deepsec the same way: SIGINT, then SIGKILL 2 seconds later, with the same cost. `init` and `setup` run in their own process group as well, in the foreground of the terminal, so `ctrl+c` goes to deepsec; when deepsec-tui gets SIGTERM or SIGHUP during them, it passes that signal to the whole group, with SIGKILL after 5 seconds for what is left.

## Known limits

- **Model names with accented letters.** When an `enabledModels` pattern matches several models and the choice between them falls to accents or to letters outside Latin, deepsec-tui can pick another model than Pi in rare ties. It then prints a warning on stderr when it starts.
- **Killed with SIGKILL.** When deepsec-tui itself is killed with SIGKILL, it cannot stop deepsec's process group. On Linux deepsec of the live view gets SIGKILL too (its record then still says running, and past runs shows it as killed), but helper processes that deepsec started can stay (the kernel's parent-death signal reaches deepsec alone). `init` and `setup`, which have the terminal, get SIGTERM instead; in their AI review they mark the run as ended on it and go on, in view in the terminal. On macOS deepsec goes on to its end.
- **macOS.** Nothing was tested on macOS.
- **Windows.** Not supported.

## Compatibility

- **Linux:** tested.
- **macOS:** not tested. The code uses only POSIX calls, so it may work. Without `/proc`, a run recorded as running counts as still going while its process id exists.
- **Windows:** not supported.

## License

MIT
