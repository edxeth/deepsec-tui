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

## 1. How to keep it from becoming endless

This section is **our suggestion**. The numbers come from one real project, where its owner counted them: a fix round that fixed 153 findings of every severity but high, and the check of the push that followed.

1. **Audit once.** Run the first audit, review files until none waits, and re-check the high and critical findings (section 5, "The first day on a repository"). What stays open then is your baseline, not a debt to pay down to zero. Why: on that project, after the fix round and a re-check of every severity, 184 findings were still open, 134 of them bug.
2. **Act on critical and high only.** Fix medium and high bug findings when that is cheap, or when you touch that code anyway. Keep bug and low findings as a backlog. Why: for each finding fixed, the push check found 1.24 new findings of any severity, 0.27 of medium and up, and none of high and up. The work grows when every severity is work, and ends when only critical and high are.
3. **Give each fix round a fixed list:** the open critical and high findings. "Send findings to a worktree" starts on exactly those. Do at most three rounds of fixing and checking. If blockers are still open after the third, decide with the owner of the code instead of starting a fourth. Why: each round changes code, and changed code gives the AI new things to report.
4. **Check each push.** "Check what I am about to push" reads the files of that push. Its new critical and high findings are the only ones that block the push. Push often, so that each check stays small. Why: the whole fix round went out as one push, and its check read 755 files. It found 190 new findings, none of them critical or high: that was the signal to stop.
5. **Write known issues into INFO.md.** An issue you accept, and a false alarm that keeps coming back, get one line each in `data/<project>/INFO.md` (section 5, "Known issues and false alarms"). Why: deepsec puts INFO.md into the prompt of every `process`, `revalidate` and `triage`; it is the one file you write that reaches all three.
6. **Check pulled code as changes.** After a pull, check the files of the pulled commits, not the whole repository (section 5, "After pulling other people's code"). Run a full re-audit only on purpose, for example before a launch or with a much stronger model. Why: a full re-audit pays for every file again and reports known issues again, often under new titles.

Zero open findings is not the goal, and you will not reach it: a later review of a file can report an old issue again under a new title, and new code brings new findings. You are done with a change when its push check finds no new critical or high finding.

## 2. How the tool guides you

### The next step (w)
The top of Home shows up to four lines. The first one starts with **Next:** and names the step that fits the state of your workspace, for example files that wait for an AI review, or serious findings that were never re-checked. Press `w` to open what it names: a recipe with its settings filled in, or the screen to look at. A paid step carries the cost mark `$`.

The tool picks the first rule that matches:

1. Install deepsec.
2. Set up a workspace with a first audit, or add a project to a workspace that has none.
3. Wait while a run or a setup is still going. deepsec-tui cannot see another machine, so a run recorded as running there counts as running for an hour after it took its files (deepsec stamps the files once, when the run takes them; a re-check or triage takes no files, so the hour counts from its start). After that hour the line says where the run is recorded and when it started, that the tool cannot see whether it still runs, and asks you to check that machine first (see the end of section 5).
4. Continue a setup that stopped before its AI review. A setup that paused at its coverage check gets no paid step: the line opens this guide at the setup step. A setup that stopped during its AI review has done its setup work, so the rules below name the files it left.
5. Run a stopped run again (see "After a run stopped" in section 5).
6. Review files that failed (at most 50 at a time).
7. Review waiting files (at most 50 at a time).
8. Re-check high and critical findings that were never re-checked.
9. Check what you are about to push, when your commits ahead of the upstream change files that still need a review (the reminder about commits not pushed).
10. Check this branch like a pull request, when this branch changed files that still need a review (the reminder about the branch).

Files that are changed and not committed, or staged, never become the next step (except rule 5: a check of them that you started and that stopped is offered again): they stay reminders below, and their recipes stay on the recipes screen. Check them before a commit if you like (section 5); the push check reads them once they are in a commit.

When none of these applies, it suggests a `scan` (no AI cost) if deepsec has no file records yet. It says it cannot tell instead when a stopped check left no list of its files, when file records could not be read, or when it cannot read which findings are open ("Cannot tell which findings are open: ..."). Otherwise it says that nothing is to be checked now and counts the open findings, for example "Nothing to check now. Open: 1 critical or high, 36 medium, 13 high bug, 134 bug (medium and below are not re-checked)." Open means not checked as fixed, false positive, accepted risk or duplicate. `w` then opens the findings with only the open critical and high ones, or all open findings when no critical or high one is open. Those counts are your baseline (section 1), not a list of work. When it cannot read a fact, it says what it cannot tell and why, and suggests nothing paid.

Home keeps these lines fresh by itself. While Home, the full list (`m`) or the recipes screen is on top, it looks for a change every 2 seconds without running git: the workspace's records, its config and setup lock, whether a recorded run's process still lives, and, with git hints on, the repository's HEAD, index and refs and every file git tracked at its last reading (up to 20,000) with their folders. So an edit to a tracked file shows within about 3 seconds. It also looks when the terminal regains focus, if the terminal reports that. It reads everything again only when the look sees a change. With git hints on, it also runs git at least every 2 minutes, for what the look cannot see, such as a new file in a folder that holds no tracked file. In a repository with more than 20,000 tracked files, or with a split index, the look cannot see an edit to a tracked file, so git runs every minute there. After 5 minutes without a key or a focus report, the look runs only every 30 seconds and git runs only when that look sees a change; the next key looks at once. The old lines stay until the new ones are ready. Nothing is read while a run is on screen.

### Reminders (m)
The lines under the next step are reminders: facts about your code that deepsec has not looked at. A counted reminder carries the mark `!`. When the lines do not fit, the last one says how many more there are. Press `m` for the full list. It shows every reminder with the files it counts, and enter on a line opens what it names.

