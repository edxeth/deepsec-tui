//! Run state without drawing: the bounded log, the facts read from the
//! output lines and from disk, how a run ended, and the sentences the
//! summary shows (DESIGN.md §8.7, §8.11, §9 "Run end states").

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use crate::deepsec::CommandId;
use crate::run::disk::{DiskEvent, DiskProgress, RunRecordStats};
use crate::run::{CopyEnd, ExitOutcome, Progress, RunEvent, RunStats};
use crate::ui::clean::{CleanText, clean_line};
use crate::workspace::Severity;

/// The log keeps this many lines (DESIGN.md §8.7: the last 5,000).
pub const LOG_LINES: usize = 5000;

/// No output for this long while running shows the quiet sentence.
pub const QUIET_AFTER: Duration = Duration::from_secs(60);

/// The mark in column 0 of a log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gutter {
    None,
    /// The command line, first log line.
    Cmd,
    Ok,
    Err,
    Warn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub gutter: Gutter,
    pub text: CleanText,
    /// Agent "Turn" and thinking lines are decoration (DIM).
    pub dim: bool,
}

impl LogLine {
    /// A line of deepsec output, already stripped of ANSI codes by the run
    /// engine. deepsec's own leading status glyph moves to the gutter, then
    /// the text is cleaned (DESIGN.md §6 Clean text).
    pub fn from_output(text: &str, ascii: bool) -> LogLine {
        let (gutter, rest) = take_status_glyph(text);
        let text = clean_line(&rest, ascii);
        let t = text.trim_start();
        let dim = t.starts_with("Turn ") || t.to_ascii_lowercase().starts_with("thinking");
        LogLine { gutter, text, dim }
    }

    pub fn command(command_line: &str, ascii: bool) -> LogLine {
        LogLine {
            gutter: Gutter::Cmd,
            text: clean_line(command_line, ascii),
            dim: false,
        }
    }
}

/// deepsec's leading status glyphs (✔ ✘ ✖ ⚠ ℹ) become the gutter mark.
fn take_status_glyph(text: &str) -> (Gutter, String) {
    let trimmed = text.trim_start();
    let indent = &text[..text.len() - trimmed.len()];
    let mut chars = trimmed.chars();
    let gutter = match chars.next() {
        Some('✔') => Gutter::Ok,
        Some('✘' | '✖') => Gutter::Err,
        Some('⚠') => Gutter::Warn,
        Some('ℹ') => Gutter::None,
        _ => {
            let g = if trimmed.starts_with("Scan complete") {
                Gutter::Ok
            } else if trimmed.starts_with("error:") || trimmed.starts_with("Error:") {
                Gutter::Err
            } else {
                Gutter::None
            };
            return (g, text.to_string());
        }
    };
    let rest = chars.as_str().trim_start_matches('\u{FE0F}');
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    (gutter, format!("{indent}{rest}"))
}

/// A ring of the newest LOG_LINES lines. Lines are numbered from the start
/// of the run (seq), so a scroll position survives dropped lines.
#[derive(Debug)]
pub struct Log {
    lines: VecDeque<LogLine>,
    dropped: u64,
    cap: usize,
}

impl Log {
    pub fn new(cap: usize) -> Log {
        Log {
            lines: VecDeque::new(),
            dropped: 0,
            cap: cap.max(1),
        }
    }

