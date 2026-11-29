//! Tests for [super::advise]: a table per rule and per reminder from
//! hand-written facts, and a property test against an oracle of forbidden
//! pairs written from the plan (revision points 1, 2 and 4) without the
//! rule code.

use proptest::prelude::*;

use super::*;
use crate::workspace::{FileCounts, SetupPhase, SetupStop};

fn files(waiting: usize, error: usize) -> FileCounts {
    FileCounts {
        waiting,
        in_progress: 0,
        analyzed: 10,
        error,
        unknown: 0,
    }
}

fn set(files: usize, not_reviewed: usize, unknown: usize) -> FileSet {
    FileSet {
        files,
        review: Fact::Known(ReviewTally {
            not_reviewed,
            unknown,
            ..ReviewTally::default()
        }),
        complete: true,
        workspace: 0,
    }
}

fn quiet_git() -> GitSummary {
    GitSummary {
        uncommitted: Fact::Known(Uncommitted {
            staged: 0,
            unstaged: 0,
            new: 0,
            set: set(0, 0, 0),
        }),
        upstream: Upstream::Known {
            name: "origin/main".into(),
            ahead: 0,
            behind: Some(0),
            set: set(0, 0, 0),
        },
        branch: BranchVsDefault::OnDefault,
        staged: Fact::Known(set(0, 0, 0)),
    }
}

/// A finished project with nothing to do and a quiet git.
fn base() -> Facts {
    Facts {
        deepsec_found: true,
        workspace: Some(WorkspaceFacts {
            project: Some(ProjectFacts {
                setup: SetupFact::Complete,
                runs: Fact::Known(RunFacts {
                    running: 0,
                    has_full_scan: true,
                    interrupted: None,
                    ..RunFacts::default()
                }),
                files: Fact::Known(files(0, 0)),
                unchecked_serious: Fact::Known(0),
                open: Fact::Known(OpenCounts::default()),
            }),
        }),
        git_trusted: true,
        git: Some(Fact::Known(quiet_git())),
    }
}

fn project(f: &mut Facts) -> &mut ProjectFacts {
    f.workspace.as_mut().unwrap().project.as_mut().unwrap()
}

fn runs(f: &mut Facts) -> &mut RunFacts {
    match &mut project(f).runs {
        Fact::Known(r) => r,
        Fact::Unknown(_) => panic!("runs unknown"),
    }
}

fn git(f: &mut Facts) -> &mut GitSummary {
    match f.git.as_mut().unwrap() {
        Fact::Known(g) => g,
        Fact::Unknown(_) => panic!("git unknown"),
    }
}

fn next(f: &Facts) -> Step {
    advise(f).next.expect("a step")
}

// ---- rules (revision point 4), one case per rule ----

#[test]
fn rule_table() {
    type Edit = fn(&mut Facts);
    let cases: Vec<(&str, Edit, &str, bool, Answer)> = vec![
        (
            "deepsec missing",
            |f| f.deepsec_found = false,
            STEP_INSTALL_DEEPSEC,
            false,
            Answer::Screen(SCREEN_GUIDE),
        ),
        (
            "no workspace",
            |f| f.workspace = None,
            STEP_FIRST_AUDIT,
            true,
            Answer::Recipe(RECIPE_FIRST_AUDIT),
        ),
        (
            "workspace without project",
            |f| f.workspace = Some(WorkspaceFacts { project: None }),
            STEP_ADD_PROJECT,
            false,
            Answer::Screen(SCREEN_INIT_PROJECT),
        ),
        (
            "setup running",
            |f| project(f).setup = SetupFact::Running,
            STEP_WAIT_RUNNING,
            false,
            Answer::Screen(SCREEN_PAST_RUNS),
        ),
        (
            "a run alive",
            |f| runs(f).running = 1,
            STEP_WAIT_RUNNING,
            false,
            Answer::Screen(SCREEN_PAST_RUNS),
        ),
        (
            "alive beats an incomplete setup",
            |f| {
                runs(f).running = 2;
                project(f).setup = SetupFact::Stopped {
                    at: None,
                    why: SetupStop::Failed,
                };
            },
            STEP_WAIT_RUNNING,
            false,
            Answer::Screen(SCREEN_PAST_RUNS),
        ),
        (
            "setup stopped early",
            |f| {
                project(f).setup = SetupFact::Stopped {
                    at: Some(SetupPhase::Info),
                    why: SetupStop::Failed,
                }
            },
            STEP_CONTINUE_SETUP,
            true,
            Answer::Recipe(RECIPE_CONTINUE_SETUP),
        ),
        // At the coverage gate, setup again retries up to two
        // paid matcher proposals (cli.mjs 77124-77140); the step is free and
        // sends the user to read why first.
        (
            "setup paused at the coverage check",
            |f| {
                project(f).setup = SetupFact::Stopped {
                    at: Some(SetupPhase::Coverage),
                    why: SetupStop::NeedsInput,
                }
            },
            STEP_SETUP_PAUSED,
            false,
            // The guide at its setup section.
            Answer::Screen(SCREEN_GUIDE_SETUP),
        ),
        // A setup that stopped inside its AI review (limit,
        // failure, interruption) has passed the coverage gate; what is left
        // is the review of the waiting files, which process does
        // (continue-setup's --through coverage returns before it, 77308).
        (
            "setup stopped in its AI review, files wait",
            |f| {
                project(f).setup = SetupFact::Stopped {
                    at: Some(SetupPhase::Process),
                    why: SetupStop::Limit,
                };
                project(f).files = Fact::Known(files(7, 0));
            },
            STEP_PROCESS_WAITING,
            true,
            Answer::Recipe(RECIPE_PROCESS_WAITING),
        ),
        (
            "never fully scanned, no setup record",
            |f| {
                project(f).setup = SetupFact::NeverRan;
                runs(f).has_full_scan = false;
            },
            STEP_CONTINUE_SETUP,
            true,
            Answer::Recipe(RECIPE_CONTINUE_SETUP),
        ),
        (
            "setup unreadable, never scanned",
            |f| {
                project(f).setup = SetupFact::Unknown("invalid JSON".into());
                runs(f).has_full_scan = false;
            },
            STEP_CANNOT_TELL,
            false,
            Answer::Screen(SCREEN_GUIDE),
        ),
        (
            "interrupted standard process",
            |f| runs(f).interrupted = Some(Interrupted::Process { run_id: "r".into() }),
            STEP_RERUN_PROCESS,
            true,
            Answer::Recipe(RECIPE_RERUN_PROCESS),
        ),
        (
            "interrupted direct process",
            |f| {
                runs(f).interrupted = Some(Interrupted::Direct {
                    run_id: "r".into(),
                    source: Some("git-diff:staged".into()),
                    files_left: 3,
                    list_now: Some(3),
                })
            },
            STEP_RERUN_DIRECT,
            true,
            Answer::Recipe(RECIPE_RERUN_DIRECT),
        ),
        // The stopped check's list
        // cannot be made again (its files were committed, or deepsec kept
        // no list): the files it left wait, and a plain review takes them
        // (their locks are reclaimable, cli.mjs 72703-72717).
        (
            "interrupted direct process whose list is gone",
            |f| {
                runs(f).interrupted = Some(Interrupted::Direct {
                    run_id: "r".into(),
                    source: Some("files:cli".into()),
                    files_left: 3,
                    list_now: None,
                });
                project(f).files = Fact::Known(files(3, 0));
            },
            STEP_PROCESS_WAITING,
            true,
            Answer::Recipe(RECIPE_PROCESS_WAITING),
        ),
        (
            "interrupted direct process, its set now empty",
            |f| {
                runs(f).interrupted = Some(Interrupted::Direct {
                    run_id: "r".into(),
                    source: Some("git-diff:working".into()),
                    files_left: 3,
                    list_now: Some(0),
                });
                project(f).unchecked_serious = Fact::Known(7);
            },
            STEP_RECHECK_SERIOUS,
            true,
            Answer::Recipe(RECIPE_RECHECK_SERIOUS),
        ),
        (
            "interrupted revalidate",
            |f| runs(f).interrupted = Some(Interrupted::Revalidate { run_id: "r".into() }),
            STEP_RERUN_REVALIDATE,
            true,
            Answer::Recipe(RECIPE_RERUN_REVALIDATE),
        ),
        (
            "interrupted triage",
            |f| runs(f).interrupted = Some(Interrupted::Triage { run_id: "r".into() }),
            STEP_RERUN_TRIAGE,
            true,
            Answer::Recipe(RECIPE_RERUN_TRIAGE),
        ),
        (
            "files in error before waiting",
            |f| project(f).files = Fact::Known(files(7, 2)),
            STEP_PROCESS_ERRORS,
            true,
            Answer::Recipe(RECIPE_PROCESS_ERRORS),
        ),
        (
            "files waiting",
            |f| project(f).files = Fact::Known(files(7, 0)),
            STEP_PROCESS_WAITING,
            true,
            Answer::Recipe(RECIPE_PROCESS_WAITING),
        ),
        (
            "file counts unknown",
            |f| project(f).files = Fact::Unknown("no files folder access".into()),
            STEP_CANNOT_TELL,
            false,
            Answer::Screen(SCREEN_STATUS),
        ),
        (
            "serious findings unchecked",
            |f| project(f).unchecked_serious = Fact::Known(4),
            STEP_RECHECK_SERIOUS,
            true,
            Answer::Recipe(RECIPE_RECHECK_SERIOUS),
        ),
        (
            "findings unknown",
            |f| project(f).unchecked_serious = Fact::Unknown("x".into()),
            STEP_CANNOT_TELL,
            false,
            Answer::Screen(SCREEN_FINDINGS),
        ),
        (
            "all checked, top reminder becomes the step",
            |f| {
                git(f).branch = BranchVsDefault::Known {
                    default_name: "origin/main".into(),
                    ahead: 2,
                    behind: None,
                    set: set(3, 1, 0),
                }
            },
            STEP_CHECK_BRANCH,
            true,
            Answer::Recipe(RECIPE_CHECK_BRANCH),
        ),
        (
            "all checked, unreadable records",
            |f| {
                project(f).files = Fact::Known(FileCounts {
                    unknown: 2,
                    ..files(0, 0)
                })
            },
            STEP_CANNOT_TELL,
            false,
            Answer::Screen(SCREEN_STATUS),
        ),
        // Validation note (f): no file records at all is not "everything
        // checked"; a scan (free) finds the files worth a review.
        (
            "no file records",
            |f| {
                project(f).files = Fact::Known(FileCounts {
                    analyzed: 0,
                    ..files(0, 0)
                })
            },
            STEP_NO_RECORDS,
            false,
            Answer::Screen(SCREEN_SCAN),
        ),
        (
            "all checked",
            |_| {},
            STEP_NOTHING_TO_CHECK,
            false,
            Answer::Screen(SCREEN_FINDINGS),
        ),
        // Plan D: the closing line needs the open counts; unknown ones give
        // a free cannot-tell step, never the closing line.
        (
            "open findings unknown",
            |f| project(f).open = Fact::Unknown("records unreadable".into()),
            STEP_CANNOT_TELL,
            false,
            Answer::Screen(SCREEN_FINDINGS),
        ),
        (
            "runs unknown",
            |f| project(f).runs = Fact::Unknown("runs folder unreadable".into()),
            STEP_CANNOT_TELL,
            false,
            Answer::Screen(SCREEN_PAST_RUNS),
        ),
    ];
    for (name, edit, id, paid, answer) in cases {
        let mut f = base();
        edit(&mut f);
        let s = next(&f);
        assert_eq!(
            (s.id, s.costs_money, s.answer),
            (id, paid, answer),
            "{name}: {}",
            s.words
        );
    }
}

