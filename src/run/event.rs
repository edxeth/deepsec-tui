//! Events produced by a monitored run.

/// One event from a monitored child, in the order it happened.
///
/// For every output line the stream holds one [`RunEvent::Line`], followed by
/// one [`RunEvent::Progress`] when the line matched a known deepsec form.
/// [`RunEvent::Exit`] is always the last event; the receiver disconnects
/// after it.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEvent {
    Line(OutputLine),
    Progress(Progress),
    /// The copy of the child's stdout (`RunPlan::stdout_copy`) ended before
    /// all of it was copied (review F5). At most one per run, before Exit.
    /// A copy that completed sends nothing.
    CopyEnded(CopyEnd),
    Exit(ExitOutcome),
}

/// Why the copy of a monitored child's stdout stopped early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyEnd {
    /// The reader of the copy went away (a broken pipe, as in
    /// `deepsec-tui | head`): copying stopped there, as a pipeline expects;
    /// the child ran on and its output is still in the log.
    ReaderClosed,
    /// Writing the copy failed (for example a full disk); the copy is
    /// incomplete. The text is the error of the failed write.
    Failed(String),
    /// The run was reported as ended while bytes were still being copied
    /// (a slow reader, or a process of the run still writing): the copy may
    /// be incomplete.
    Unfinished,
}

impl CopyEnd {
    /// True when the copy is known or may be incomplete for a reason other
    /// than its reader leaving: the app must not exit 0 after such a run.
    pub fn incomplete(&self) -> bool {
        !matches!(self, CopyEnd::ReaderClosed)
    }
}

/// A line of stdout or stderr output (the two pipes interleaved in the
/// order their lines arrived).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine {
    /// The line as written, ANSI codes kept, without the trailing newline.
    /// Invalid UTF-8 is replaced with U+FFFD.
    pub raw: String,
    /// The line with ANSI codes and control characters removed.
    pub text: String,
}

/// Which deepsec command printed a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunCommand {
    Process,
    /// `process` with `--diff`, `--files`, `--files-from`, `--diff-staged`
    /// or `--diff-working`: exits 1 when it finds anything.
    ProcessDirect,
    Revalidate,
}

/// Per-batch counts on a batch-complete line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchCounts {
    /// process: analyses returned and findings newly added in this batch.
    Process { analyses: u32, findings: u32 },
    /// revalidate: verdict reconciliation for this batch.
    Revalidate {
        requested: u32,
        returned: u32,
        matched: u32,
        persisted: u32,
        unresolved: u32,
    },
}

/// What kind of retry a notice announces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryKind {
    /// `Retrying ... after transient error (attempt a/b): msg`. deepsec treats
    /// 5xx, 429, timeouts, overload and rate limits as transient.
    TransientError,
    /// `Pi retry a/b: msg` (Pi SDK's own retry).
    PiRetry,
    /// `Codex returned empty completion ... (attempt a/b)`.
    EmptyCompletion,
    /// revalidate: `Batch i/N: U unresolved after repair — retrying per file`.
    PerFile,
}

/// Plain-word summary labels printed after `Processing complete. Run: <id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryLabel {
    Analyses,
    Findings,
    ErroredBatches,
}