    pub fn push(&mut self, line: LogLine) {
        if self.lines.len() == self.cap {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(line);
    }

    pub fn first_seq(&self) -> u64 {
        self.dropped
    }

    /// One past the newest line.
    pub fn end_seq(&self) -> u64 {
        self.dropped + self.lines.len() as u64
    }

    pub fn get(&self, seq: u64) -> Option<&LogLine> {
        let i = seq.checked_sub(self.dropped)?;
        self.lines.get(usize::try_from(i).ok()?)
    }

    pub fn last_mut(&mut self) -> Option<&mut LogLine> {
        self.lines.back_mut()
    }
}

/// What the output and the disk records told so far.
#[derive(Debug)]
pub struct Facts {
    pub stats: RunStats,
    /// Batches in flight, from the latest batch line.
    pub in_flight: Option<u32>,
    pub quota: Option<String>,
    pub direct_findings: Option<u32>,
    /// Direct mode: the files the check reads (`Files: N`).
    pub direct_files: Option<u32>,
    /// The agent's work in the batch going on: (newest turn, tool calls),
    /// from the `Pi turn` and `tool:` lines since the last batch line.
    pub agent: Option<(u32, u32)>,
    pub batches_errored: Option<u32>,
    pub nothing: Option<String>,
    /// revalidate totals: revalidated, requested, TP, FP, fixed, uncertain, duplicates.
    pub revalidate: Option<[u32; 7]>,
    /// The newest line marked as an error, cleaned.
    pub last_error: Option<CleanText>,
    /// scan: (files with candidates, total matches).
    pub scan: Option<(u64, u64)>,
    pub disk: Option<DiskProgress>,
    /// The agents' costs from the output as of the newest batch line: an
    /// agent's cost line comes before its batch line, which counts the
    /// batch's findings, so a cost is shown only with its findings.
    pub batch_cost: Option<f64>,
    pub disk_run_id: Option<String>,
    pub run_record: Option<RunRecordStats>,
    /// How the copy of deepsec's stdout to the app's stdout stopped early
    /// (review F5); None when there was no copy or it completed.
    pub copy: Option<CopyEnd>,
}

impl Facts {
    pub fn new(started: Instant) -> Facts {
        Facts {
            stats: RunStats::new(started),
            in_flight: None,
            quota: None,
            direct_findings: None,
            direct_files: None,
            agent: None,
            batches_errored: None,
            nothing: None,
            revalidate: None,
            last_error: None,
            scan: None,
            disk: None,
            batch_cost: None,
            disk_run_id: None,
            run_record: None,
            copy: None,
        }
    }

    pub fn apply(&mut self, ev: &RunEvent, now: Instant, ascii: bool) {
        self.stats.apply(ev, now);
        if let RunEvent::Progress(Progress::BatchFinished { .. } | Progress::BatchFailed { .. }) =
            ev
        {
            self.batch_cost = self.stats.cost_usd;
        }
        match ev {
            RunEvent::Line(l) => {
                if let Some(s) = scan_summary(&l.text) {
                    self.scan = Some(s);
                }
            }
            RunEvent::Progress(p) => self.apply_progress(p, ascii),
            RunEvent::CopyEnded(c) => self.copy = Some(c.clone()),
            RunEvent::Exit(_) => {}
        }
    }

    fn apply_progress(&mut self, p: &Progress, ascii: bool) {
        if matches!(
            p,
            Progress::BatchStarted { .. }
                | Progress::BatchFinished { .. }
                | Progress::BatchFailed { .. }
                | Progress::AgentFinished { .. }
        ) {
            self.agent = None;
        }
        match p {
            Progress::BatchStarted { in_flight, .. }
            | Progress::BatchFinished { in_flight, .. } => self.in_flight = Some(*in_flight),
            Progress::BatchFailed {
                in_flight: Some(n), ..
            } => self.in_flight = Some(*n),
            Progress::DirectFiles { files } => self.direct_files = Some(*files),
            Progress::AgentTurn { turn } => {
                let tools = self.agent.map_or(0, |a| a.1);
                self.agent = Some((*turn, tools));
            }
            Progress::ToolCall => {
                let (turn, tools) = self.agent.unwrap_or((0, 0));
                self.agent = Some((turn, tools.saturating_add(1)));
            }
            Progress::QuotaExhausted { source } => {
                self.quota = Some(clean_line(source, ascii).into_string());
            }
            Progress::DirectResult { new_findings } => self.direct_findings = Some(*new_findings),
            Progress::BatchesErrored { count } => self.batches_errored = Some(*count),
            Progress::NothingToDo { reason } => {
                self.nothing = Some(clean_line(reason, ascii).into_string());
            }
            Progress::RevalidateTotals {
                revalidated,
                requested,
                true_positives,
                false_positives,
                fixed,
                uncertain,
                duplicates,
            } => {
                self.revalidate = Some([
                    *revalidated,
                    *requested,
                    *true_positives,
                    *false_positives,
                    *fixed,
                    *uncertain,
                    *duplicates,
                ]);
            }
            _ => {}
        }
    }