The words mean this. The first sentence of each is also the line the `?` help gives on every screen that shows the word, and the context line of a selected row that shows it, when there is room:

- **reviewed in their current version:** deepsec's AI reviewed the file after its last scan, and the file has not changed since. deepsec's record of a file holds a fingerprint of the content it scanned; a changed file, a file deepsec never reviewed and a file without a record are not reviewed. A check passes the files that are not reviewed.
- **may have changed since their last review:** deepsec scanned the file again after its last AI review and does not record which version the AI read, so it may need a review again. Every full `scan` does this to every file it matches. A check passes these files too, so it pays for them again. After that review they count as reviewed.
- **left out:** deepsec-tui does not pass these files to deepsec, for example links and very large or unreadable files (the full list, m, gives the reason for each), and it leaves deepsec's own workspace files out of every count. Some the tool refuses to read: a symbolic link, not a regular file, larger than 8 MiB, a file it cannot read, or a name deepsec cannot read back from a list. Others could not be checked: more than 2000 files or more than 64 MiB to read at once, or a deepsec record that cannot be read. The check reads first the files that may need a review, in the same order as the cut at 50, so files left out for the 2000 or 64 MiB limit come in on later runs. A file that could not be checked reads "not checked: ...". When every file of a set is left out, the line still shows, with no mark and nothing to open.
- **skipped by deepsec's ignore rules:** deepsec skips these files by default (tests, build output such as dist, .md files and similar), so a check does not pass them.
- **ended early:** deepsec marked the run as ended with an error, which it does both when a run is stopped and when it fails; the batches that finished are kept. Section 5, "After a run stopped", says how to run the rest.
- **killed:** the run's record still says running but its process is gone (ended by SIGKILL, a signal deepsec does not handle, or a crash); the batches that finished are kept.
- **not known:** the run is recorded as running on another machine and took its files over an hour ago; deepsec-tui cannot see that machine, so whether it still runs is not known. deepsec lets a new run take its files back.
- **unreported, no cost reported:** deepsec recorded a cost of 0, which it does when the model reports no price, so the run may still have cost money. `--max-cost-usd` cannot stop such a model.
- **pass:** a pass is one more round of AI review over every file (process --reinvestigate with the pass number); it reads files that were already reviewed again, and each costs money. The recipe "Full re-audit (on purpose)" runs one, 50 files at a time.
- **coverage:** the step of deepsec's setup that checks whether the first scan found enough places in the code for the AI to read. The first audit stops after it.
- **cannot tell which were reviewed:** git listed only part of the files (more than 5000). No check runs on such a set, so the line has no mark and says to narrow it, for example with a `process` run and a path filter on one folder.
- **ahead of your copy of origin/main:** the count compares your branch with the remote branch as your git last fetched it. The tool never contacts the server, so fetch first when you want fresh numbers. **behind by** counts the commits you have not merged yet.

Deleted files are not counted. Files that deepsec skips by default (tests, `dist`, `.md` files and similar) are counted in the headline and named in its breakdown, "skipped by deepsec's ignore rules"; a check does not pass them. Files deepsec reviewed in their current version are named there too, "reviewed already", so the parts add up to the headline. Neither are the files of the deepsec workspace inside the repository (its config, `tech.json`, `revalidation/` and the rest of the data folder): they are left out before counting, and the line says how many, for example "3 files changed, not committed (0 staged, 2 unstaged, 1 new; 2 workspace files left out)". The headline, the breakdown and the list under `m` count the same files. A reminder with nothing to count is not shown.

Some lines say that git could not give a fact, and why:

- **Cannot tell which files are not committed: the git setting core.splitIndex is on ...** git changes a file in the git folder whenever it reads a split index. Git hints never write to your repository, so they do not count staged, unstaged and new files there. Once that setting is off, git hints list these files again.
- **1 commit ahead of your copy of origin/main; git cannot list their files here (the git setting core.splitIndex is on ...)** in the same repository: the commits ahead and behind are still counted, for the upstream and for the branch, but their files are not listed, so no check of them is offered.
- **Cannot tell which unstaged or new files are not committed: ...** the staged files could still be listed. They get their own line, "files staged, not committed", and the recipe "Check what is staged".
- **This repository has no remote** and **This branch has no upstream** say what git reports; each shows on its own, also when another fact could not be read.
- **Git facts are not available: git hints need git 2.45 or newer ...** the line names the git it found. deepsec-tui asks that git for its version once per session (once each time you start deepsec-tui, after you trust a code folder) and runs no other git command with it; install git 2.45 or newer and start deepsec-tui again.
- **... still running on this project (recorded as running on another machine, ...)** the next step waits for a run on another machine (rule 3 above).

### Git hints (t)
The reminders about uncommitted, unpushed and branch changes need git. Git hints are off until you trust a code folder. Until then Home shows only what it reads from the workspace, and one line that offers git hints. Press `t` there. A dialog names the code folder and its repository (for a linked work tree also the git folder it shares) and says: "Git hints make this tool run read-only git commands in this folder to count changes deepsec has not reviewed. A repository's own git settings can make git run programs, so only do this for code you trust." The focus starts on **Not now**.

When you turn them on, the tool remembers what the dialog showed, in its own config folder: the folder and its repository. If the folder or its repository changed while the dialog was open, nothing is saved. Git hints need git 2.45 or newer. The tool then uses only low-level read-only git commands, with the repository's hooks, filters and other configured programs switched off, and it never contacts a server. It reads only the repository you trusted: each reading compares the work tree, the git folder and the shared git folder that git reports with the ones saved when you turned hints on, and when one differs, it reads nothing and says which. It checks this again before each git command, so a repository replaced during a reading gets no further command. Turning hints off, choosing another project or leaving the screen stops a reading at once, and ends a git command that is still running. Hints go off again when the repository in that folder is replaced, and when you press `t` while they are on (on Home or in the full list).

