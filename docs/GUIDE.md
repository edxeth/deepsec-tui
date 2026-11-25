# Using deepsec step by step

This guide is for you if you have never used deepsec. It covers deepsec 2.3.16 as deepsec-tui runs it. Each step says what it does, what it costs and what it leaves behind, so you know which command to run when. Text marked **Our suggestion** is advice from deepsec-tui, not from deepsec's own documentation.

You run every command from Home in deepsec-tui. When a recipe fits your situation, the guide names it: a recipe is a named situation that opens the right command with its settings filled in. You still see the exact command line on the Review screen before anything runs. To run deepsec by hand, work inside the `.deepsec` folder: deepsec reads its data from the `data` folder of the folder it runs in.

## 1. The idea

1. deepsec looks for security problems in your code and writes each one down as a finding: a description of the problem, its severity (how bad it is: CRITICAL, HIGH, MEDIUM, HIGH_BUG, BUG or LOW, worst first) and a suggested fix.
2. Some steps use only pattern rules (regular expressions that mark spots worth a look, called candidates) and cost nothing.
3. The other steps send code to an AI model and cost money each time they run: per file read, or per finding checked.
4. Everything deepsec learns stays in the `.deepsec` folder next to your code, called the workspace: one record per file, one record per run, and the reports you ask for.
5. Nothing leaves your machine except what the AI provider receives (parts of your code, in the prompts) and what `enrich` pushes with git; the default model route of `init` also signs you in to Vercel and creates a small project there.

## 2. The steps in order

Paid steps carry the cost mark on Home. A step without the mark uses no AI. This guide gives costs as units (per file, per finding), never in money, because the price depends on your model and provider.

### init: set up the workspace and run the first audit
- **Does:** creates `.deepsec`, installs deepsec there, asks for a model and how to pay for it, lets an AI read the repository and write `INFO.md` (a short description of your code that every later AI step reads), runs a pattern scan, checks that the patterns cover the risky parts of the code, may ask the AI for extra patterns, scans again, then investigates every flagged file with AI.
- **Needs:** a repository you trust, and a model account.
- **Costs:** one AI analysis of the repository, a few AI calls for extra patterns when coverage has gaps, then one AI investigation per flagged file. On a large repository the last part is by far the biggest.
- **Leaves:** `.deepsec/` with `deepsec.config.ts`, `generated-matchers.ts`, `data/<project>/INFO.md`, setup progress in `data/<project>/setup/`, file records and run records. deepsec's `.gitignore` keeps the config, `INFO.md` and the generated patterns for you to commit, and keeps the results out of git.
- **Repeat:** never. If it stops (error, ctrl+c, a limit), run `setup`: pick the recipe "Continue a setup that stopped".
- **Bound:** `--through coverage` (Stop after: coverage) stops before the per-file AI work. `--max-cost-usd` stops only the per-file part, and only when the model reports a cost (mistake 10). `--max-duration 2h` stops at a safe point.

### setup: continue an init that stopped
- **Does:** picks up at the first step that is missing, stale or failed.
- **Costs:** the steps it runs again. deepsec keys the repository analysis on the content of every file, so after any code change `setup` runs the paid repository analysis again.
- **Repeat:** only to finish an interrupted init, and soon after it stopped.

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
- **Bound:** `--limit 50` (Most files to investigate). deepsec's FAQ says to run 50 files first to learn what a file costs with your model.

### Changes check: process with a list of changed files
- **Does:** `process` with one of `--diff`, `--diff-staged`, `--diff-working`, `--files` or `--files-from` (the "Files to investigate" choice in the form). deepsec scans only those files and has the AI read every one of them, also files with no pattern hit, and also files it investigated before.
- **Costs:** one AI investigation per listed file, every time you run it.
- **Leaves:** the same as `process`, plus a scan run record. `--comment-out <file>` also writes a pull-request comment when there are new findings.
- **Ignores:** `--limit` and `--filter`. The only bound is a shorter file list. deepsec skips tests, `dist`, `.md` files and similar unless you set `--no-ignore`.
- **Exit code:** 0 when it found nothing new (or had nothing to check), 1 when it found something or a batch failed.
- **Watch out:** `--diff <ref>` compares the ref with your working folder, not with HEAD as the help text says. `--diff-working` misses files you staged and did not edit again. The recipes below compute the right list for you.

### revalidate: re-check findings for false positives
- **Does:** an AI agent reads each finding again, with the code and its git history, and gives a verdict: true positive, false positive, fixed, uncertain or duplicate.
- **Needs:** findings.
- **Costs:** one AI investigation per file that has findings to check; deepsec's docs call it comparable to `process`.
- **Leaves:** a verdict on each finding.
- **Repeat:** after each `process` that added findings. Findings that already have a verdict are skipped unless you set `--force`.
- **Bound:** `--min-severity HIGH` (pick the recipe "Only re-check the serious ones"), `--limit`, `--filter <path>`. deepsec's FAQ says to re-check HIGH and above before you act on findings.