// The words name counts, the limit of 50 and what is unknown (revision
// point 4, owner decision on limits, and "when a fact is unknown the words
// say so").
#[test]
fn step_words_carry_counts_limits_and_reasons() {
    let mut f = base();
    project(&mut f).files = Fact::Known(files(120, 0));
    assert_eq!(
        next(&f).words,
        "120 files wait for an AI review: review the first 50"
    );
    project(&mut f).files = Fact::Known(files(1, 0));
    assert_eq!(next(&f).words, "1 file waits for an AI review: review it");
    project(&mut f).files = Fact::Unknown("permission denied".into());
    assert!(next(&f).words.contains("permission denied"));
    // Validation defect 9: the verb follows the parenthesis.
    let mut g = base();
    project(&mut g).unchecked_serious = Fact::Known(2);
    assert!(
        next(&g)
            .words
            .starts_with("2 serious findings (high or critical) were never re-checked"),
        "{}",
        next(&g).words
    );

    let mut f = base();
    runs(&mut f).interrupted = Some(Interrupted::Direct {
        run_id: "r".into(),
        source: Some("git-diff:staged".into()),
        files_left: 3,
        list_now: Some(3),
    });
    assert_eq!(
        next(&f).words,
        "A check of your staged files stopped before it finished (3 files left): run it again with the list of files made again now"
    );
    // A stopped check against a ref: deepsec lists the files again itself.
    runs(&mut f).interrupted = Some(Interrupted::Direct {
        run_id: "r".into(),
        source: Some("git-diff:origin/main".into()),
        files_left: 2,
        list_now: None,
    });
    assert_eq!(
        next(&f).words,
        "A check of the files changed against origin/main stopped before it finished (2 files left): run it again"
    );

    // Before the AI review only a duration limit stops setup (the cost
    // limit is passed to the process phase alone, cli.mjs 77325).
    let mut f = base();
    project(&mut f).setup = SetupFact::Stopped {
        at: Some(SetupPhase::Info),
        why: SetupStop::Limit,
    };
    assert_eq!(
        next(&f).words,
        "Setup stopped at its time limit during the threat model: continue setup to go on"
    );
}

// ---- reminders (revision points 1 and 2) ----