The config folder is `$XDG_CONFIG_HOME/deepsec-tui`, else `$HOME/.config/deepsec-tui`. Only absolute values count: with a relative HOME there is no config folder, and git hints say so. The folder may be a symbolic link (home-manager, stow); the folder it points to must belong to you and be writable only by you.

### Recipes
The row **recipes** on Home lists everyday situations. Each opens the right command with careful values filled in: at most 50 files for a review, high and critical findings for a re-check, and a first audit that stops before the AI reads files one by one. You can change every value in the form.

The four checks of your changes ("Check my uncommitted changes", "Check what is staged", "Check what I am about to push", "Check this branch like a pull request") pass deepsec an exact list of files that the tool makes itself:

- It takes the files not reviewed in their current version and the files that may have changed since their last review.
- Files already reviewed in their current version are left out, so you do not pay for them twice.
- Files it refuses to read or could not check are left out and counted (see Reminders).
- One run passes at most 50 files. Run the check again for the next 50: the files reviewed in the first run drop out of the list.
- A check refuses to start when git could list only part of the files, or when nothing is left to pass.
- When git cannot list the files at all, the recipe says why: "Git cannot list these files here: ..." with git's reason, for example "the branch has no upstream", or on the default branch "this is the default branch, so there is nothing to compare (a pull request compares a branch with origin/main); switch to the branch you want to check".

"Send findings to a worktree" is for a coding agent that fixes findings in a git worktree of its own (a Ralph loop, for example): it gets its own copy of the open findings and never needs to read or touch the `.deepsec` folder of your main checkout. The recipe needs git hints (`t`): it asks git for every worktree of the repository of the code folder (`git worktree list`, read-only, through the same safeguards as the reminders), wherever the worktree lives. You pick one from the list. The checkout of the code folder itself is not offered (it holds the workspace), and neither is a worktree inside the workspace, one whose folder is gone or that git calls prunable, or git's own folder, which git lists as the main worktree of a repository with a separate git folder or of a submodule; the list says why. On Run, the tool makes the folder `.deepsec-findings` in that worktree and writes `.deepsec-findings/.gitignore` holding `*` first, so git ignores the whole folder by itself: it changes no `.gitignore` of yours and nothing outside that folder. Then it runs `deepsec export --format md-dir --min-severity HIGH --out <worktree>/.deepsec-findings --project-id <project>`: one markdown file per open critical or high finding, in a folder per severity. The form starts on "Lowest severity: High and up", the fixed list of one fix round (section 1). You can pick a lower severity in the form; export ranks high bug above medium, so "Medium and up" there means critical, high, high bug and medium. Run it again for a fresh copy; the export removes the files of findings no longer open. It refuses when `.deepsec-findings` is a symbolic link, not a folder, or a folder without that `.gitignore` (not made by the tool) or with anything in it but earlier export files (a link inside it included), and when the worktree is gone from git since the Review. Export files a branch committed in that folder are replaced by the export. This folder is the only place where the tool writes into a repository, and only when you run this recipe.

"Investigate files that failed" works the same way for the files whose AI review failed. Its list is made against the folder deepsec reads the project in, the same folder the run gets as `--root`; a run set to another folder does not start. The list is made again when you press Run. If it changed since the Review, nothing starts and the Review shows the new list. The list file sits in the tool's cache folder and is removed when the run ends.

### Every paid step passes the review
A recipe, the next step and every command end on the Review screen. It shows the exact command line and, for a paid run, who bills it; the focus then starts on the button that goes back. For a check it also shows the recipe, how many files this run reads ("50 of 120 to read in this run") and how many are left out; `v` lists them all, with the reason for each file left out. When "Check what I am about to push" or "Check this branch like a pull request" needs more than one run, the Review also says how many files there are to read and how many runs that takes, for example "212 files to read: 50 in this run, about 5 runs in all", and adds "A push this large reads every touched file; pushing in smaller pieces keeps each check small." (the branch check adds "A branch this large reads every touched file; smaller branches keep each check small."; the other checks of chosen files show only the count) It gives no cost in money: deepsec often records no cost, and an earlier cost may come from another model. The settings of a check of chosen files do not offer the file limit, the path filter and the other settings deepsec ignores there, and the Review says "A check of chosen files reads exactly those files; the file limit does not apply to it." Nothing runs before you confirm there.

## 3. The idea

1. deepsec looks for security problems in your code and writes each one down as a finding: a description of the problem, its severity (how bad it is: CRITICAL, HIGH, MEDIUM, HIGH_BUG, BUG or LOW, worst first) and a suggested fix.
2. Some steps use only pattern rules (regular expressions that mark spots worth a look, called candidates) and cost nothing.
3. The other steps send code to an AI model and cost money each time they run: per file read, or per finding checked.
4. Everything deepsec learns stays in the `.deepsec` folder next to your code, called the workspace: one record per file, one record per run, and the reports you ask for.
5. Nothing leaves your machine except what the AI provider receives (parts of your code, in the prompts) and what `enrich` pushes with git; the default model route of `init` also signs you in to Vercel and creates a small project there.

## 4. The steps in order

Paid steps carry the cost mark `$` on Home. A step without the mark uses no AI. This guide gives costs as units (per file, per finding), never in money, because the price depends on your model and provider.

