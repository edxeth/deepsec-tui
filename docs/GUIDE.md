<!--
Notes for editors. The app shows this file on its Guide screen; it is built into the program,
so a change here shows there after the next build. The renderer knows headings, paragraphs,
bullet and numbered lists, **bold**, `code`, tables and these comments (hidden); anything else
shows as plain text. Keep the text ASCII. Section ids come from the heading words (lower case,
joined with '-', without the number); code may open the guide at one of them, and
src/app/screens/guide.rs (STABLE_IDS) lists the ids that must stay.
-->

# Using deepsec step by step

This guide is for you if you have never used deepsec. It covers deepsec 2.3.16 as deepsec-tui runs it. Each step says what it does, what it costs and what it leaves behind, so you know which command to run when. Text marked **Our suggestion** is advice from deepsec-tui, not from deepsec's own documentation.

You run every command from Home in deepsec-tui. When a recipe fits your situation, the guide names it: a recipe is a named situation that opens the right command with its settings filled in. You still see the exact command line on the Review screen before anything runs. To run deepsec by hand, work inside the `.deepsec` folder: deepsec reads its data from the `data` folder of the folder it runs in.

## 1. How the tool guides you

### The next step (w)
The top of Home shows up to four lines. The first one starts with **Next:** and names the step that fits the state of your workspace, for example files that wait for an AI review, or serious findings that were never re-checked. Press `w` to open what it names: a recipe with its settings filled in, or the screen to look at. A paid step carries the cost mark `$`.

The tool picks the first rule that matches: install deepsec; set up a workspace with a first audit; wait while a run or a setup is still going; continue a setup that stopped; run a stopped run again; review files that failed; review waiting files (at most 50 at a time); re-check high and critical findings that were never re-checked. When none of these applies, it names the top reminder below, or says that everything is checked. When it cannot read a fact, it says what it cannot tell and why, and suggests nothing paid.

### Reminders (m)
The lines under the next step are reminders: facts about your code that deepsec has not looked at. A counted reminder carries the mark `!`. When the lines do not fit, the last one says how many more there are. Press `m` for the full list. It shows every reminder with the files it counts, and enter on a line opens what it names.

The words mean this:

- **not reviewed in their current version:** deepsec's record of a file holds a fingerprint of the content it scanned. A file counts as reviewed only when its content still matches that fingerprint and the AI review came after the last scan. A changed file, a file deepsec never reviewed and a file without a record are not reviewed.
- **unknown:** the tool could not judge the file. It was too big, there were too many files, it could not be read safely (a link, for example), it was scanned again after its last review, or its name cannot be passed to deepsec. Unknown files are counted, and the check includes them.
- **ahead of your copy of origin/main:** the count compares your branch with the remote branch as your git last fetched it. The tool never contacts the server, so fetch first when you want fresh numbers. **behind by** counts the commits you have not merged yet.

Files that deepsec skips by default (tests, `dist`, `.md` files and similar) and deleted files are not counted. A reminder with nothing to count is not shown.

### Git hints (t)
The reminders about uncommitted, unpushed and branch changes need git. Git hints are off until you trust a code folder. Until then Home shows only what it reads from the workspace, and one line that offers git hints. Press `t` there. A dialog names the code folder and its repository and says: "Git hints make this tool run read-only git commands in this folder to count changes deepsec has not reviewed. A repository's own git settings can make git run programs, so only do this for code you trust." The focus starts on **Not now**.

When you turn them on, the tool remembers the folder in its own config folder. It then uses only low-level read-only git commands, with the repository's hooks, filters and other configured programs switched off, and it never contacts a server. Hints go off again when the repository in that folder is replaced, and when you press `t` in the full list (`m`).

### Recipes
The row **recipes** on Home lists everyday situations. Each opens the right command with careful values filled in: at most 50 files for a review, high and critical findings for a re-check, and a first audit that stops before the AI reads files one by one. You can change every value in the form.

The four checks of your changes ("Check my uncommitted changes", "Check what is staged", "Check what I am about to push", "Check this branch like a pull request") pass deepsec the exact list of files that the reminder counted: the files not reviewed in their current version and the unknown ones. Files already reviewed in this version are left out, so you do not pay for them twice. A check refuses to start when git could list only part of the files.