#[test]
fn reminder_table() {
    // The plan's own example wording.
    let mut f = base();
    git(&mut f).uncommitted = Fact::Known(Uncommitted {
        staged: 5,
        unstaged: 4,
        new: 3,
        set: set(12, 4, 0),
    });
    let r = advise(&f).reminders;
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].id, REMINDER_UNCOMMITTED);
    assert_eq!(
        r[0].words,
        "12 files changed, not committed (5 staged, 4 unstaged, 3 new): 4 not reviewed in their current version"
    );
    assert_eq!(
        (r[0].count, r[0].costs_money, r[0].answer),
        (Some(4), true, Answer::Recipe(RECIPE_CHECK_UNCOMMITTED))
    );

    // Unknown part of the set is said.
    git(&mut f).uncommitted = Fact::Known(Uncommitted {
        staged: 1,
        unstaged: 0,
        new: 0,
        set: set(1, 0, 1),
    });
    assert!(advise(&f).reminders[0].words.ends_with(
        "0 not reviewed in their current version, 1 may have changed since its last review"
    ));
    // Review not computable: the reason is shown, count is the set.
    git(&mut f).uncommitted = Fact::Known(Uncommitted {
        staged: 2,
        unstaged: 0,
        new: 0,
        set: FileSet {
            files: 2,
            review: Fact::Unknown("records unreadable".into()),
            complete: true,
            workspace: 0,
        },
    });
    let r = advise(&f).reminders;
    assert!(
        r[0].words.contains("records unreadable") && r[0].count == Some(2),
        "{:?}",
        r[0]
    );
    // Everything reviewed: no reminder.
    git(&mut f).uncommitted = Fact::Known(Uncommitted {
        staged: 2,
        unstaged: 0,
        new: 0,
        set: set(2, 0, 0),
    });
    assert!(advise(&f).reminders.is_empty());

    // Ahead of upstream, with "your copy of" and "behind by".
    let mut f = base();
    git(&mut f).upstream = Upstream::Known {
        name: "origin/feat".into(),
        ahead: 3,
        behind: Some(2),
        set: set(6, 4, 0),
    };
    let r = advise(&f).reminders;
    assert_eq!(
        r[0].words,
        "3 commits ahead of your copy of origin/feat (behind by 2), 6 files changed: 4 not reviewed in their current version"
    );
    assert_eq!(r[0].answer, Answer::Recipe(RECIPE_CHECK_UNPUSHED));

    // Plain lines without an upstream or a remote.
    git(&mut f).upstream = Upstream::NoUpstream;
    assert_eq!(advise(&f).reminders[0].id, REMINDER_NO_UPSTREAM);
    git(&mut f).upstream = Upstream::NoRemote;
    git(&mut f).branch = BranchVsDefault::NoDefault;
    let ids: Vec<_> = advise(&f).reminders.iter().map(|r| r.id).collect();
    assert_eq!(
        ids,
        vec![REMINDER_NO_REMOTE],
        "no remote: the missing default branch is not said again"
    );
    git(&mut f).upstream = Upstream::NoUpstream;
    let ids: Vec<_> = advise(&f).reminders.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![REMINDER_NO_UPSTREAM, REMINDER_NO_DEFAULT_BRANCH]);

    // Branch against the default branch.
    let mut f = base();
    git(&mut f).branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 1,
        behind: None,
        set: set(1, 1, 0),
    };
    assert_eq!(
        advise(&f).reminders[0].words,
        "This branch is 1 commit ahead of your copy of origin/main, 1 file changed: 1 not reviewed in its current version"
    );

    // Git facts unknown.
    let mut f = base();
    f.git = Some(Fact::Unknown("not a git repository".into()));
    let r = advise(&f).reminders;
    assert_eq!((r.len(), r[0].id), (1, REMINDER_GIT_UNKNOWN));
    assert!(r[0].words.contains("not a git repository"));
}

// After a full scan every earlier review is unknown; the
// next step must not call those files "not reviewed", and its words agree with the reminder.
#[test]
fn step_never_calls_unknown_files_not_reviewed() {
    let mut f = base();
    git(&mut f).branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 4,
        behind: Some(0),
        set: set(40, 0, 40),
    };
    let a = advise(&f);
    let s = a.next.unwrap();
    assert_eq!(s.id, STEP_CHECK_BRANCH);
    assert!(!s.words.contains("not reviewed"), "{}", s.words);
    assert!(
        s.words
            .contains("40 files that may have changed since their last review"),
        "{}",
        s.words
    );
    assert!(
        a.reminders[0].words.contains("0 not reviewed"),
        "{}",
        a.reminders[0].words
    );
    // Left-out files are named in the reminder and never counted.
    git(&mut f).branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 4,
        behind: Some(0),
        set: FileSet {
            files: 12,
            review: Fact::Known(ReviewTally {
                not_reviewed: 9,
                unknown: 0,
                left_out: 2,
                not_checked: 0,
                reviewed: 1,
                skipped: 0,
            }),
            complete: true,
            workspace: 0,
        },
    };
    let a = advise(&f);
    assert_eq!(a.reminders[0].count, Some(9));
    assert!(
        a.reminders[0].words.contains("2 left out"),
        "{}",
        a.reminders[0].words
    );
    assert!(a.next.unwrap().words.contains("9 files not reviewed"));
}

// Owner decision: without trust there is one line that offers git hints and
// no git reminder, whatever git facts exist.
#[test]
fn untrusted_project_gets_only_the_offer() {
    let mut f = base();
    git(&mut f).uncommitted = Fact::Known(Uncommitted {
        staged: 5,
        unstaged: 0,
        new: 0,
        set: set(5, 5, 0),
    });
    f.git_trusted = false;
    let a = advise(&f);
    let ids: Vec<_> = a.reminders.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![REMINDER_GIT_HINTS_OFF]);
    assert_eq!(a.reminders[0].answer, Answer::Screen(SCREEN_TRUST_GIT));
    assert_eq!(a.next.unwrap().id, STEP_NOTHING_TO_CHECK);
}

// Order by how soon the code leaves the machine. Plan D: after rule 8 the
// push check is the next step before the branch check, and the
// uncommitted changes stay a reminder.
#[test]
fn reminders_are_ordered_uncommitted_unpushed_branch() {
    let mut f = base();
    let g = git(&mut f);
    g.branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 4,
        behind: Some(1),
        set: set(8, 2, 0),
    };
    g.upstream = Upstream::Known {
        name: "origin/feat".into(),
        ahead: 1,
        behind: None,
        set: set(2, 2, 0),
    };
    g.uncommitted = Fact::Known(Uncommitted {
        staged: 0,
        unstaged: 1,
        new: 0,
        set: set(1, 1, 0),
    });
    let a = advise(&f);
    let ids: Vec<_> = a.reminders.iter().map(|r| r.id).collect();
    assert_eq!(
        ids,
        vec![REMINDER_UNCOMMITTED, REMINDER_UNPUSHED, REMINDER_BRANCH]
    );
    assert_eq!(a.next.unwrap().id, STEP_CHECK_UNPUSHED);
}

/// Open counts for the closing line.
fn open(critical_high: usize, medium: usize, high_bug: usize, bug: usize) -> OpenCounts {
    OpenCounts {
        critical_high,
        medium,
        high_bug,
        bug,
    }
}

// Plan D (1, 2): after rule 8 the push reminder's check beats the branch
// reminder's check, whichever has more files.
#[test]
fn after_rule_8_the_push_check_beats_the_branch_check() {
    let mut f = base();
    let g = git(&mut f);
    g.branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 9,
        behind: None,
        set: set(80, 70, 0),
    };
    g.upstream = Upstream::Known {
        name: "origin/feat".into(),
        ahead: 1,
        behind: None,
        set: set(2, 1, 0),
    };
    let s = next(&f);
    assert_eq!(
        (s.id, s.costs_money, s.answer),
        (
            STEP_CHECK_UNPUSHED,
            true,
            Answer::Recipe(RECIPE_CHECK_UNPUSHED)
        ),
        "{}",
        s.words
    );
    // Rule 8 still comes first.
    project(&mut f).unchecked_serious = Fact::Known(1);
    assert_eq!(next(&f).id, STEP_RECHECK_SERIOUS);
}