### init: set up the workspace and run the first audit
- **Does:** creates `.deepsec`, installs deepsec there, asks for a model and how to pay for it, lets an AI read the repository and write `INFO.md` (a short description of your code that every later AI step reads), runs a pattern scan, checks that the patterns cover the risky parts of the code, may ask the AI for extra patterns, scans again, then investigates every flagged file with AI.
- **Needs:** a repository you trust, and a model account.
- **Costs:** one AI analysis of the repository, a few AI calls for extra patterns when coverage has gaps, then one AI investigation per flagged file. On a large repository the last part is by far the biggest.
- **Leaves:** `.deepsec/` with `deepsec.config.ts`, `generated-matchers.ts`, `data/<project>/INFO.md`, setup progress in `data/<project>/setup/`, file records and run records. deepsec's `.gitignore` keeps the config, `INFO.md` and the generated patterns for you to commit, and keeps the results out of git.
- **Repeat:** never. If it stops, continue it as the next step says (see `setup` below).
- **Bound:** the recipe "First audit of this repository" sets `--through coverage` (Stop after: coverage), which stops before the per-file AI work. `--max-cost-usd` stops only the per-file part, and only when the model reports a cost (mistake 10). `--max-duration 2h` stops at a safe point.

### setup: continue an init that stopped
- **Does:** picks up at the first step that is missing, stale or failed.
- **Costs:** the steps it runs again. deepsec keys the repository analysis on the content of every file, so after any code change `setup` runs the paid repository analysis again.
- **Repeat:** only to finish an interrupted init, and soon after it stopped. What to do depends on where it stopped, as the next three points say.
- **Stopped before its AI review** (an error, ctrl+c, the time limit): pick "Continue a setup that stopped". It runs `setup --through coverage` and stops after the coverage check, like the first audit.
- **Stopped during its AI review** (a spending or time limit, an error, ctrl+c): the setup work is done. Do not run setup again. Pick "Investigate waiting files", and "Investigate files that failed" for the files that failed.
- **Paused at the coverage check:** the first scan found too few places for the AI to read. deepsec prints the files to look at; read them first. Running setup again asks the AI for new matchers each time, which costs money. The next step opens this section instead of a paid recipe.
- Once you run a full `scan` that finishes, or a `process`, after the stop, the tool stops suggesting setup and names the files those runs left. The scans that setup runs itself do not count: a setup killed during its own scan still says to continue setup. Its AI review is different: deepsec notes that review in its setup record only when the review ends, so a setup killed during it leaves an AI review that the tool counts as yours. The next step is the same either way: the files that review left.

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
- **Repeat:** after a scan that found new waiting files, or after a run that stopped (a new run takes what the stopped one left).
- **Bound:** `--limit 50` (Most files to investigate), which the recipe "Investigate waiting files" sets. deepsec's FAQ says to run 50 files first to learn what a file costs with your model.

### Changes check: process with a list of changed files
- **Does:** `process` with one of `--diff`, `--diff-staged`, `--diff-working`, `--files` or `--files-from` (the "Files to investigate" choice in the form). deepsec scans only those files and has the AI read every one of them, also files with no pattern hit, and also files it investigated before.
- **Costs:** one AI investigation per listed file, every time you run it.
- **Leaves:** the same as `process`, plus a scan run record. `--comment-out <file>` also writes a pull-request comment when there are new findings.
- **Ignores:** `--limit` and `--filter`. The only bound is a shorter file list. deepsec skips tests, `dist`, `.md` files and similar unless you set `--no-ignore`.
- **Exit code:** 0 when it found nothing new (or had nothing to check), 1 when it found something or a batch failed.
- **Watch out:** `--diff <ref>` compares the ref with your working folder, not with HEAD as deepsec's help text says. `--diff-working` takes unstaged and new files and misses files you staged and did not edit again. The check recipes do not use these flags: they compute the list of files themselves, at most 50 per run, and pass it with `--files-from` and the code folder with `--root`.

### revalidate: re-check findings for false positives
- **Does:** an AI agent reads each finding again, with the code and its git history, and gives a verdict: true positive, false positive, fixed, uncertain or duplicate.
- **Needs:** findings.
- **Costs:** one AI investigation per file it takes; deepsec's docs call it comparable to `process`.
- **Leaves:** a verdict on each finding it checked.
- **Repeat:** after each `process` that added findings. Findings that already have a verdict are skipped unless you set `--force`.
- **Which files:** `--min-severity` and `--filter` choose files, not findings. `--min-severity HIGH` takes each file that holds a high or critical finding without a verdict. In each file it takes, it checks every finding without a verdict, of any severity. With `--force` it takes each file that holds a high or critical finding, verdict or not, and checks every finding in it again, of any severity. A finding marked accepted risk keeps that verdict, also with `--force`. `--filter` takes the files whose path starts with its value.
- **Bound:** `--min-severity HIGH` (pick the recipe "Re-check serious findings"), `--limit`, `--filter <path>`. deepsec's FAQ says to re-check HIGH and above before you act on findings.

### triage: sort findings by priority
- **Does:** a cheap AI pass gives the findings of one severity (MEDIUM unless you choose another) a priority P0, P1, P2 or skip, without reading the code. It always uses a Claude model.
- **Costs:** a small amount per finding.
- **Our suggestion:** skip it at first. `revalidate` reads the code; `triage` does not.

### enrich: add git history, then commit and push
- **Does:** stores the recent committers of each file with findings, and owner data when the workspace has an ownership plugin. If it changed anything, it then runs `git add -A`, `git commit`, `git pull --rebase` and `git push origin HEAD:main` in the data folder (another branch through `DEEPSEC_DATA_BRANCH`).
- **Costs:** no AI. With an ownership plugin, one request per file to that service.
- **Watch out:** `process` already stores the committers, so `enrich` usually finds nothing to do and pushes nothing. With `--force` it redoes every file and pushes. When the data folder sits inside your repository, `git add -A` stages every change in the whole repository. deepsec-tui refuses to run `enrich` unless the data folder is the top of its own git repository. When you press Run, it reads the repository's git facts again and refuses the launch when any of them changed since the Review, also any git setting.
- **Our suggestion:** leave it out of your routine. No recipe runs it.