    pub fn apply_disk(&mut self, ev: DiskEvent) {
        match ev {
            DiskEvent::RunFound { run_id, .. } => self.disk_run_id = Some(run_id),
            DiskEvent::Progress(p) => self.disk = Some(p),
            DiskEvent::Finding(_) => {}
            DiskEvent::RunMarked { stats, .. } => self.run_record = Some(stats),
        }
    }

    /// New findings of this run: the larger of the output count and the
    /// file records (either can lag the other).
    pub fn new_findings(&self) -> u32 {
        let disk = self.disk.as_ref().map_or(0, DiskProgress::findings);
        self.stats
            .findings
            .max(disk)
            .max(self.direct_findings.unwrap_or(0))
    }

    /// The new findings the output counted that the file records, the
    /// source of the severities, do not hold yet (a batch line comes before
    /// its records are read): Some(total) while the records lag.
    pub fn findings_updating(&self) -> Option<u32> {
        let disk = self.disk.as_ref()?.findings();
        let n = self.new_findings();
        (n > disk).then_some(n)
    }

    /// The agents' costs from the output that can be shown: those of the
    /// batches whose batch line came (see batch_cost); all of them for a
    /// command without batch lines.
    fn output_cost(&self) -> Option<f64> {
        if self.stats.batches_total.is_some() {
            self.batch_cost
        } else {
            self.stats.cost_usd
        }
    }

    /// Findings by severity, from the file records; None before the run
    /// record was found.
    pub fn by_severity(&self) -> Option<BTreeMap<u8, (Severity, u32)>> {
        let disk = self.disk.as_ref()?;
        let mut out: BTreeMap<u8, (Severity, u32)> = BTreeMap::new();
        for (raw, n) in &disk.findings_by_severity {
            let sev = Severity::parse(raw);
            let e = out.entry(sev.rank()).or_insert((sev, 0));
            e.1 += n;
        }
        Some(out)
    }

    pub fn cost(&self) -> Cost {
        if let Some(d) = &self.disk {
            if let Some(usd) = d.cost_usd {
                return Cost::Known {
                    usd,
                    partial: d.entries_without_cost > 0,
                };
            }
            if d.entries_without_cost > 0 {
                return Cost::Unknown;
            }
        }
        if let Some(usd) = self.output_cost() {
            return Cost::Known {
                usd,
                partial: false,
            };
        }
        // A total of 0 in the run record is not proof of a free run; it is
        // drawn as no cost reported (ui::money), as a zero sum of the file
        // records is.
        match self.run_record.as_ref().and_then(|r| r.total_cost_usd) {
            Some(usd) if usd >= 0.0 => Cost::Known {
                usd,
                partial: false,
            },
            _ => Cost::Unknown,
        }
    }

    /// The run id, for display. An id read
    /// from deepsec's output counts only when it is a valid run id (a file
    /// name in runs/, workspace::is_valid_run_id); the disk watcher checks
    /// its own.
    pub fn run_id(&self) -> Option<&str> {
        self.stats
            .run_id
            .as_deref()
            .filter(|id| crate::workspace::is_valid_run_id(id))
            .or(self.disk_run_id.as_deref())
    }
}

#[cfg(test)]
mod run_id_tests {
    use super::*;

    // Process-control seam: a run id parsed from deepsec's output is shown
    // only when it is a valid run id.
    #[test]
    fn output_run_id_is_validated() {
        let mut f = Facts::new(Instant::now());
        f.stats.run_id = Some("../../outside".into());
        assert_eq!(f.run_id(), None);
        f.disk_run_id = Some("20261124131502-0123456789abcdef".into());
        assert_eq!(f.run_id(), Some("20261124131502-0123456789abcdef"));
        f.stats.run_id = Some("20261125000000-fedcba9876543210".into());
        assert_eq!(f.run_id(), Some("20261125000000-fedcba9876543210"));
    }
}

/// Cost of the run so far. Unknown is never drawn as $0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cost {
    Unknown,
    /// partial: some analyses reported no cost, so the real total is higher.
    Known {
        usd: f64,
        partial: bool,
    },
}