// Plan D: uncommitted and staged changes never become the paid next step;
// they stay reminders, and the next step is the push or branch check or
// the closing line.
#[test]
fn uncommitted_and_staged_changes_never_become_the_paid_step() {
    let mut f = base();
    git(&mut f).uncommitted = Fact::Known(Uncommitted {
        staged: 2,
        unstaged: 3,
        new: 1,
        set: set(6, 6, 0),
    });
    let a = advise(&f);
    assert!(
        a.reminders
            .iter()
            .any(|r| r.id == REMINDER_UNCOMMITTED && r.count == Some(6)),
        "{a:?}"
    );
    let s = a.next.unwrap();
    assert_eq!(
        (s.id, s.costs_money),
        (STEP_NOTHING_TO_CHECK, false),
        "{s:?}"
    );
    // The staged files on their own line (unstaged ones unknown) too.
    let mut f = base();
    git(&mut f).uncommitted = Fact::Unknown("git status failed".into());
    git(&mut f).staged = Fact::Known(set(3, 3, 0));
    let a = advise(&f);
    assert!(a.reminders.iter().any(|r| r.id == REMINDER_STAGED), "{a:?}");
    let s = a.next.unwrap();
    assert_eq!(
        (s.id, s.costs_money),
        (STEP_NOTHING_TO_CHECK, false),
        "{s:?}"
    );
    // With a branch to check, the branch check is the step, not the
    // uncommitted changes.
    git(&mut f).branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 1,
        behind: None,
        set: set(1, 1, 0),
    };
    assert_eq!(next(&f).id, STEP_CHECK_BRANCH);
}

// Plan D: a branch with no upstream has no push to check; the advice falls
// through to the branch check, else to the closing line.
#[test]
fn no_upstream_falls_through_to_the_branch_check_or_the_closing_line() {
    let mut f = base();
    git(&mut f).upstream = Upstream::NoUpstream;
    git(&mut f).branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 3,
        behind: None,
        set: set(4, 4, 0),
    };
    assert_eq!(next(&f).id, STEP_CHECK_BRANCH);
    git(&mut f).branch = BranchVsDefault::OnDefault;
    assert_eq!(next(&f).id, STEP_NOTHING_TO_CHECK);
}

// Plan D (3): the closing line's words carry the four open counts, and
// enter opens the findings browser on open critical and high findings, or
// on all open findings when there are none of those.
#[test]
fn the_closing_line_counts_open_findings_and_opens_them() {
    let mut f = base();
    project(&mut f).open = Fact::Known(open(1, 36, 13, 134));
    let s = next(&f);
    assert_eq!(
        (s.id, s.costs_money, s.answer),
        (
            STEP_NOTHING_TO_CHECK,
            false,
            Answer::Screen(SCREEN_FINDINGS_SERIOUS)
        )
    );
    assert_eq!(
        s.words,
        "Nothing to check now. Open: 1 critical or high, 36 medium, 13 high bug, 134 bug (medium and below are not re-checked)."
    );
    project(&mut f).open = Fact::Known(open(0, 2, 0, 5));
    let s = next(&f);
    assert_eq!(s.answer, Answer::Screen(SCREEN_FINDINGS));
    assert_eq!(
        s.words,
        "Nothing to check now. Open: 0 critical or high, 2 medium, 0 high bug, 5 bug (medium and below are not re-checked)."
    );
}

// ---- building facts from workspace reads ----

fn run(id: &str, kind: &str, phase: &str, created: &str) -> crate::workspace::RunRecord {
    use crate::workspace::{RunKind, RunPhase, RunRecord, RunStats};
    RunRecord {
        run_id: id.into(),
        record_path: id.into(),
        project_id: Some("demo".into()),
        kind: Some(RunKind::parse(kind)),
        phase: Some(RunPhase::parse(phase)),
        created_at: Some(created.into()),
        completed_at: None,
        pid: Some(1),
        hostname: None,
        agent_type: Some("pi".into()),
        model: None,
        matcher_slugs: vec![],
        scan_mode: None,
        scan_source: None,
        scan_file_count: None,
        invocation_mode: None,
        process_source: None,
        stats: RunStats::default(),
    }
}

// A run still alive is not "interrupted"; only the newest
// run of a kind counts; a direct run keeps its source; ctrl+c leaves
// phase "error" (cli.mjs flushActiveRuns).
#[test]
fn run_facts_from_records() {
    use crate::workspace::InvocationMode;
    let dead = |_: &crate::workspace::RunRecord| Life::Dead;
    // Newest first, as list_runs returns them.
    let mut direct = run("p2", "process", "error", "3");
    direct.invocation_mode = Some(InvocationMode::Direct);
    direct.process_source = Some("git-diff:working".into());
    let runs = vec![
        direct,
        run("p1", "process", "running", "2"),
        run("s1", "scan", "done", "1"),
    ];
    let mut sum = FileSummary::default();
    sum.processing_by_run.insert("p2".into(), 4);
    let r = run_facts(&runs, dead, Some(&sum));
    assert_eq!(r.running, 0);
    assert!(r.has_full_scan);
    assert_eq!(
        r.interrupted,
        Some(Interrupted::Direct {
            run_id: "p2".into(),
            source: Some("git-diff:working".into()),
            files_left: 4,
            list_now: None,
        })
    );

    // A newer finished run of the kind supersedes the interrupted one.
    let runs = vec![
        run("p3", "process", "done", "4"),
        run("p2", "process", "error", "3"),
    ];
    assert_eq!(run_facts(&runs, dead, None).interrupted, None);

    // Alive or on another machine: running, not interrupted.
    let runs = vec![run("v1", "revalidate", "running", "4")];
    for life in [Life::Alive, Life::Elsewhere] {
        let r = run_facts(&runs, |_| life, None);
        assert_eq!((r.running, r.interrupted.clone()), (1, None), "{life:?}");
    }
    let r = run_facts(&runs, dead, None);
    assert_eq!(
        r.interrupted,
        Some(Interrupted::Revalidate {
            run_id: "v1".into()
        })
    );
    assert!(!r.has_full_scan);

    // Real run: the record says error while the process lives (deepsec
    // writes done later): running while it lives (or cannot be checked),
    // unfinished once it is gone.
    let runs = vec![run("p9", "process", "error", "6")];
    for life in [Life::Alive, Life::Elsewhere] {
        let r = run_facts(&runs, |_| life, None);
        assert_eq!((r.running, r.interrupted.clone()), (1, None), "{life:?}");
    }
    for life in [Life::Dead, Life::ElsewhereOld] {
        let r = run_facts(&runs, |_| life, None);
        assert_eq!(r.running, 0, "{life:?}");
        assert!(r.interrupted.is_some(), "{life:?}");
    }

    // Triage is told apart from revalidate.
    let mut t = run("t1", "revalidate", "error", "5");
    t.agent_type = Some("triage".into());
    let runs = vec![t, run("v0", "revalidate", "done", "4")];
    assert_eq!(
        run_facts(&runs, dead, None).interrupted,
        Some(Interrupted::Triage {
            run_id: "t1".into()
        })
    );
}

// ---- oracle and property test ----