### Read results: findings, past runs, status, report, export, metrics
- **Costs:** nothing. They do not change the file records.
- **findings** and **past runs** are deepsec-tui screens. `status` shows counts. `report` writes a summary to `data/<project>/reports/` and overwrites the last one (pick the recipe "Write the report"). `export` writes JSON or one markdown file per finding (pick the recipe "Save findings as markdown files"). `metrics` counts across all projects.
- **Watch out:** `export` hides findings checked as fixed, false positive, accepted risk or duplicate unless you set `--include-resolved` (mistake 9). `export --format md-dir` deletes the `.md` files in its severity folders that are not part of the new export, so give it a folder of its own. The recipe uses a folder of its own in the workspace.

## 5. Routines

All routines are **our suggestion**: deepsec's docs describe the steps, not when to run them. With git hints on, the reminders on Home tell you when a routine is due. The commands by hand assume that the project's code folder is the top of the git repository and that `.deepsec` sits in it. With more than one project in the workspace, add `--project-id <id>`.

### The first day on a repository
1. Pick the recipe "First audit of this repository". It runs `init --through coverage`: setup, scans and the coverage check, no per-file AI work yet.
2. Read `data/<project>/INFO.md` and fix what is wrong; every AI step reads it. Look at `generated-matchers.ts`. Commit both.
3. Pick "Investigate waiting files" (`process --limit 50`). Note the cost in Past runs, if your model reports one.
4. Pick it again, or run `process` with a limit you can afford, until no files wait.
5. Pick "Re-check serious findings" (`revalidate --min-severity HIGH`).
6. Read the findings screen, or pick "Write the report".
7. Fix the open critical and high findings (section 1). What is still open after that is your baseline. From now on, check each push.

### Before a push
This is the main routine (section 1). Pick the recipe "Check what I am about to push". It takes the files that your commits ahead of the upstream change (the upstream is the remote branch your branch tracks, as of your last fetch). By hand: `deepsec process --diff '@{u}...HEAD'`. The three dots compare your branch with the point where it left its upstream. Without an upstream, use `origin/main...HEAD`. If you checked every commit already, skip this.

1. Run the check. When the Review says it needs more than one run, run it again until no file is left; next time, push smaller pieces.
2. Its new critical and high findings block the push. The next step then offers to re-check them; do that first, it drops false alarms.
3. Fix what stays, commit, and check again. The check leaves out the files reviewed in their current version, so it reads only what changed since. Stop after at most three rounds; if blockers are still open then, decide with the owner of the code.
4. New findings of medium and lower do not block the push. Push. They join the baseline.

### Before a commit
Optional. Prefer the push check: a file you change in three commits is read three times when you check each commit, and once when you check the push. Pick the recipe "Check what is staged". It checks the staged files that are not reviewed in their current version, or may have changed since their last review, at most 50 per run. If you commit with `git commit -a`, pick "Check my uncommitted changes" instead: it also takes unstaged and new files. deepsec reads each file as it is in your folder, so a file you changed again after staging is read in its newer version. By hand, for staged, unstaged and new files together, from inside `.deepsec`:

    { git -C .. diff --name-only --diff-filter=AMRC HEAD; git -C .. ls-files --others --exclude-standard; } | deepsec process --files-from -

By hand, each listed file costs one investigation, also when deepsec reviewed it before. Check before each commit or before each push, not both, or you pay twice for the same files.

### For a pull request
Pick the recipe "Check this branch like a pull request". It takes the files this branch changed since it left the default branch of `origin`. It can also write a review comment: set the comment file in its form. The comment covers the files of one run only: a branch with more than 50 changed files needs several runs, and each writes a new comment for its own files; the run view names the file when the run ends. Without a file of your own, each run writes its comment to a new file in the tool's cache folder (`~/.cache/deepsec-tui/pr-comment-<project>.<pid>.<time>.<n>.md`, or under `$XDG_CACHE_HOME`). deepsec-tui never deletes these files, so they collect there; remove them when you no longer need them. By hand: `deepsec process --diff origin/main...HEAD`. Add `--comment-out comment.md` to get a comment you can paste.

A local habit is not a gate: it runs only when someone remembers it. For every pull request, set up the CI job from deepsec's own docs (`dist/docs/reviewing-changes.md` in the deepsec package, "This is the workflow we use to review our own PRs"). Keep its two jobs apart as shown there: the job that runs the pull request's code must not have write access.

### After pulling other people's code
Check the files of the pulled commits, not the whole repository.

1. Before you pull, note the commit you are on: `git rev-parse HEAD`.
2. Pull. Commit or stash your own changes first: deepsec reads each listed file as it is in your folder, so your uncommitted edit to a pulled file would be reviewed with it.
3. From inside `.deepsec`, run `deepsec process --diff '<commit>...HEAD'`, where `<commit>` is the commit you noted. It reads every file the pulled commits changed, also files deepsec reviewed before, one investigation each. It scans those files itself, so no full `scan` is needed (mistake 12 says what a full scan costs later). On a branch, "Check this branch like a pull request" checks everything the branch changed.
4. If it found critical or high findings, the next step offers to re-check them. Their owner should fix the real ones.

### A full re-audit, on purpose
Only when you decide on it, for example before a launch, or with a much stronger model. It is not a routine. It pays for every file deepsec has a record of again, and it reports known issues again, often under new titles, without a verdict.