/// `Scan complete in Xs — F file(s) with candidates, M total matches`
/// (cli.mjs 85368).
pub fn scan_summary(text: &str) -> Option<(u64, u64)> {
    let t = text.trim_start();
    if !t.starts_with("Scan complete") {
        return None;
    }
    let files = number_before(t, " file(s) with candidates")?;
    let matches = number_before(t, " total matches")?;
    Some((files, matches))
}

fn number_before(text: &str, suffix: &str) -> Option<u64> {
    let head = &text[..text.find(suffix)?];
    let digits: String = head
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

/// Whether the user asked the child to stop (DESIGN.md §5 "Stopping a
/// run"): SIGINT to the group, SIGKILL after the grace when it still runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReq {
    None,
    Requested,
}

/// How a run ended (DESIGN.md §8.7 "Mapping from exit", §9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Done,
    Nothing(String),
    Findings(u32),
    Stopped,
    Credits(String),
    NeedsInput,
    Limit,
    Failed { code: i32 },
    Signal(i32),
}

/// command decides what exit 2 and 3 mean: needs input and limit reached
/// for init and setup only (cli.mjs setupErrorExitCode), a failure for the
/// rest (see crate::run::ExitMeaning for the exits of each command).
pub fn classify(command: CommandId, exit: ExitOutcome, stop: StopReq, f: &Facts) -> End {
    let setup_protocol = matches!(command, CommandId::Init | CommandId::Setup);
    // A run that still ended with exit 0 after the request finished: it is
    // done, and its end is classified as any other.
    if stop != StopReq::None && !exit.success() {
        return End::Stopped;
    }
    if let Some(src) = &f.quota {
        return End::Credits(src.clone());
    }
    if let Some(sig) = exit.signal {
        return End::Signal(sig);
    }
    match exit.code {
        Some(0) => {
            let n = f.new_findings();
            if n > 0 {
                End::Findings(n)
            } else if let Some(r) = &f.nothing {
                End::Nothing(r.clone())
            } else {
                End::Done
            }
        }
        // Direct mode exits 1 on findings; "batch(es) errored" also exits 1.
        Some(1) => match (f.batches_errored, f.direct_findings) {
            (None, Some(n)) if n > 0 => End::Findings(n.max(f.new_findings())),
            _ => End::Failed { code: 1 },
        },
        Some(2) if setup_protocol => End::NeedsInput,
        Some(3) if setup_protocol => End::Limit,
        // deepsec's shutdown handler after a SIGINT / SIGTERM nobody here sent.
        Some(130) => End::Signal(libc::SIGINT),
        Some(143) => End::Signal(libc::SIGTERM),
        Some(code) => End::Failed { code },
        None => End::Failed { code: 1 },
    }
}

/// The log line for a copy of deepsec's stdout that stopped early.
pub fn copy_line(end: &CopyEnd, ascii: bool) -> LogLine {
    let (gutter, text) = match end {
        CopyEnd::ReaderClosed => (
            Gutter::Warn,
            "The reader of stdout closed early; copying stopped there. deepsec runs on."
                .to_string(),
        ),
        CopyEnd::Failed(e) => (
            Gutter::Err,
            format!("Could not copy deepsec's stdout to the app's stdout: {e}"),
        ),
        CopyEnd::Unfinished => (
            Gutter::Err,
            "The run ended while its stdout was still being copied; the copy may be incomplete."
                .to_string(),
        ),
    };
    LogLine {
        gutter,
        text: clean_line(&text, ascii),
        dim: false,
    }
}

/// The exit code of deepsec-tui after a run that exited with `code`: an
/// incomplete copy of deepsec's stdout (review F5) turns a success into 74
/// (EX_IOERR of sysexits.h); a failure keeps deepsec's own code.
pub fn quit_code_after(code: i32, copy: Option<&CopyEnd>) -> i32 {
    match copy {
        Some(c) if c.incomplete() && code == 0 => EXIT_COPY_INCOMPLETE,
        _ => code,
    }
}