### Every paid step passes the review
A recipe, the next step and every command end on the Review screen. It shows the exact command line and, for a paid run, who bills it; the focus then starts on the button that goes back. Nothing runs before you confirm there.

## 2. The idea

1. deepsec looks for security problems in your code and writes each one down as a finding: a description of the problem, its severity (how bad it is: CRITICAL, HIGH, MEDIUM, HIGH_BUG, BUG or LOW, worst first) and a suggested fix.
2. Some steps use only pattern rules (regular expressions that mark spots worth a look, called candidates) and cost nothing.
3. The other steps send code to an AI model and cost money each time they run: per file read, or per finding checked.
4. Everything deepsec learns stays in the `.deepsec` folder next to your code, called the workspace: one record per file, one record per run, and the reports you ask for.
5. Nothing leaves your machine except what the AI provider receives (parts of your code, in the prompts) and what `enrich` pushes with git; the default model route of `init` also signs you in to Vercel and creates a small project there.

## 3. The steps in order

Paid steps carry the cost mark `$` on Home. A step without the mark uses no AI. This guide gives costs as units (per file, per finding), never in money, because the price depends on your model and provider.

### init: set up the workspace and run the first audit
- **Does:** creates `.deepsec`, installs deepsec there, asks for a model and how to pay for it, lets an AI read the repository and write `INFO.md` (a short description of your code that every later AI step reads), runs a pattern scan, checks that the patterns cover the risky parts of the code, may ask the AI for extra patterns, scans again, then investigates every flagged file with AI.
- **Needs:** a repository you trust, and a model account.
- **Costs:** one AI analysis of the repository, a few AI calls for extra patterns when coverage has gaps, then one AI investigation per flagged file. On a large repository the last part is by far the biggest.
- **Leaves:** `.deepsec/` with `deepsec.config.ts`, `generated-matchers.ts`, `data/<project>/INFO.md`, setup progress in `data/<project>/setup/`, file records and run records. deepsec's `.gitignore` keeps the config, `INFO.md` and the generated patterns for you to commit, and keeps the results out of git.
- **Repeat:** never. If it stops (error, ctrl+c, a limit), run `setup`: pick the recipe "Continue a setup that stopped".
- **Bound:** the recipe "First audit of this repository" sets `--through coverage` (Stop after: coverage), which stops before the per-file AI work. `--max-cost-usd` stops only the per-file part, and only when the model reports a cost (mistake 10). `--max-duration 2h` stops at a safe point.

### setup: continue an init that stopped
- **Does:** picks up at the first step that is missing, stale or failed.
- **Costs:** the steps it runs again. deepsec keys the repository analysis on the content of every file, so after any code change `setup` runs the paid repository analysis again.
- **Repeat:** only to finish an interrupted init, and soon after it stopped. The recipe "Continue a setup that stopped" stops after coverage, like the first audit.

### scan: find candidate spots with pattern rules
- **Does:** runs the pattern rules over the project. Each new file with a hit gets a record with its candidates and status `pending` (waiting for AI).
- **Costs:** nothing.
- **Leaves:** file records under `data/<project>/files/` and a run record under `data/<project>/runs/`.
- **Repeat:** whenever you like. A file that was already investigated keeps its status, even when its content changed (mistake 4). Files with no pattern hit get no record at all.

### process: investigate waiting files with AI
- **Does:** an AI agent reads each waiting file (status `pending` or `error`) and writes findings into its record. It also stores the file's recent committers from your local git history.
- **Needs:** `scan` (or `init`) first.
- **Costs:** one AI investigation per file. Files go in batches of 5 by default.
- **Leaves:** findings, an entry in the file's analysis history, status `analyzed`, a run record.
- **Repeat:** after a scan that found new waiting files, or after a run that stopped.
- **Bound:** `--limit 50` (Most files to investigate), which the recipe "Investigate waiting files" sets. deepsec's FAQ says to run 50 files first to learn what a file costs with your model.