1. To have new files found first, run `scan` (no AI cost).
2. Do not pick "Investigate waiting files" now: the pass reads the waiting files too, so you would pay for them twice.
3. Pick "Full re-audit (on purpose)" (`process --reinvestigate <N> --limit 50`), and pick it again until no file is left in the pass; the recipes screen shows "pass <N>: <k> left". Choose the model at the first run and keep it: the pass skips a file it already read, also when another model read it.
4. If an older pass still has files left, the recipe continues that pass. To start a new one, set a higher pass number in the form.
5. Pick "Re-check serious findings" afterwards, and plan its cost: the pass leaves many findings without a verdict.

### After fixing findings
1. Commit the fix.
2. For one fixed file, run `revalidate --force --filter <path of the fixed file>` (the settings of `revalidate`). `--force` re-checks findings that already have a verdict; without it a fixed finding stays "true positive" for ever. The verdict becomes "fixed" when the agent sees the fix. It checks every finding in each file whose path starts with that value.
3. For a fix round, pick "Re-check serious findings after a fix" (`revalidate --force --min-severity HIGH`). It takes every file that holds a high or critical finding, also files you did not touch, and checks every finding in those files again, of any severity: one investigation per such file.
4. Medium and high bug findings that the round fixed in other files stay listed as open. That matters only before you send another round that includes them to a worktree. Re-check them first with Lowest severity "High bug and up" and force (`revalidate --force --min-severity HIGH_BUG`). A re-check ranks medium above high bug, so this takes the files with a critical, high, medium or high bug finding.
5. The push check of the fix looks for new problems in the new code (section 5, "Before a push"). It does not change the old verdicts.

### Known issues and false alarms
deepsec 2.3.16 has no command that marks a finding as an accepted risk, and deepsec-tui does not write deepsec's records. `INFO.md` is the place for both kinds: deepsec puts it into the prompt of every `process`, `revalidate` and `triage`.

1. Open `.deepsec/data/<project>/INFO.md`.
2. Add one line per issue: the file, what the AI reports there, and why it is accepted or not a problem. For example: "src/cache/key.ts: MD5 builds a cache key here, not a password hash; not a finding." deepsec's docs say a few hundred words of context in all is the right length.
3. Commit `INFO.md`.
4. Re-check the file: `revalidate --force --filter <path>`. A false alarm then gets the verdict false positive and leaves exports. An accepted issue is real, so it stays open; the line tells later reviews about it, and the AI may still report it again.

### After a run stopped
**How a stop works.** `esc` or `ctrl+c` in the live view asks first. deepsec does not stop between batches: on an interrupt it marks its run as ended and, with the Pi agent, goes on with every batch left. So the stop ends it when you confirm: SIGINT, so that deepsec writes its mark, then SIGKILL 2 seconds later. The dialog does not pause the run, and it shows the batches as they go: a batch that finishes before deepsec is ended is kept; the batch still running then is lost. deepsec records no cost for a lost batch, and the provider may still charge for the part it did. The run view's cost after the stop is what deepsec recorded and says that the lost batch's cost is not included. To keep a running batch, choose **Keep running** and let the run finish. The stop reaches every process in deepsec's process group, not only deepsec. When a process cannot be ended (one that left the group, or one that still runs after SIGKILL), the run view says so and gives its process id. deepsec-tui ends a run the same way when it is itself ended during the run (quit, SIGTERM, a closed terminal).

**The states of a run.** Home, Past runs and the project picker use the same five words. **running**: its deepsec process lives, whatever its record says (deepsec writes "error" into the record of an interrupted run before its process ends, and "done" later). Once the process is gone the record decides: **done**; **ended early**, a record that says error, which deepsec writes both when a run is stopped and when it fails; **killed**, a record that still says running (SIGKILL or a crash). deepsec writes a run's totals only at an orderly end, so for an AI review that ended early or was killed Past runs sums what the file records hold for it (files, new findings, cost), marks the figures with `+` and says "so far recorded"; a batch lost at the stop is not in them. A run recorded on another machine is running there for an hour after it took its files, and **not known** after that (see the end of this section).

A run that stopped (ctrl+c, an error, out of credits) is never resumed by deepsec-tui. The next step on Home, `r` in Past runs and `r` in the run view after the stop all open a new run, and the Review shows it first. What the new run costs depends on the kind of run:

- **A full `process` run:** the recipe "Finish an AI review that stopped" (`process --limit 50`). It continues with what is left: the waiting files, the failed ones and the ones the stopped run held. Finished files are not read again, so they cost nothing more.
- **A new pass (`process --reinvestigate <N>`):** the same recipe, run as the same pass, with the same N. deepsec marks each file it reviews in a pass with N; a file reviewed outside the pass stays in it, and the next run of the pass pays for it again. The run view knows the stopped run's settings and keeps the pass, its file limit and its path filter. deepsec's run record does not say whether a run was a pass, so Home and Past runs read it from the stopped run's own entries in the file records. When no file of the stopped run finished, nothing tells, and the Review says so: if it was a pass, open "Full re-audit (on purpose)" instead. A pass with no number (`--reinvestigate` alone) reads every file again, also the ones the stopped run finished.
- **A re-check (`revalidate`):** "Finish a re-check that stopped". From the run view it keeps the stopped run's severity, its `--force` and its path filter. deepsec does not record these in the run, so from Home or Past runs it re-checks HIGH and up (`--min-severity HIGH`) that have no verdict yet, and says so; set them again if the stopped one checked more. Without `--force` it skips findings that already have a verdict; with `--force` it checks them all again.
- **A triage:** "Finish a triage that stopped". It skips findings already sorted. deepsec does not record which severity the stopped one sorted, so the form starts on deepsec's default.
- **A change check:** the matching check, with its list made again now. deepsec keeps no list of the files of a check. The new list leaves out the files reviewed in their current version, so the files the stopped run finished are not read again. A check of `--diff <ref>` runs again with the same ref: deepsec lists those files again itself and reads every one again, also the ones the stopped run finished. A list deepsec-tui cannot make again (paths you typed) opens the settings, and you choose the files again.