/// Steps that start paid AI work (written from the plan, not from the
/// rule code).
const PAID_STEPS: [&str; 11] = [
    "first-audit",
    "continue-setup",
    "rerun-process",
    "rerun-direct",
    "rerun-revalidate",
    "rerun-triage",
    "process-errors",
    "process-waiting",
    "recheck-serious",
    "check-unpushed",
    "check-branch",
];
const GIT_REMINDERS: [&str; 11] = [
    "uncommitted",
    "staged",
    "unpushed",
    "no-upstream",
    "no-remote",
    "upstream-unknown",
    "branch",
    "no-default-branch",
    "branch-unknown",
    "uncommitted-unknown",
    "git-unknown",
];

/// Every rule the advice must never break; returns the first broken one.
fn oracle(f: &Facts, a: &Advice) -> Result<(), String> {
    let s = a.next.as_ref().ok_or("no next step")?;
    // Every recipe the advice opens is in
    // the recipe table.
    let answers = std::iter::once(s.answer).chain(a.reminders.iter().map(|r| r.answer));
    for answer in answers {
        if let Answer::Recipe(id) = answer
            && crate::deepsec::recipe(id).is_none()
        {
            return Err(format!("opens recipe {id}, which is not in the table"));
        }
    }
    // Plan D: uncommitted and staged changes never become the next step.
    if matches!(
        s.answer,
        Answer::Recipe(
            crate::deepsec::recipe_ids::CHECK_UNCOMMITTED
                | crate::deepsec::recipe_ids::CHECK_STAGED
        )
    ) {
        return Err(format!("{} checks uncommitted or staged changes", s.id));
    }
    let paid = PAID_STEPS.contains(&s.id);
    if s.costs_money != paid {
        return Err(format!(
            "{}: cost mark {} but paid is {paid}",
            s.id, s.costs_money
        ));
    }
    if !f.deepsec_found && s.id != "install-deepsec" {
        return Err(format!("{} without deepsec", s.id));
    }
    let project = f.workspace.as_ref().and_then(|w| w.project.as_ref());
    let needs_project = !matches!(s.id, "install-deepsec" | "first-audit" | "add-project");
    if needs_project && project.is_none() {
        return Err(format!("{} without a workspace project", s.id));
    }
    if f.workspace.is_some() && s.id == "first-audit" {
        return Err("first audit in an existing workspace".into());
    }
    if let Some(p) = project {
        let known_runs = match &p.runs {
            Fact::Known(r) => Some(r),
            _ => None,
        };
        let files_held = matches!(&p.files, Fact::Known(c) if c.in_progress > 0);
        let anything_running = p.setup == SetupFact::Running
            || known_runs.is_some_and(|r| r.running > 0)
            || files_held;
        if paid && (anything_running || known_runs.is_none()) {
            return Err(format!("paid {} while a run may be going", s.id));
        }
        let files = match &p.files {
            Fact::Known(c) => Some(*c),
            _ => None,
        };
        if matches!(s.id, "process-waiting") && !files.is_some_and(|c| c.waiting > 0) {
            return Err("process-waiting without known waiting files".into());
        }
        if matches!(s.id, "process-errors") && !files.is_some_and(|c| c.error > 0) {
            return Err("process-errors without known failed files".into());
        }
        if s.id == "recheck-serious" && !matches!(p.unchecked_serious, Fact::Known(n) if n > 0) {
            return Err("recheck without known unchecked findings".into());
        }
        // Continue-setup runs setup --through coverage, which
        // returns before the AI review (cli.mjs 77308) and, at a failed
        // coverage gate, pays for new matcher proposals again (77124-77140):
        // it cannot finish a setup stopped in its AI review, and is not the
        // answer to a paused coverage gate.
        if s.id == "continue-setup"
            && matches!(
                &p.setup,
                SetupFact::Stopped {
                    at: Some(SetupPhase::Process),
                    ..
                } | SetupFact::Stopped {
                    at: Some(SetupPhase::Coverage),
                    why: SetupStop::NeedsInput
                }
            )
        {
            return Err(format!("continue-setup for {:?}", p.setup));
        }
        // A stopped check is run again only when its list can be
        // made again with files in it (or deepsec lists them itself from a
        // ref); else that step could not complete and would hide the rest.
        if s.id == "rerun-direct"
            && !known_runs.is_some_and(|r| {
                matches!(&r.interrupted, Some(Interrupted::Direct { source, list_now, .. })
                    if source.as_deref().is_some_and(|s| s.starts_with("git-diff:") && s.len() > 9 && s != "git-diff:working" && s != "git-diff:staged")
                        || list_now.is_some_and(|n| n > 0))
            })
        {
            return Err("rerun-direct whose list cannot be made again".into());
        }
        if s.id.starts_with("rerun-") && !known_runs.is_some_and(|r| r.interrupted.is_some()) {
            return Err(format!("{} without an interrupted run", s.id));
        }
        // A run recorded as running on another machine
        // is never called stopped or quiet (deepsec stamps a process run's
        // files once, cli.mjs 72801-72827); a re-check or triage there,
        // which takes no file (73058-73150), gets no paid re-run.
        if let Some(e) = known_runs.and_then(|r| r.interrupted_elsewhere.as_ref()) {
            if matches!(s.id, "rerun-revalidate" | "rerun-triage") {
                return Err(format!("{} for a run recorded on {}", s.id, e.host));
            }
            if s.id.starts_with("rerun-")
                && (s.words.contains("stopped")
                    || s.words.contains("quiet")
                    || !s.words.contains("cannot see"))
            {
                return Err(format!(
                    "{} words claim what is not known: {}",
                    s.id, s.words
                ));
            }
        }
        if s.id == "nothing-to-check" {
            let setup_done = match &p.setup {
                // Past the coverage gate: what is left are its files.
                SetupFact::Complete
                | SetupFact::Stopped {
                    at: Some(SetupPhase::Process),
                    ..
                } => true,
                SetupFact::NeverRan | SetupFact::Unknown(_) => {
                    known_runs.is_some_and(|r| r.has_full_scan)
                }
                _ => false,
            };
            let clean = files.is_some_and(|c| {
                c.waiting == 0 && c.error == 0 && c.unknown == 0 && c.in_progress == 0
            });
            if !(setup_done
                && clean
                && p.unchecked_serious == Fact::Known(0)
                && !anything_running
                && known_runs.is_some_and(|r| r.interrupted.is_none()))
            {
                return Err("everything checked while work is open or unknown".into());
            }
            // Plan D: uncommitted and staged changes stay reminders beside
            // the closing line; a push or branch to check does not.
            if a.reminders
                .iter()
                .any(|r| matches!(r.id, "unpushed" | "branch") && r.count.is_some_and(|n| n > 0))
            {
                return Err("nothing to check while a push or branch counts files".into());
            }
            let Fact::Known(open) = &p.open else {
                return Err("closing line without known open counts".into());
            };
            let want = if open.critical_high > 0 {
                Answer::Screen(SCREEN_FINDINGS_SERIOUS)
            } else {
                Answer::Screen(SCREEN_FINDINGS)
            };
            if s.answer != want {
                return Err(format!("closing line opens {:?}, not {want:?}", s.answer));
            }
            if !s
                .words
                .contains(&format!("Open: {} critical or high,", open.critical_high))
            {
                return Err(format!("closing line without its counts: {}", s.words));
            }
            if files.is_some_and(|c| c.analyzed == 0) {
                return Err("everything checked without one reviewed file".into());
            }
        }
    }
    for (rid, step) in [("unpushed", "check-unpushed"), ("branch", "check-branch")] {
        if s.id == step && !a.reminders.iter().any(|r| r.id == rid) {
            return Err(format!("{step} without its reminder"));
        }
    }
    for r in &a.reminders {
        if r.count == Some(0) {
            return Err(format!("{} with a zero count", r.id));
        }
        if r.costs_money != matches!(r.answer, Answer::Recipe(_)) {
            return Err(format!("{}: cost mark does not match its answer", r.id));
        }
        if matches!(r.answer, Answer::Recipe(_)) && r.count.is_none() {
            return Err(format!("{} opens a recipe without a count", r.id));
        }
        if !f.git_trusted && GIT_REMINDERS.contains(&r.id) {
            return Err(format!("{} without trust", r.id));
        }
        // A check refuses a set git listed only in
        // part, so nothing offers one.
        if matches!(r.answer, Answer::Recipe(_)) && set_of(f, r.id).is_some_and(|s| !s.complete) {
            return Err(format!(
                "{} offers a check of a set git listed in part",
                r.id
            ));
        }
    }
    let offers = a
        .reminders
        .iter()
        .filter(|r| r.id == "git-hints-off")
        .count();
    if offers != usize::from(!f.git_trusted) {
        return Err(format!(
            "{offers} offers to turn git hints on, trusted {}",
            f.git_trusted
        ));
    }
    let pos = |id: &str| a.reminders.iter().position(|r| r.id == id);
    let order = [pos("uncommitted"), pos("unpushed"), pos("branch")];
    let present: Vec<usize> = order.iter().flatten().copied().collect();
    if present.windows(2).any(|w| w[0] > w[1]) {
        return Err("reminders out of order".into());
    }
    // A step's "n ... not reviewed" never exceeds the files known
    // to be not reviewed in the set it checks.
    for (rid, step) in [("unpushed", "check-unpushed"), ("branch", "check-branch")] {
        if s.id != step {
            continue;
        }
        let known = known_not_reviewed(f, rid);
        if let Some(n) = number_before(&s.words, " not reviewed")
            && known.is_none_or(|k| n > k)
        {
            return Err(format!(
                "{step} says {n} not reviewed, the set knows {known:?}"
            ));
        }
    }
    for words in std::iter::once(&s.words).chain(a.reminders.iter().map(|r| &r.words)) {
        if words.is_empty() || words.chars().any(char::is_control) || words.contains("--") {
            return Err(format!("words not one plain line: {words:?}"));
        }
    }
    Ok(())
}