### triage: sort findings by priority
- **Does:** a cheap AI pass gives the findings of one severity (MEDIUM unless you choose another) a priority P0, P1, P2 or skip, without reading the code. It always uses a Claude model.
- **Costs:** a small amount per finding.
- **Our suggestion:** skip it at first. `revalidate` reads the code; `triage` does not.

### enrich: add git history, then commit and push
- **Does:** stores the recent committers of each file with findings, and owner data when the workspace has an ownership plugin. If it changed anything, it then runs `git add -A`, `git commit`, `git pull --rebase` and `git push origin HEAD:main` in the data folder (another branch through `DEEPSEC_DATA_BRANCH`).
- **Costs:** no AI. With an ownership plugin, one request per file to that service.
- **Watch out:** `process` already stores the committers, so `enrich` usually finds nothing to do and pushes nothing. With `--force` it redoes every file and pushes. When the data folder sits inside your repository, `git add -A` stages every change in the whole repository. deepsec-tui refuses to run `enrich` unless the data folder is the top of its own git repository.
- **Our suggestion:** leave it out of your routine.

### Read results: findings, past runs, status, report, export, metrics
- **Costs:** nothing. They do not change the file records.
- **findings** and **past runs** are deepsec-tui screens. `status` shows counts. `report` writes a summary to `data/<project>/reports/` and overwrites the last one. `export` writes JSON or one markdown file per finding (pick the recipe "Write the report"). `metrics` counts across all projects.
- **Watch out:** `export` hides findings checked as fixed, false positive, accepted risk or duplicate unless you set `--include-resolved` (mistake 9). `export --format md-dir` deletes the `.md` files in its severity folders that are not part of the new export, so give it a folder of its own.

## 3. Routines

All routines are **our suggestion**: deepsec's docs describe the steps, not when to run them. The commands by hand assume that the project's code folder is the top of the git repository and that `.deepsec` sits in it. With more than one project in the workspace, add `--project-id <id>`.

### The first day on a repository
1. Pick the recipe "First audit of this repository". It runs `init --through coverage`: setup, scans and the coverage check, no per-file AI work yet.
2. Read `data/<project>/INFO.md` and fix what is wrong; every AI step reads it. Look at `generated-matchers.ts`. Commit both.
3. Run `process --limit 50`. Note the cost in Past runs, if your model reports one.
4. Continue with `process` and a limit you can afford, until no files wait.
5. Pick "Only re-check the serious ones" (`revalidate --min-severity HIGH`).
6. Read the findings screen, or pick "Write the report".

### Before a commit
Pick the recipe "Check what is staged" (`process --diff-staged`). If you commit with `git commit -a`, pick "Check my uncommitted changes" instead. By hand, for staged, unstaged and new files together, from inside `.deepsec`:

    { git -C .. diff --name-only --diff-filter=AMRC HEAD; git -C .. ls-files --others --exclude-standard; } | deepsec process --files-from -

Each file costs one investigation. Check before each commit or before each push, not both, or you pay twice for the same files.

### Before a push
Pick the recipe "Check what I am about to push". By hand: `deepsec process --diff '@{u}...HEAD'`. The three dots compare your branch with the point where it left its upstream (the remote branch it tracks, as of your last fetch). Without an upstream, use `origin/main...HEAD`. If you checked every commit already, skip this.

### For a pull request
Pick the recipe "Check this branch like a pull request". By hand: `deepsec process --diff origin/main...HEAD`. Add `--comment-out comment.md` to get a comment you can paste.

A local habit is not a gate: it runs only when someone remembers it. For every pull request, set up the CI job from deepsec's own docs (`dist/docs/reviewing-changes.md` in the deepsec package, "This is the workflow we use to review our own PRs"). Keep its two jobs apart as shown there: the job that runs the pull request's code must not have write access.

### The weekly look
1. `scan` (free). New files with pattern hits become waiting files.
2. `process --limit <n>` for the waiting files.
3. Pick "Check my recent commits" for the commits of the week, because step 2 does not read files that changed after their first investigation.
4. Pick "Only re-check the serious ones".
5. Read the findings, or pick "Write the report".

### After fixing findings
1. Commit the fix.
2. Run `revalidate --force --filter <path of the fixed file>`. `--force` re-checks findings that already have a verdict; without it a fixed finding stays "true positive" for ever. The verdict becomes "fixed" when the agent sees the fix.
3. A changes check on the file looks for new problems in the new code. It does not change the old verdict.

## 4. Common mistakes