### Changes check: process with a list of changed files
- **Does:** `process` with one of `--diff`, `--diff-staged`, `--diff-working`, `--files` or `--files-from` (the "Files to investigate" choice in the form). deepsec scans only those files and has the AI read every one of them, also files with no pattern hit, and also files it investigated before.
- **Costs:** one AI investigation per listed file, every time you run it.
- **Leaves:** the same as `process`, plus a scan run record. `--comment-out <file>` also writes a pull-request comment when there are new findings.
- **Ignores:** `--limit` and `--filter`. The only bound is a shorter file list. deepsec skips tests, `dist`, `.md` files and similar unless you set `--no-ignore`.
- **Exit code:** 0 when it found nothing new (or had nothing to check), 1 when it found something or a batch failed.
- **Watch out:** `--diff <ref>` compares the ref with your working folder, not with HEAD as the help text says. `--diff-working` misses files you staged and did not edit again. The check recipes do not use these flags: they compute the list of files themselves and pass it with `--files-from`.

### revalidate: re-check findings for false positives
- **Does:** an AI agent reads each finding again, with the code and its git history, and gives a verdict: true positive, false positive, fixed, uncertain or duplicate.
- **Needs:** findings.
- **Costs:** one AI investigation per file that has findings to check; deepsec's docs call it comparable to `process`.
- **Leaves:** a verdict on each finding.
- **Repeat:** after each `process` that added findings. Findings that already have a verdict are skipped unless you set `--force`.
- **Bound:** `--min-severity HIGH` (pick the recipe "Re-check serious findings"), `--limit`, `--filter <path>`. deepsec's FAQ says to re-check HIGH and above before you act on findings.

### triage: sort findings by priority
- **Does:** a cheap AI pass gives the findings of one severity (MEDIUM unless you choose another) a priority P0, P1, P2 or skip, without reading the code. It always uses a Claude model.
- **Costs:** a small amount per finding.
- **Our suggestion:** skip it at first. `revalidate` reads the code; `triage` does not.

### enrich: add git history, then commit and push
- **Does:** stores the recent committers of each file with findings, and owner data when the workspace has an ownership plugin. If it changed anything, it then runs `git add -A`, `git commit`, `git pull --rebase` and `git push origin HEAD:main` in the data folder (another branch through `DEEPSEC_DATA_BRANCH`).
- **Costs:** no AI. With an ownership plugin, one request per file to that service.
- **Watch out:** `process` already stores the committers, so `enrich` usually finds nothing to do and pushes nothing. With `--force` it redoes every file and pushes. When the data folder sits inside your repository, `git add -A` stages every change in the whole repository. deepsec-tui refuses to run `enrich` unless the data folder is the top of its own git repository.
- **Our suggestion:** leave it out of your routine. No recipe runs it.

### Read results: findings, past runs, status, report, export, metrics
- **Costs:** nothing. They do not change the file records.
- **findings** and **past runs** are deepsec-tui screens. `status` shows counts. `report` writes a summary to `data/<project>/reports/` and overwrites the last one (pick the recipe "Write the report"). `export` writes JSON or one markdown file per finding (pick the recipe "Save findings as markdown files"). `metrics` counts across all projects.
- **Watch out:** `export` hides findings checked as fixed, false positive, accepted risk or duplicate unless you set `--include-resolved` (mistake 9). `export --format md-dir` deletes the `.md` files in its severity folders that are not part of the new export, so give it a folder of its own. The recipe uses a folder of its own in the workspace.

## 4. Routines

All routines are **our suggestion**: deepsec's docs describe the steps, not when to run them. With git hints on, the reminders on Home tell you when a routine is due. The commands by hand assume that the project's code folder is the top of the git repository and that `.deepsec` sits in it. With more than one project in the workspace, add `--project-id <id>`.

### The first day on a repository
1. Pick the recipe "First audit of this repository". It runs `init --through coverage`: setup, scans and the coverage check, no per-file AI work yet.
2. Read `data/<project>/INFO.md` and fix what is wrong; every AI step reads it. Look at `generated-matchers.ts`. Commit both.
3. Pick "Investigate waiting files" (`process --limit 50`). Note the cost in Past runs, if your model reports one.
4. Pick it again, or run `process` with a limit you can afford, until no files wait.
5. Pick "Re-check serious findings" (`revalidate --min-severity HIGH`).
6. Read the findings screen, or pick "Write the report".