/// The set of a reminder in the facts.
fn set_of<'a>(f: &'a Facts, reminder: &str) -> Option<&'a FileSet> {
    let Some(Fact::Known(g)) = &f.git else {
        return None;
    };
    match (reminder, &g.uncommitted, &g.upstream, &g.branch) {
        ("uncommitted", Fact::Known(u), _, _) => Some(&u.set),
        ("staged", _, _, _) => match &g.staged {
            Fact::Known(s) => Some(s),
            Fact::Unknown(_) => None,
        },
        ("unpushed", _, Upstream::Known { set, .. }, _) => Some(set),
        ("branch", _, _, BranchVsDefault::Known { set, .. }) => Some(set),
        _ => None,
    }
}

/// The not-reviewed count of a reminder's set in the facts.
fn known_not_reviewed(f: &Facts, reminder: &str) -> Option<usize> {
    let set = set_of(f, reminder)?;
    match &set.review {
        Fact::Known(t) => Some(t.not_reviewed),
        Fact::Unknown(_) => None,
    }
}

/// The number written before `tail` ("12 files not reviewed" -> 12).
fn number_before(words: &str, tail: &str) -> Option<usize> {
    let head = &words[..words.find(tail)?];
    let head = head.trim_end_matches(" files").trim_end_matches(" file");
    let digits: String = head
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.chars().rev().collect::<String>().parse().ok()
}

fn reason() -> impl Strategy<Value = String> {
    prop::sample::select(vec!["unreadable", "line\nbreak", "esc\u{1b}[31m", "x"])
        .prop_map(str::to_string)
}

fn fact<T: std::fmt::Debug + Clone + 'static>(
    known: impl Strategy<Value = T>,
) -> impl Strategy<Value = Fact<T>> {
    prop_oneof![4 => known.prop_map(Fact::Known), 1 => reason().prop_map(Fact::Unknown)]
}

fn small() -> impl Strategy<Value = usize> {
    prop_oneof![Just(0usize), Just(1usize), 2usize..200]
}

fn file_set() -> impl Strategy<Value = FileSet> {
    (
        small(),
        fact(
            (small(), small(), small(), small(), small(), small()).prop_map(
                |(not_reviewed, unknown, left_out, not_checked, reviewed, skipped)| ReviewTally {
                    not_reviewed,
                    unknown,
                    left_out,
                    not_checked,
                    reviewed,
                    skipped,
                },
            ),
        ),
    )
        .prop_map(|(files, review)| FileSet {
            files,
            complete: !matches!(review, Fact::Unknown(_)) || files % 2 == 0,
            workspace: files % 3,
            review,
        })
}

fn git_summary() -> BoxedStrategy<GitSummary> {
    let uncommitted = fact((small(), small(), small(), file_set()).prop_map(
        |(staged, unstaged, new, set)| Uncommitted {
            staged,
            unstaged,
            new,
            set,
        },
    ));
    let upstream = prop_oneof![
        Just(Upstream::NoRemote),
        Just(Upstream::NoUpstream),
        reason().prop_map(Upstream::Unknown),
        (small(), prop::option::of(small()), reason()).prop_map(|(ahead, behind, why)| {
            Upstream::Counted {
                name: "origin/x".into(),
                ahead,
                behind,
                why,
            }
        }),
        (small(), prop::option::of(small()), file_set()).prop_map(|(ahead, behind, set)| {
            Upstream::Known {
                name: "origin/x".into(),
                ahead,
                behind,
                set,
            }
        }),
    ];
    let branch = prop_oneof![
        Just(BranchVsDefault::OnDefault),
        Just(BranchVsDefault::NoDefault),
        reason().prop_map(BranchVsDefault::Unknown),
        (small(), prop::option::of(small()), reason()).prop_map(|(ahead, behind, why)| {
            BranchVsDefault::Counted {
                default_name: "origin/main".into(),
                ahead,
                behind,
                why,
            }
        }),
        (small(), prop::option::of(small()), file_set()).prop_map(|(ahead, behind, set)| {
            BranchVsDefault::Known {
                default_name: "origin/main".into(),
                ahead,
                behind,
                set,
            }
        }),
    ];
    (uncommitted, fact(file_set()), upstream, branch)
        .prop_map(|(uncommitted, staged, upstream, branch)| GitSummary {
            uncommitted,
            staged,
            upstream,
            branch,
        })
        .boxed()
}