/// See quit_code_after.
pub const EXIT_COPY_INCOMPLETE: i32 = 74;

pub fn signal_name(sig: i32) -> String {
    let name = match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        _ => return format!("signal {sig}"),
    };
    name.to_string()
}

/// `12m 04s`.
pub fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}m {:02}s", s / 60, s % 60)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn plural(n: u32, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// What r opens after a run that stopped or failed (the offer Past runs
/// makes for the same kind of run, runs::stopped_offer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Again {
    /// The same settings, on the review screen.
    Same,
    /// A new run through a re-run recipe (a full process, revalidate or
    /// triage run): it takes what the stopped run left (a new process takes
    /// the pending and error files, cli.mjs 72750-72757, and after a quota
    /// stop the files in flight are pending again, 73010-73018; revalidate
    /// and triage skip what was checked or sorted, 73127 and 72410).
    Rest,
    /// A re-check with `--force`: its re-run keeps the setting and checks
    /// its findings again, also those the stopped run checked (73127).
    All,
    /// `process --reinvestigate N`: its re-run is the same pass, which
    /// skips the files done in it (72737-72746) and takes back the ones the
    /// stopped run held (force mode, 72803).
    Pass(u64),
    /// `process --reinvestigate` without a number: its re-run reads every
    /// file again (72747-72748), also those the stopped run finished.
    Every,
    /// A change check: the matching check, by how its list comes back.
    Check(CheckAgain),
}

/// How a stopped change check gets its list for the new check
/// ([crate::advice::Rerun]); the cost differs (review round 2 F13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckAgain {
    /// The recipe makes the list again now, without the files reviewed in
    /// their current version: the files the stopped run finished have a
    /// review newer than the direct-mode scan (scanFiles, cli.mjs 66816,
    /// then the history entry 72921-72940), so they are left out.
    Remade,
    /// `--diff <ref>`: deepsec lists the changed files again itself and
    /// claims every one again, also those the stopped run finished
    /// (72722-72736, inForceMode 72803 and 72817).
    Diff,
    /// Nothing says which files they were: chosen again in the settings.
    Lost,
}

impl CheckAgain {
    pub fn of(r: &crate::advice::Rerun) -> CheckAgain {
        match r {
            crate::advice::Rerun::Recipe(_) => CheckAgain::Remade,
            crate::advice::Rerun::Diff(_) => CheckAgain::Diff,
            crate::advice::Rerun::Lost => CheckAgain::Lost,
        }
    }
}

impl Again {
    /// The sentence about the finished batches and what running it again
    /// does; empty for Same.
    pub fn kept(self) -> String {
        match self {
            Again::Pass(n) => format!(
                "Finished batches are kept; running it again continues the same pass ({n}) with what is left in it."
            ),
            Again::Every => "Finished batches are kept, but running it again with the same settings reads every file again, also those it finished.".to_string(),
            other => other.fixed_kept().to_string(),
        }
    }