### Before a commit
Pick the recipe "Check what is staged". It checks the staged files that are not reviewed in their current version. If you commit with `git commit -a`, pick "Check my uncommitted changes" instead: it also takes unstaged and new files. deepsec reads each file as it is in your folder, so a file you changed again after staging is read in its newer version. By hand, for staged, unstaged and new files together, from inside `.deepsec`:

    { git -C .. diff --name-only --diff-filter=AMRC HEAD; git -C .. ls-files --others --exclude-standard; } | deepsec process --files-from -

By hand, each listed file costs one investigation, also when deepsec reviewed it before. Check before each commit or before each push, not both, or you pay twice for the same files.

### Before a push
Pick the recipe "Check what I am about to push". It takes the files that your commits ahead of the upstream change (the upstream is the remote branch your branch tracks, as of your last fetch). By hand: `deepsec process --diff '@{u}...HEAD'`. The three dots compare your branch with the point where it left its upstream. Without an upstream, use `origin/main...HEAD`. If you checked every commit already, skip this.

### For a pull request
Pick the recipe "Check this branch like a pull request". It takes the files this branch changed since it left the default branch of `origin`. It can also write a review comment: set the comment file in its form. By hand: `deepsec process --diff origin/main...HEAD`. Add `--comment-out comment.md` to get a comment you can paste.

A local habit is not a gate: it runs only when someone remembers it. For every pull request, set up the CI job from deepsec's own docs (`dist/docs/reviewing-changes.md` in the deepsec package, "This is the workflow we use to review our own PRs"). Keep its two jobs apart as shown there: the job that runs the pull request's code must not have write access.

### The weekly look
1. `scan` (no AI cost). New files with pattern hits become waiting files.
2. Pick "Investigate waiting files" for the waiting files.
3. Step 2 does not read files that changed after their first investigation. For the commits of the week, run a changes check by hand: `deepsec process --diff '<commit>...HEAD'`, where `<commit>` is the last commit you checked. On a branch, "Check this branch like a pull request" does it for you.
4. Pick "Re-check serious findings".
5. Read the findings, or pick "Write the report".

### After fixing findings
1. Commit the fix.
2. Run `revalidate --force --filter <path of the fixed file>`. `--force` re-checks findings that already have a verdict; without it a fixed finding stays "true positive" for ever. The verdict becomes "fixed" when the agent sees the fix. The recipe "Re-check serious findings after a fix" does the same for every high and critical finding, also in files you did not touch, and costs that much more.
3. A changes check on the file looks for new problems in the new code. It does not change the old verdict.

## 5. Common mistakes