fn setup() -> impl Strategy<Value = SetupFact> {
    let why = prop::sample::select(vec![
        SetupStop::NeedsInput,
        SetupStop::Limit,
        SetupStop::Failed,
        SetupStop::Interrupted,
        SetupStop::NotFinished,
    ]);
    let at = prop::option::of(prop::sample::select(vec![
        SetupPhase::Info,
        SetupPhase::Coverage,
        SetupPhase::Process,
        SetupPhase::Other("x\ny".into()),
    ]));
    prop_oneof![
        1 => Just(SetupFact::NeverRan),
        3 => Just(SetupFact::Complete),
        1 => Just(SetupFact::Running),
        1 => (at, why).prop_map(|(at, why)| SetupFact::Stopped { at, why }),
        1 => reason().prop_map(SetupFact::Unknown),
    ]
}

fn interrupted() -> impl Strategy<Value = Option<Interrupted>> {
    prop_oneof![
        3 => Just(None),
        1 => Just(Some(Interrupted::Process { run_id: "r".into() })),
        1 => (prop::option::of(prop::sample::select(vec!["git-diff:HEAD~2", "files:cli", "files-from:/tmp/a\nb", "odd"])), small())
            .prop_map(|(s, files_left)| Some(Interrupted::Direct { run_id: "r".into(), source: s.map(str::to_string), files_left, list_now: (files_left % 3 != 0).then_some(files_left % 4) })),
        1 => Just(Some(Interrupted::Revalidate { run_id: "r".into() })),
        1 => Just(Some(Interrupted::Triage { run_id: "r".into() })),
    ]
}

fn project_facts() -> BoxedStrategy<ProjectFacts> {
    let runs = fact(
        (
            prop_oneof![3 => Just(0usize), 1 => 1usize..3],
            any::<bool>(),
            interrupted(),
            prop::option::of(Just("other\nhost".to_string())),
            prop::option::of(prop::option::of(Just(
                "2026-11-22T10:00:00.000Z".to_string(),
            ))),
        )
            .prop_map(
                |(running, has_full_scan, interrupted, running_elsewhere, old)| RunFacts {
                    running,
                    // Only a counted run can be on another machine.
                    running_elsewhere: running_elsewhere.filter(|_| running > 0),
                    // Only the interrupted run can be past the hour there.
                    interrupted_elsewhere: old.filter(|_| interrupted.is_some()).map(|started| {
                        Elsewhere {
                            host: "other-host".into(),
                            started,
                        }
                    }),
                    has_full_scan,
                    interrupted,
                },
            ),
    );
    let counts = fact(
        (
            small(),
            small(),
            small(),
            small(),
            prop_oneof![3 => Just(0usize), 1 => 1usize..3],
        )
            .prop_map(
                |(waiting, in_progress, analyzed, error, unknown)| FileCounts {
                    waiting,
                    in_progress,
                    analyzed,
                    error,
                    unknown,
                },
            ),
    );
    let open = fact(
        (small(), small(), small(), small()).prop_map(|(c, m, hb, b)| OpenCounts {
            critical_high: c,
            medium: m,
            high_bug: hb,
            bug: b,
        }),
    );
    (setup(), runs, counts, fact(small()), open)
        .prop_map(
            |(setup, runs, files, unchecked_serious, open)| ProjectFacts {
                setup,
                runs,
                files,
                unchecked_serious,
                open,
            },
        )
        .boxed()
}

fn facts() -> impl Strategy<Value = Facts> {
    let workspace = prop_oneof![
        1 => Just(None),
        1 => Just(Some(WorkspaceFacts { project: None })),
        6 => project_facts().prop_map(|p| Some(WorkspaceFacts { project: Some(p) })),
    ];
    let git = prop_oneof![1 => Just(None), 1 => reason().prop_map(|r| Some(Fact::Unknown(r))), 4 => git_summary().prop_map(|g| Some(Fact::Known(g)))];
    (prop::bool::weighted(0.9), workspace, any::<bool>(), git).prop_map(
        |(deepsec_found, workspace, git_trusted, git)| Facts {
            deepsec_found,
            workspace,
            git_trusted,
            git,
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]
    // Brief and plan §F: the advice never breaks a forbidden pair of the
    // oracle, for any facts.
    #[test]
    fn advice_never_breaks_the_oracle(f in facts()) {
        let a = advise(&f);
        if let Err(broken) = oracle(&f, &a) {
            return Err(TestCaseError::fail(format!("{broken}\nfacts: {f:?}\nadvice: {a:?}")));
        }
    }
}

// The oracle is not vacuous: hand-made bad advice breaks it.
#[test]
fn oracle_rejects_bad_advice() {
    let f = base();
    let good = advise(&f);
    assert_eq!(oracle(&f, &good), Ok(()));
    let mut unmarked = good.clone();
    unmarked.next = Some(Step {
        id: STEP_PROCESS_WAITING,
        words: "x".into(),
        costs_money: false,
        answer: Answer::Recipe(RECIPE_PROCESS_WAITING),
    });
    assert!(oracle(&f, &unmarked).is_err());
    let mut zero = good.clone();
    zero.reminders.push(Reminder {
        id: REMINDER_UNCOMMITTED,
        words: "x".into(),
        count: Some(0),
        costs_money: true,
        answer: Answer::Recipe(RECIPE_CHECK_UNCOMMITTED),
    });
    assert!(oracle(&f, &zero).is_err());
    let mut f2 = base();
    project(&mut f2).files = Fact::Known(files(3, 0));
    assert!(
        oracle(&f2, &good).is_err(),
        "everything checked while files wait"
    );
    let mut unknown = good.clone();
    if let Some(s) = unknown.next.as_mut() {
        s.answer = Answer::Recipe("no-such-recipe");
    }
    assert!(oracle(&f, &unknown).is_err(), "a recipe outside the table");
    // Plan D: with a counted uncommitted reminder present (so no other
    // rule objects), a step that checks the uncommitted changes is wrong.
    let mut fu = base();
    git(&mut fu).uncommitted = Fact::Known(Uncommitted {
        staged: 2,
        unstaged: 3,
        new: 1,
        set: set(6, 6, 0),
    });
    let mut uncommitted = advise(&fu);
    assert!(oracle(&fu, &uncommitted).is_ok(), "{uncommitted:?}");
    // Shaped as the step the advice gave before plan D, with the free mark
    // so the cost-mark rule passes and only the plan-D rule can object.
    uncommitted.next = Some(Step {
        id: "check-uncommitted",
        words: "Check 6 not reviewed".into(),
        costs_money: false,
        answer: Answer::Recipe(RECIPE_CHECK_UNCOMMITTED),
    });
    assert!(
        oracle(&fu, &uncommitted).is_err(),
        "uncommitted changes as the step"
    );
}

// One source of truth for recipe ids;
// every id the advice can name is a recipe of the table.
#[test]
fn every_recipe_the_advice_names_is_in_the_table() {
    for id in RECIPES {
        assert!(crate::deepsec::recipe(id).is_some(), "{id}");
    }
}

// A stopped direct run is run again by the check that makes
// the same kind of list now; a list nobody kept is lost. Labels from
// deepsec's resolveFiles (78852-78869).
#[test]
fn rerun_follows_the_source_label() {
    assert_eq!(
        rerun_of(Some("git-diff:working")),
        Rerun::Recipe(RECIPE_CHECK_UNCOMMITTED)
    );
    assert_eq!(
        rerun_of(Some("git-diff:staged")),
        Rerun::Recipe("check-staged")
    );
    assert_eq!(
        rerun_of(Some("git-diff:origin/main")),
        Rerun::Diff("origin/main".into())
    );
    assert_eq!(rerun_of(Some("files:cli")), Rerun::Lost);
    assert_eq!(rerun_of(Some("files-from:/tmp/mine.txt")), Rerun::Lost);
    assert_eq!(rerun_of(None), Rerun::Lost);
    let ours = format!(
        "files-from:/home/u/.cache/deepsec-tui/lists/{}",
        crate::deepsec::list_file_name("check-branch", 41, 1_700_000_000_000, 3)
    );
    assert_eq!(rerun_of(Some(&ours)), Rerun::Recipe(RECIPE_CHECK_BRANCH));
}

// (a) A set whose every file is left out (a symbolic
// link, over 8 MiB, a name deepsec cannot read) still shows its line with how many and that m
// lists why, as the guide says; it is a plain line, since a check would pass nothing. (b) A set
// git listed only in part (more files than its list cap) cannot be checked: the recipe refuses it,
// so the line has no paid mark and no count, gives no step, and says how to narrow it.
#[test]
fn sets_at_their_limits_get_lines_that_fit() {
    let mut f = base();
    git(&mut f).branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 2,
        behind: Some(0),
        set: FileSet {
            files: 1,
            review: Fact::Known(ReviewTally {
                left_out: 1,
                ..ReviewTally::default()
            }),
            complete: true,
            workspace: 0,
        },
    };
    let a = advise(&f);
    let line = a
        .reminders
        .iter()
        .find(|r| r.id == REMINDER_BRANCH)
        .expect("a line for a set whose files are all left out");
    assert!(line.words.contains("1 left out"), "{line:?}");
    assert_eq!((line.count, line.costs_money), (None, false), "{line:?}");
    git(&mut f).branch = BranchVsDefault::Known {
        default_name: "origin/main".into(),
        ahead: 2,
        behind: Some(0),
        set: FileSet {
            files: 6000,
            review: Fact::Unknown("more than 5000 files; too many to check".into()),
            complete: false,
            workspace: 0,
        },
    };
    let a = advise(&f);
    let line = a
        .reminders
        .iter()
        .find(|r| r.id == REMINDER_BRANCH)
        .expect("a line for a set git listed in part");
    assert_eq!((line.count, line.costs_money), (None, false), "{line:?}");
    assert!(line.words.contains("narrow"), "{line:?}");
    let s = a.next.unwrap();
    assert!(!s.costs_money, "{s:?}");
    assert_ne!(s.id, STEP_CHECK_BRANCH, "{s:?}");
}