    fn fixed_kept(self) -> &'static str {
        match self {
            Again::Same | Again::Pass(_) | Again::Every => "",
            Again::Rest => {
                "Finished batches are kept; running it again continues with what is left."
            }
            Again::All => {
                "Finished batches are kept; running it again with the same settings checks its findings again, also those it finished."
            }
            Again::Check(CheckAgain::Remade) => {
                "Finished batches are kept; running the check again makes its list again and leaves out the files already reviewed."
            }
            Again::Check(CheckAgain::Diff) => {
                "Finished batches are kept, but running the check again reads all its files again: deepsec lists them against the same ref and claims every one."
            }
            Again::Check(CheckAgain::Lost) => {
                "Finished batches are kept; deepsec kept no list of its files, so running it again means you choose the files again."
            }
        }
    }

    /// What is kept and what r opens, for the end state.
    fn r_does(self) -> String {
        match self {
            Again::Pass(n) => format!(
                "Finished batches are kept; r opens a new run of the same pass ({n}), which continues with what is left in it."
            ),
            Again::Every => "Finished batches are kept, but a new run with the same settings reads every file again, also those it finished; r opens it.".to_string(),
            other => other.fixed_r_does().to_string(),
        }
    }

    fn fixed_r_does(self) -> &'static str {
        match self {
            Again::Same | Again::Pass(_) | Again::Every => "r runs it again.",
            Again::Rest => {
                "Finished batches are kept; r opens a new run that continues with what is left."
            }
            Again::All => {
                "Finished batches are kept; r opens a new run with the same settings, which checks its findings again, also those it finished."
            }
            Again::Check(CheckAgain::Remade) => {
                "Finished batches are kept; r opens a new check that makes its list again and leaves out the files already reviewed."
            }
            Again::Check(CheckAgain::Diff) => {
                "Finished batches are kept, but a new check reads all its files again; r opens it."
            }
            Again::Check(CheckAgain::Lost) => {
                "Finished batches are kept; deepsec kept no list of its files, so r opens the settings to choose the files again."
            }
        }
    }
}

/// What the sentences need to know besides the facts.
pub struct SentenceCtx<'a> {
    pub command: CommandId,
    pub batched: bool,
    pub costs_money: bool,
    pub again: Again,
    pub facts: &'a Facts,
}