A run recorded as running on another machine is never called stopped: deepsec-tui cannot see that machine. For an hour after it took its files it counts as running. After that the next step names the machine and when the run started there, and asks you to check that machine first. An AI review can then be run again here; deepsec lets the new run take its files back even if that machine still works on them. A re-check or triage takes no files, so for those the next step only says that the tool cannot tell, and Past runs still offers `r`.

## 6. Common mistakes

1. **Committing every day and never scanning.** **What happens:** the workspace describes the code as it was on the day of the audit. **Instead:** turn on git hints and act on the reminders, or check your changes before a push (section 5).
2. **Scanning and never investigating.** **What happens:** `scan` only marks spots. No AI has read them, so there are no findings. **Instead:** follow `scan` with "Investigate waiting files".
3. **Investigating and never re-checking.** **What happens:** the list holds the agent's first opinion, false positives included. **Instead:** pick "Re-check serious findings" after each `process` that added findings.
4. **Believing a later full run looks again at files you changed.** **What happens:** `scan` updates a changed file's record but keeps its status `analyzed`, and `process` takes only waiting files. A changed file is never read again, and a file with no pattern hit is never read at all. **Instead:** check your changes before each push (recipe "Check what I am about to push"; on a branch, "Check this branch like a pull request"). Pick "Full re-audit (on purpose)" (`process --reinvestigate <N>`) only when you decide on a full re-audit: it pays for every file again, 50 at a time, and reports known issues again (section 5, "A full re-audit, on purpose"). The recipe continues the newest pass while files are left in it, and starts a new pass only when every file was read in the last one.
5. **Using a changes check on a branch and getting the main branch's files too.** **What happens:** `--diff origin/main` compares the tip of `origin/main` with your working folder. Files that changed on main after you branched off, and your uncommitted files, are investigated too, and each costs money. **Instead:** pick "Check this branch like a pull request", or use `--diff origin/main...HEAD` with three dots.
6. **Re-running a changes check and paying twice.** **What happens:** a changes check investigates every listed file again, finished or not. **Instead:** run it once per set of changes. The check recipes leave out the files already reviewed in their current version, and run again they take only the files not reviewed yet; by hand, narrow a second run with `--files` to the files you changed since.
7. **Resuming blindly after an interruption.** **What happens:** after ctrl+c deepsec marks the run as ended with an error (Past runs: ended early). Resuming it by its run id (`--run-id`, typed in the settings) skips the files that run held when it stopped, and a changes check resumed without its file list turns into a normal `process` over all waiting files. deepsec-tui offers no resume. **Instead:** run the same command again, as deepsec's FAQ says; the next step on Home and `r` in Past runs and in the run view do that (section 5, "After a run stopped"). A plain `process` picks up waiting, failed and abandoned files and does not pay again for finished ones. After a stopped new pass, run the pass again with the same number, not a plain `process`, or the files it held are read again by the pass, at a new cost; the next step and `r` do that when they can tell. A changes check by hand pays again for every file in its list, so shorten the list first; the check recipes make the list again without the files already reviewed.
8. **Running `enrich` without knowing that it commits and pushes.** **What happens:** a commit and a push to the remote's main branch (the enrich step above). **Instead:** leave it out, or read the git block on its Review screen first.
9. **Reading `export` output and missing resolved findings.** **What happens:** findings checked as fixed, false positive, accepted risk or duplicate are left out by default, so a fix leaves no trace in the file. **Instead:** add `--include-resolved` when you want the full history.
10. **Trusting a cost of zero.** **What happens:** deepsec records the cost the model reports. Some models report none: Pi models without prices (such as deepsec's pass-through Vercel AI Gateway models), and Codex models missing from deepsec's price table. deepsec then records a cost of 0, which deepsec-tui shows as "no cost reported" ("unreported" in the cost column of Past runs), never as `$0.00`: the run may still have cost money. `--max-cost-usd` never stops such a model. A run whose record holds no cost at all reads "unknown". Small costs keep their digits (`$0.0035`). The cost of a stopped run leaves out the batch lost at the stop. **Instead:** read your provider's bill, and bound the work with `--limit` or a shorter file list.
11. **Stopping a run to save money.** **What happens:** deepsec cannot stop between batches, so the stop ends it 2 seconds after you confirm. The batch running then is lost, also one deepsec started in those 2 seconds. deepsec records no cost for it, and your provider may still charge for the part it did. Running the work again pays for it again. **Instead:** let a run finish, and bound it beforehand with `--limit` or a short list of files.
12. **Running a full `scan` between reviews.** **What happens:** a full `scan` marks every file it matches as scanned again, and deepsec does not record which version it reviewed. Every reviewed file with a match then reads "may have changed since their last review", and the change checks pay for those files again. **Instead:** after the first audit, use the change checks for your own changes, and run a full `scan` when you want new files found.
13. **Running an AI review again while another machine may still run it.** **What happens:** deepsec-tui cannot see another machine. An hour after a run there took its files, the next step and Past runs offer to run it again here, and deepsec lets the new run take those files back. If the run there still goes, the same files are read twice, and each reading costs money. **Instead:** check that machine first.
14. **Killing deepsec-tui during a run.** **What happens:** when deepsec-tui is ended normally (`q`, SIGTERM, a closed terminal) it stops deepsec as the stop does. When it is killed with SIGKILL, it cannot. On Linux deepsec of the live view is killed with it, but helper processes deepsec started can stay; on macOS deepsec runs on to its end, unseen, and its batches still cost money. **Instead:** quit with `q`, or stop the run first. When the stop finds a process of deepsec it could not end, it says so and gives its process id.
15. **Treating every severity as work.** **What happens:** each fix changes code, and the check of that code finds new findings. On one project a round that fixed 153 findings of every severity except high brought 190 new ones; none was critical or high. Fixing all of them starts the next round, and the rounds never end. **Instead:** act on critical and high. Fix medium and high bug findings when that is cheap or when you touch that code anyway; keep bug and low as a backlog (section 1).
16. **Checking a huge fix round as one push.** **What happens:** the push check reads every file the round touched, also a file with a one-line change, one investigation each. On that project it read 755 files. **Instead:** push after each small fix, so each check stays small. The Review says when a check needs more than one run.
17. **Expecting zero findings.** **What happens:** a later review of a file can report an old issue again under a new title, and new code brings new findings, so the count never reaches zero. **Instead:** stop when the push check finds no new critical or high finding, or after at most three fix rounds. Write accepted issues and recurring false alarms into `INFO.md` (section 5, "Known issues and false alarms").

## 7. Cheat sheet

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
| A run stopped partway | - | Run the same command again, without `--run-id` |
| About to push (the main routine) | Check what I am about to push | `process --diff '@{u}...HEAD'` |
| About to commit staged files (optional) | Check what is staged | `process --diff-staged` |
| About to commit everything (optional) | Check my uncommitted changes | the command under "Before a commit" |
| Opening a pull request | Check this branch like a pull request | `process --diff origin/main...HEAD` |
| You pulled other people's commits | - | `process --diff '<commit>...HEAD'`, with the commit you were on before the pull |
| Every pull request, without fail | - | deepsec's CI job from `reviewing-changes.md` |
| New findings to trust or reject | Re-check serious findings | `revalidate --min-severity HIGH` |
| All findings, all severities | - | `revalidate` |
| You fixed one finding | - | `revalidate --force --filter <file>` |
| A fix round is done | Re-check serious findings after a fix | `revalidate --force --min-severity HIGH` (every finding in each file that holds a high or critical one) |
| A round fixed medium or high bug findings, before you send them again | - | `revalidate --force --min-severity HIGH_BUG` |
| An accepted issue or a false alarm that keeps coming back | - | one line in `data/<project>/INFO.md`, then `revalidate --force --filter <file>` |
| A full re-audit you decided on (a launch, a much stronger model) | Full re-audit (on purpose) | `process --reinvestigate <N> --limit 50`, with the N of a pass that still has files left |
| A summary to read | Write the report | `report` |
| One file per finding to share | Save findings as markdown files | `export --format md-dir --out <own folder>` |
| An agent fixes the critical and high findings in another worktree | Send findings to a worktree | `export --format md-dir --min-severity HIGH --out <worktree>/.deepsec-findings`, after writing `*` to its `.gitignore` |
| Fixed and rejected findings too | - | `export --include-resolved` |
| Owner data | - | Leave `enrich` out unless you have an ownership plugin |

## 8. What this guide does not know

- What deepsec really does comes from reading the code of deepsec 2.3.16 (`dist/cli.mjs`) and its bundled docs, checked with two small real runs with the Pi agent on a test repository (November 2026, a few cents each). Each real run reviewed only a handful of files, with one model and one file at a time.
- **Confirmed by the real runs:** the fingerprint that decides whether a file is reviewed in its current version (also for files with Windows line ends or a byte order mark); a full `scan` keeping a changed file's `analyzed` status, updating its fingerprint and marking every matched file as scanned again, while a file without a match is left alone; `revalidate` changing neither; a changes check reading exactly the listed files and paying again for a file it read before; deepsec stamping a run's files once, when it takes them; how a run answers ctrl+c and an interrupt (it marks its record as ended and goes on with its batches); a new run taking back the files of a stopped run; resuming by run id skipping that run's own files (it found nothing to do, marked the run done and left the file held); `--reinvestigate <N>` taking the files without an entry of pass N, whatever deepsec's own message says; the costs deepsec records per file, and none for a lost batch; a SIGKILL of deepsec-tui ending the live view's deepsec on Linux, with the run then shown as killed.
- **Refuted by the real runs, and changed since:** deepsec does not stop on an interrupt, so the stop now ends it 2 seconds later; the batch running when you open the stop dialog may finish and be kept, so the stop's words now speak of the moment deepsec is ended and no longer say what a lost batch costs; Past runs now shows what a stopped run recorded instead of "unknown"; a stopped new pass is now run again as that pass, not as a plain review that left its files in the pass.
- **Not confirmed by a real run,** because a run costs money: `--limit` and `--filter` being ignored in a changes check; `enrich` finding nothing to do after `process`; `--max-cost-usd` never stopping a run whose model reports no cost (no such model was used); `export` hiding duplicate findings; `setup` repeating the repository analysis after a code change, a setup paused at its coverage check asking the AI for new matchers again, and ctrl+c stopping setup's own AI review; a run on another machine and deepsec's hour; whether the provider charges for a lost batch; a SIGKILL that lands while deepsec writes a file record, which could leave that record cut short (deepsec writes records in place; the window is very short and was not seen); runs with more than one file at a time; macOS.
- The numbers of section 1 and of mistakes 15 and 16 come from one fix round on one project, counted by its owner; they show the pattern, not a rate you can plan with. That a later review can report a known issue again under a new title is read from deepsec's code (it keeps a new finding unless its title and kind match an old one of the same file); how often it happens was not measured.
- The git commands of section 5 (the `...` ranges, `git -C ..`) were tried with git in a test repository, not through deepsec.
- The next step, the reminders and the recipes of deepsec-tui were tested with made-up workspaces and git repositories, not on a real project.
- That deepsec sends nothing else over the network rests on its FAQ ("deepsec itself doesn't phone home"). We did not check every network call in the code.