// Advice side: a reading that failed for one fact does not hide another
// fact that was read. When the unstaged or new files cannot be listed but the staged ones can, the
// staged files get their own counted line and check; no-remote and no-upstream are said as they are.
#[test]
fn a_failed_reading_does_not_hide_the_staged_files() {
    let mut f = base();
    git(&mut f).uncommitted = Fact::Unknown("git status failed".into());
    git(&mut f).staged = Fact::Known(set(3, 3, 0));
    let a = advise(&f);
    let staged = a
        .reminders
        .iter()
        .find(|r| r.id == REMINDER_STAGED)
        .expect("a line for the staged files");
    assert_eq!(staged.count, Some(3), "{staged:?}");
    assert_eq!(staged.answer, Answer::Recipe(RECIPE_CHECK_STAGED));
    assert!(
        a.reminders
            .iter()
            .any(|r| r.id == REMINDER_UNCOMMITTED_UNKNOWN && r.words.contains("git status failed")),
        "{a:?}"
    );
    // Plan D: the staged files stay a reminder, never the paid step.
    assert_eq!(a.next.unwrap().id, STEP_NOTHING_TO_CHECK);
    // With the uncommitted set known, the staged files are part of it: one line.
    let mut f = base();
    git(&mut f).staged = Fact::Known(set(3, 3, 0));
    assert!(!advise(&f).reminders.iter().any(|r| r.id == REMINDER_STAGED));
    // No remote and no upstream are the facts, each with its own line.
    for (up, id) in [
        (Upstream::NoRemote, REMINDER_NO_REMOTE),
        (Upstream::NoUpstream, REMINDER_NO_UPSTREAM),
    ] {
        let mut f = base();
        git(&mut f).uncommitted = Fact::Unknown("x".into());
        git(&mut f).upstream = up;
        let a = advise(&f);
        assert!(a.reminders.iter().any(|r| r.id == id), "{a:?}");
    }
}

proptest! {
    // D5 (final gate): the parts of a reminder's breakdown add up to the
    // files its headline counts, whatever the mix (to check, may have
    // changed, left out, not checked, reviewed already, skipped by
    // deepsec's ignore rules).
    #[test]
    fn a_reminder_breakdown_adds_up_to_its_headline(
        parts in (0usize..30, 0usize..30, 0usize..30, 0usize..30, 0usize..30, 0usize..30)
    ) {
        let (not_reviewed, unknown, left_out, not_checked, reviewed, skipped) = parts;
        let files = not_reviewed + unknown + left_out + not_checked + reviewed + skipped;
        let mut f = base();
        git(&mut f).branch = BranchVsDefault::Known {
            default_name: "origin/main".into(),
            ahead: 1,
            behind: Some(0),
            set: FileSet {
                files,
                review: Fact::Known(ReviewTally {
                    not_reviewed,
                    unknown,
                    left_out,
                    not_checked,
                    reviewed,
                    skipped,
                }),
                complete: true,
                workspace: 0,
            },
        };
        let a = advise(&f);
        if let Some(r) = a.reminders.iter().find(|r| r.id == REMINDER_BRANCH) {
            let (_, tail) = r.words.split_once(": ").expect("a breakdown");
            let sum: usize = tail
                .split(", ")
                .filter_map(|p| p.split(' ').next()?.parse::<usize>().ok())
                .sum();
            prop_assert_eq!(sum, files, "{}", r.words);
        } else {
            // Not shown only when nothing is to check or left out.
            prop_assert_eq!(not_reviewed + unknown + left_out + not_checked, 0);
        }
    }
}

// D3 and D4 (final gate): on a split index every line that gives the
// reason is whole (not cut) within the 3 rows of the context line at 80
// columns (78 cells), names the git setting and says git hints list the
// files again once it is off.
#[test]
fn split_index_lines_are_whole_and_say_how_to_get_the_files_back() {
    let why = crate::gitfacts::NotAvailable::SplitIndex.to_string();
    assert!(why.contains("core.splitIndex"), "{why}");
    assert!(why.contains("with it off, git hints list them"), "{why}");
    let mut f = base();
    let g = git(&mut f);
    g.uncommitted = Fact::Unknown(why.clone());
    g.upstream = Upstream::Counted {
        name: "origin/feature/login-form".into(),
        ahead: 120,
        behind: Some(340),
        why: why.clone(),
    };
    g.branch = BranchVsDefault::Counted {
        default_name: "origin/main".into(),
        ahead: 120,
        behind: Some(340),
        why: why.clone(),
    };
    let a = advise(&f);
    let lines: Vec<&str> = a
        .reminders
        .iter()
        .map(|r| r.words.as_str())
        .filter(|w| w.contains("core.splitIndex"))
        .collect();
    assert_eq!(lines.len(), 3, "{:?}", a.reminders);
    for w in lines {
        assert!(w.contains(&why), "cut: {w}");
        let rows = crate::ui::text::wrap(w, 78, 0);
        assert!(rows.len() <= 3, "{} rows: {w}", rows.len());
    }
}