1. **Committing every day and never scanning.** **What happens:** the workspace describes the code as it was on the day of the audit. **Instead:** turn on git hints and act on the reminders, or check your changes before a commit or a push (section 4).
2. **Scanning and never investigating.** **What happens:** `scan` only marks spots. No AI has read them, so there are no findings. **Instead:** follow `scan` with "Investigate waiting files".
3. **Investigating and never re-checking.** **What happens:** the list holds the agent's first opinion, false positives included. **Instead:** pick "Re-check serious findings" after each `process` that added findings.
4. **Believing a later full run looks again at files you changed.** **What happens:** `scan` updates a changed file's record but keeps its status `analyzed`, and `process` takes only waiting files. A changed file is never read again, and a file with no pattern hit is never read at all. **Instead:** run a changes check on the files you changed (recipes "Check my uncommitted changes", "Check what I am about to push", "Check this branch like a pull request"), or pick "Look at everything again with a new pass" (`process --reinvestigate <N>`), which pays for every file again, 50 at a time.
5. **Using a changes check on a branch and getting the main branch's files too.** **What happens:** `--diff origin/main` compares the tip of `origin/main` with your working folder. Files that changed on main after you branched off, and your uncommitted files, are investigated and paid for. **Instead:** pick "Check this branch like a pull request", or use `--diff origin/main...HEAD` with three dots.
6. **Re-running a changes check and paying twice.** **What happens:** a changes check investigates every listed file again, finished or not. **Instead:** run it once per set of changes. The check recipes leave out the files already reviewed in their current version; by hand, narrow a second run with `--files` to the files you changed since.
7. **Resuming blindly after an interruption.** **What happens:** after ctrl+c the run is marked failed. Resuming it by its run id (`r` in Past runs, `--run-id`) skips the files that run held when it stopped. A changes check resumed without its file list turns into a normal `process` over all waiting files. **Instead:** run the same command again, as deepsec's FAQ says; the next step on Home suggests that too. A plain `process` picks up waiting, failed and abandoned files and does not pay again for finished ones. A changes check pays again for every file in its list, so shorten the list first.
8. **Running `enrich` without knowing that it commits and pushes.** **What happens:** a commit and a push to the remote's main branch (the enrich step above). **Instead:** leave it out, or read the git block on its Review screen first.
9. **Reading `export` output and missing resolved findings.** **What happens:** findings checked as fixed, false positive, accepted risk or duplicate are left out by default, so a fix leaves no trace in the file. **Instead:** add `--include-resolved` when you want the full history.
10. **Trusting a cost of zero.** **What happens:** deepsec records the cost the model reports. Some models report none: Pi models without prices (such as deepsec's pass-through Vercel AI Gateway models), and Codex models missing from deepsec's price table. The run then shows a cost of 0, and `--max-cost-usd` never stops it. **Instead:** read your provider's bill, and bound the work with `--limit` or a shorter file list.

## 6. Cheat sheet

<!--
The table below is the cheat sheet. A test (src/app/screens/guide/tests.rs,
the_guide_names_only_real_recipes) finds it by its header row, which must stay exactly
"| Situation | Recipe | By hand |". Every cell of the Recipe column is "-" or the exact name of
a recipe in src/deepsec/recipes.rs, and every recipe shown on the recipes screen has a row. Rename a recipe in both
places.
-->

| Situation | Recipe | By hand |
|---|---|---|
| First time on this repository | First audit of this repository | `init --through coverage` |
| init or setup stopped | Continue a setup that stopped | `setup --through coverage` |
| Files are waiting after a scan | Investigate waiting files | `process --limit 50` |
| Some files failed in a run | Investigate files that failed | Run `process` again; it takes failed files back |
| A run stopped partway | - | Run the same command again |
| About to commit staged files | Check what is staged | `process --diff-staged` |
| About to commit everything | Check my uncommitted changes | the command under "Before a commit" |
| About to push | Check what I am about to push | `process --diff '@{u}...HEAD'` |
| Opening a pull request | Check this branch like a pull request | `process --diff origin/main...HEAD` |
| Every pull request, without fail | - | deepsec's CI job from `reviewing-changes.md` |
| New findings to trust or reject | Re-check serious findings | `revalidate --min-severity HIGH` |
| All findings, all severities | - | `revalidate` |
| You fixed a finding | Re-check serious findings after a fix | `revalidate --force --filter <file>` |
| Changed code that was already investigated | Look at everything again with a new pass | `process --reinvestigate <N> --limit 50` |
| A summary to read | Write the report | `report` |
| One file per finding to share | Save findings as markdown files | `export --format md-dir --out <own folder>` |
| Fixed and rejected findings too | - | `export --include-resolved` |
| Owner data | - | Leave `enrich` out unless you have an ownership plugin |

## 7. What this guide does not know

- What deepsec really does comes from reading the code of deepsec 2.3.16 (`dist/cli.mjs`) and its bundled docs. None of it was confirmed by a real run, because a run costs money. That covers: a changed file keeping its `analyzed` status after `scan`; a changes check paying again for every listed file; `--limit` and `--filter` being ignored in a changes check; resuming by run id skipping that run's own files; `enrich` finding nothing to do after `process`; `--max-cost-usd` never stopping a run whose model reports no cost; `export` hiding duplicate findings; `setup` repeating the repository analysis after a code change; the fingerprint that decides whether a file is reviewed in its current version.
- The git commands of section 4 (the `...` ranges, `git -C ..`) were tried with git in a test repository, not through deepsec.
- The next step, the reminders and the recipes of deepsec-tui were tested with made-up workspaces and git repositories, not on a real project.
- That deepsec sends nothing else over the network rests on its FAQ ("deepsec itself doesn't phone home"). We did not check every network call in the code.