impl SentenceCtx<'_> {
    fn batches_of(&self) -> Option<String> {
        let total = self.facts.stats.batches_total?;
        Some(format!("{} of {total}", self.facts.stats.batches_done))
    }

    fn again(&self) -> String {
        self.again.r_does()
    }

    pub fn running(&self, quiet: Option<Duration>) -> String {
        match (quiet, self.batched) {
            (Some(q), true) => format!(
                "Running. No output for {}. A batch can take several minutes.",
                fmt_time(q)
            ),
            (Some(q), false) => format!("Running. No output for {}.", fmt_time(q)),
            (None, true) => "Running. esc or ctrl+c stops it; finished batches are kept.".into(),
            (None, false) => "Running. esc or ctrl+c stops it.".into(),
        }
    }

    /// `grace`: how long deepsec gets after the interrupt before SIGKILL.
    pub fn stopping(&self, grace: Duration) -> String {
        let s = format!(
            "Stopping. deepsec is ended within {} s",
            grace.as_secs().max(1)
        );
        match self.lost(false) {
            Some(lost) => format!("{s}; {lost}"),
            None => format!("{s}."),
        }
    }

    /// What a stop loses, as the tail of a sentence. None when nothing was
    /// in flight. `past`: said after the end, of the batches in flight at
    /// the newest batch line; before it, of the batches still running when
    /// deepsec is ended (one may finish in the grace and is kept: stop run
    /// of 2026-11-25). About cost only what is true: deepsec records none
    /// for a lost batch, and the provider may still charge for its part
    /// (nothing here can see that).
    fn lost(&self, past: bool) -> Option<String> {
        let charge = |it: &str| {
            if self.costs_money {
                format!("; the provider may still charge for the part {it} did.")
            } else {
                ".".to_string()
            }
        };
        if !self.batched {
            let was = if past { "was" } else { "is" };
            return self
                .costs_money
                .then(|| format!("the work in progress {was} lost{}", charge("it")));
        }
        let none_recorded = |it: &str| {
            if self.costs_money {
                format!("; deepsec records no cost for {it}.")
            } else {
                ".".to_string()
            }
        };
        if !past {
            return match self.facts.in_flight {
                Some(0) => None,
                Some(1) | None => Some(format!(
                    "a batch still running then is lost{}",
                    none_recorded("it")
                )),
                Some(_) => Some(format!(
                    "the batches still running then are lost{}",
                    none_recorded("them")
                )),
            };
        }
        Some(match self.facts.in_flight {
            Some(0) => return None,
            Some(1) => format!("the batch in progress was lost{}", charge("it")),
            Some(n) => format!("the {n} batches in progress were lost{}", charge("they")),
            None => format!("any batch in progress was lost{}", charge("it")),
        })
    }

    /// The end-state cost words after a stop that lost a batch: what the
    /// records hold leaves out the lost batches (deepsec records no cost for
    /// them). None when no batch was in flight at the newest batch line.
    pub fn lost_cost(&self) -> Option<&'static str> {
        if !self.batched || !self.costs_money {
            return None;
        }
        Some(match self.facts.in_flight {
            Some(0) => return None,
            Some(1) => "the lost batch's cost is not included",
            Some(_) => "the lost batches' cost is not included",
            None => "a lost batch's cost is not included",
        })
    }

    pub fn ended(&self, end: &End) -> String {
        let s = self.ended_without_copy(end);
        match &self.facts.copy {
            None => s,
            Some(CopyEnd::ReaderClosed) => {
                format!("{s} The reader of stdout closed early; copying stopped there.")
            }
            Some(_) => format!("{s} The copy of deepsec's output to stdout is incomplete."),
        }
    }

    fn ended_without_copy(&self, end: &End) -> String {
        let f = self.facts;
        match end {
            End::Done => match (self.command, self.batches_of(), f.scan) {
                (CommandId::Process, Some(b), _) => {
                    format!("Done. {b} batches, no new findings.")
                }
                (CommandId::Process, None, _) => "Done. No new findings.".into(),
                (_, Some(b), _) => format!("Done. {b} batches."),
                (CommandId::Scan, None, Some((files, matches))) => {
                    format!("Done. {matches} candidate spots in {files} files.")
                }
                _ => "Done.".into(),
            },
            End::Nothing(reason) => {
                let r = reason.trim_end_matches('.');
                format!("Nothing to do: {r}.")
            }
            End::Findings(n) => {
                let new = plural(*n, "new finding", "new findings");
                // New and total where both are known: a file that had
                // findings before keeps them (real run: 3 new beside 3).
                match f.disk.as_ref() {
                    Some(d) if d.findings_in_analyzed_files > *n && d.files_analyzed > 0 => {
                        format!(
                            "Done. {new}, {} in all in the {} it reviewed. enter opens them.",
                            d.findings_in_analyzed_files,
                            plural(d.files_analyzed, "file", "files")
                        )
                    }
                    _ => format!("Done. {new}. enter opens them."),
                }
            }
            End::Stopped => {
                let mut s = match self.batches_of() {
                    Some(b) => format!("Stopped by you after {b} batches."),
                    None => "Stopped by you.".into(),
                };
                if let Some(lost) = self.lost(true) {
                    s.push(' ');
                    s.push_str(&capitalize(&lost));
                }
                format!("{s} {}", self.again())
            }
            End::Credits(src) => {
                let what = if src.to_ascii_lowercase().ends_with("credits") {
                    src.clone()
                } else {
                    format!("{src} credits")
                };
                let after = self
                    .batches_of()
                    .map(|b| format!(" after {b} batches"))
                    .unwrap_or_default();
                // deepsec prints where to add them (renderQuotaMessage,
                // 79041-79092, called at 79227, 79337 and 79675).
                format!(
                    "Stopped: {what} ran out{after}. First add credits; the log says where. {}",
                    self.again()
                )
            }
            End::NeedsInput => {
                "Stopped: deepsec needs an answer it cannot get here (exit code 2). r runs it again."
                    .into()
            }
            End::Limit => {
                "Stopped: a cost or time limit was reached (exit code 3). r runs it again.".into()
            }
            End::Failed { code } => {
                let mut s = format!("Failed: deepsec exited with code {code}.");
                let n = f.stats.batches_failed.max(f.batches_errored.unwrap_or(0));
                if n == 1 {
                    s.push_str(" 1 batch failed; its files are retried on the next run.");
                } else if n > 1 {
                    s.push_str(&format!(
                        " {n} batches failed; their files are retried on the next run."
                    ));
                }
                s.push(' ');
                s.push_str(&self.again());
                s
            }
            End::Signal(sig) => format!(
                "Failed: deepsec was ended by {}. {}",
                signal_name(*sig),
                self.again()
            ),
        }
    }
}