/// A parsed deepsec progress line. See `parse.rs` for the source line of each
/// form.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// Header line: `Processing project X`, `Direct process project X`,
    /// `Revalidating findings for project X`.
    RunStarted {
        command: RunCommand,
        project: String,
    },
    /// `  Resuming run: <id>` (only with `--run-id`). The only early run id.
    ResumingRun { run_id: String },
    /// Batch start. `findings` is set for revalidate batches only.
    BatchStarted {
        index: u32,
        total: u32,
        files: u32,
        findings: Option<u32>,
        in_flight: u32,
    },
    /// Batch end with counts. `index` and `done` are 1-based.
    BatchFinished {
        index: u32,
        total: u32,
        counts: BatchCounts,
        in_flight: u32,
        done: u32,
    },
    /// Batch failure. `in_flight`/`done` are `None` when the error message
    /// spans several lines and the counts are on a later line.
    BatchFailed {
        index: u32,
        total: u32,
        error: String,
        in_flight: Option<u32>,
        done: Option<u32>,
    },
    /// The agent finished one batch: `Investigation complete (...)` or
    /// `Revalidation complete (...)`. `cost_usd` is this batch's cost when
    /// the agent reports one; [`super::RunStats`] sums it into cost so far.
    AgentFinished {
        seconds: f64,
        cost_usd: Option<f64>,
        tokens: Option<u64>,
        verdicts: Option<u32>,
        refusal: bool,
    },
    /// An agent or SDK error line (`Agent SDK error: ...`, `Pi SDK error: ...`).
    AgentError { message: String },
    /// A retry notice. `rate_limit` is a text heuristic: the message names
    /// 429 or a rate limit.
    Retry {
        kind: RetryKind,
        attempt: Option<u32>,
        max_attempts: Option<u32>,
        message: String,
        rate_limit: bool,
    },
    /// Quota or credits exhausted; the run stops and exits 1.
    QuotaExhausted { source: String },
    /// `Processing complete: A analyses, F findings[, B batch(es) failed]`.
    ProcessTotals {
        analyses: u32,
        findings: u32,
        failed_batches: u32,
    },
    /// `Revalidation complete: X/Y findings — TP: a, FP: b, ...`.
    RevalidateTotals {
        revalidated: u32,
        requested: u32,
        true_positives: u32,
        false_positives: u32,
        fixed: u32,
        uncertain: u32,
        duplicates: u32,
    },
    /// Final summary: `Processing complete. Run: <id>` or
    /// `Revalidation complete. Run: <id>`.
    RunFinished { command: RunCommand, run_id: String },
    /// A count line of the final process summary.
    SummaryCount { label: SummaryLabel, value: u32 },
    /// The run had nothing to do (`No files to process`, `Nothing to claim
    /// ...`, `Run <id> already completed`, `No files matched ...`).
    NothingToDo { reason: String },
    /// Direct mode result: `N new finding(s) — exiting 1` or `No findings.`
    /// (`new_findings` = 0).
    DirectResult { new_findings: u32 },
    /// `N batch(es) errored — exiting 1 ...`.
    BatchesErrored { count: u32 },
    /// A fatal CLI error line (`error: ...` from commander).
    Fatal { message: String },
    /// Direct mode's `Files: N`: how many files the check reads.
    DirectFiles { files: u32 },
    /// The Pi agent began turn `turn` of a batch: `Pi turn N (label)`.
    AgentTurn { turn: u32 },
    /// The agent called a tool: `tool: <name>: <argument>`.
    ToolCall,
}

/// How a child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitOutcome {
    /// Exit code when the child exited normally.
    pub code: Option<i32>,
    /// Signal number when a signal killed the child (Unix).
    pub signal: Option<i32>,
}

impl ExitOutcome {
    /// Shell-style status: the exit code, or 128 + signal. Never 0 for a
    /// signal death.
    pub fn status_code(&self) -> i32 {
        match (self.code, self.signal) {
            (Some(code), _) => code,
            (None, Some(sig)) => 128 + sig,
            // Neither code nor signal: cannot happen on Unix; report failure.
            (None, None) => 1,
        }
    }

    /// True only for exit code 0.
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// The meaning of the status in deepsec terms for every command but
    /// init and setup: exit 2 and 3 are plain failures there
    /// ([`ExitMeaning::Other`]). Use [`ExitOutcome::setup_meaning`] for
    /// init and setup.
    pub fn meaning(&self) -> ExitMeaning {
        match self.setup_meaning() {
            ExitMeaning::NeedsInput => ExitMeaning::Other(2),
            ExitMeaning::LimitReached => ExitMeaning::Other(3),
            other => other,
        }
    }