1. **Committing every day and never scanning.** *What happens:* the workspace describes the code as it was on the day of the audit. *Instead:* check your changes before a commit or a push (section 3).
2. **Scanning and never investigating.** *What happens:* `scan` only marks spots. No AI has read them, so there are no findings. *Instead:* follow `scan` with `process --limit <n>`.
3. **Investigating and never re-checking.** *What happens:* the list holds the agent's first opinion, false positives included. *Instead:* pick "Only re-check the serious ones" after each `process` that added findings.
4. **Believing a later full run looks again at files you changed.** *What happens:* `scan` updates a changed file's record but keeps its status `analyzed`, and `process` takes only waiting files. A changed file is never read again, and a file with no pattern hit is never read at all. *Instead:* run a changes check on the files you changed (recipes "Check my recent commits", "Check what I am about to push"), or pick "Look at everything again with a new pass" (`process --reinvestigate <N>`), which pays for every file again.
5. **Using a changes check on a branch and getting the main branch's files too.** *What happens:* `--diff origin/main` compares the tip of `origin/main` with your working folder. Files that changed on main after you branched off, and your uncommitted files, are investigated and paid for. *Instead:* pick "Check this branch like a pull request", or use `--diff origin/main...HEAD` with three dots.
6. **Re-running a changes check and paying twice.** *What happens:* a changes check investigates every listed file again, finished or not. *Instead:* run it once per set of changes. Narrow a second run with `--files` to the files you changed since.
7. **Resuming blindly after an interruption.** *What happens:* after ctrl+c the run is marked failed. Resuming it by its run id (`r` in Past runs, `--run-id`) skips the files that run held when it stopped. A changes check resumed without its file list turns into a normal `process` over all waiting files. *Instead:* run the same command again, as deepsec's FAQ says. A plain `process` picks up waiting, failed and abandoned files and does not pay again for finished ones. A changes check pays again for every file in its list, so shorten the list first.
8. **Running `enrich` without knowing that it commits and pushes.** *What happens:* a commit and a push to the remote's main branch (the enrich step above). *Instead:* leave it out, or read the git block on its Review screen first.
9. **Reading `export` output and missing resolved findings.** *What happens:* findings checked as fixed, false positive, accepted risk or duplicate are left out by default, so a fix leaves no trace in the file. *Instead:* add `--include-resolved` when you want the full history.
10. **Trusting a cost of zero.** *What happens:* deepsec records the cost the model reports. Some models report none: Pi models without prices (such as deepsec's pass-through Vercel AI Gateway models), and Codex models missing from deepsec's price table. The run then shows a cost of 0, and `--max-cost-usd` never stops it. *Instead:* read your provider's bill, and bound the work with `--limit` or a shorter file list.

## 5. Cheat sheet

| Situation | Recipe, or command by hand |
|---|---|
| First time on this repository | "First audit of this repository" (`init --through coverage`) |
| init or setup stopped | "Continue a setup that stopped" (`setup`) |
| Files are waiting after a scan | `process --limit 50` |
| A run stopped partway | Run the same command again |
| About to commit staged files | "Check what is staged" (`process --diff-staged`) |
| About to commit everything | "Check my uncommitted changes" |
| Commits made since your last check | "Check my recent commits" |
| About to push | "Check what I am about to push" (`--diff '@{u}...HEAD'`) |
| Opening a pull request | "Check this branch like a pull request" (`--diff origin/main...HEAD`) |
| Every pull request, without fail | deepsec's CI job from `reviewing-changes.md` |
| New findings to trust or reject | "Only re-check the serious ones" (`revalidate --min-severity HIGH`) |
| All findings, all severities | "Re-check findings for false positives" (`revalidate`) |
| You fixed a finding | `revalidate --force --filter <file>` |
| Changed code that was already investigated | "Look at everything again with a new pass" (`process --reinvestigate <N>`) |
| Sharing the results | "Write the report" (`export --format md-dir --out <own folder>`) |
| Fixed and rejected findings too | `export --include-resolved` |
| Owner data | Leave `enrich` out unless you have an ownership plugin |

## 6. What this guide does not know

- What deepsec really does comes from reading the code of deepsec 2.3.16 (`dist/cli.mjs`) and its bundled docs. None of it was confirmed by a real run, because a run costs money. That covers: a changed file keeping its `analyzed` status after `scan`; a changes check paying again for every listed file; `--limit` and `--filter` being ignored in a changes check; resuming by run id skipping that run's own files; `enrich` finding nothing to do after `process`; `--max-cost-usd` never stopping a run whose model reports no cost; `export` hiding duplicate findings; `setup` repeating the repository analysis after a code change.
- The git commands of section 3 (the `...` ranges, `git -C ..`) were tried with git in a test repository, not through deepsec.
- The recipes and the "what now" block of deepsec-tui are planned, not built. Their names here follow the plan and may change.
- That deepsec sends nothing else over the network rests on its FAQ ("deepsec itself doesn't phone home"). We did not check every network call in the code.