    /// The meaning for init and setup, whose fatal errors exit through
    /// setupErrorExitCode (cli.mjs 74603): 2 needs input, 3 limit reached.
    pub fn setup_meaning(&self) -> ExitMeaning {
        if let Some(sig) = self.signal {
            return match sig {
                libc::SIGINT => ExitMeaning::Interrupted,
                libc::SIGTERM => ExitMeaning::Terminated,
                other => ExitMeaning::KilledBySignal(other),
            };
        }
        match self.status_code() {
            0 => ExitMeaning::Done,
            1 => ExitMeaning::FindingsOrFailure,
            2 => ExitMeaning::NeedsInput,
            3 => ExitMeaning::LimitReached,
            // deepsec's shutdown handler exits with these codes after SIGINT
            // / SIGTERM (cli.mjs 48146: process.exit(signal === "SIGINT" ? 130 : 143)).
            130 => ExitMeaning::Interrupted,
            143 => ExitMeaning::Terminated,
            other => ExitMeaning::Other(other),
        }
    }
}

/// Exit status in plain words. Codes from cli.mjs: printFatal (86064) exits
/// with setupErrorExitCode (74603: needs_input -> 2, limit -> 3, else 1);
/// only init and setup throw a SetupProtocolError of those kinds (78042,
/// 85532, runSetupWorkflow 76875 / 77263 / 77332, ensureVercelLink 75235),
/// so for every other command a fatal error is 1. The other exits of
/// those commands are all 1 (process / revalidate: quota 79234 / 79344 /
/// 79682, errored batches 79247 / 79351, unresolved verdicts 79698, direct
/// mode findings 79369; sandbox 84889 / 84994; no workspace 77853), and the
/// shutdown handlers exit 130 / 143 (48147, 82847, 82868).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitMeaning {
    /// 0: finished. For standard `process` this includes runs with findings.
    Done,
    /// 1: failure, or findings in direct mode (`--diff`, `--files`, ...).
    FindingsOrFailure,
    /// 2 from init or setup: needs input (for example a model choice).
    NeedsInput,
    /// 3 from init or setup: stopped at `--max-cost-usd` or `--max-duration`.
    LimitReached,
    /// SIGINT, or exit 130.
    Interrupted,
    /// SIGTERM, or exit 143.
    Terminated,
    /// Another signal.
    KilledBySignal(i32),
    /// Another exit code.
    Other(i32),
}

#[cfg(test)]
mod tests {
    use super::*;

    // Requirement (F7): a signal death is never success and maps to 128 + signal.
    #[test]
    fn signal_death_is_128_plus_signal_and_not_success() {
        let out = ExitOutcome {
            code: None,
            signal: Some(libc::SIGTERM),
        };
        assert_eq!(out.status_code(), 128 + libc::SIGTERM);
        assert!(!out.success());
        assert_eq!(out.meaning(), ExitMeaning::Terminated);
    }

    // Requirement: deepsec exit codes 0, 1 and 130 have their documented
    // meaning; 2 and 3 mean needs input and limit reached only for init and
    // setup (validation D5).
    #[test]
    fn exit_codes_have_deepsec_meanings() {
        let out = |c| ExitOutcome {
            code: Some(c),
            signal: None,
        };
        let m = |c| out(c).meaning();
        assert_eq!(m(0), ExitMeaning::Done);
        assert_eq!(m(1), ExitMeaning::FindingsOrFailure);
        assert_eq!(m(2), ExitMeaning::Other(2));
        assert_eq!(m(3), ExitMeaning::Other(3));
        assert_eq!(m(130), ExitMeaning::Interrupted);
        assert_eq!(m(7), ExitMeaning::Other(7));
        let s = |c| out(c).setup_meaning();
        assert_eq!(s(0), ExitMeaning::Done);
        assert_eq!(s(2), ExitMeaning::NeedsInput);
        assert_eq!(s(3), ExitMeaning::LimitReached);
        assert_eq!(s(143), ExitMeaning::Terminated);
    }
}
