//! Typed values read from a deepsec workspace.
//!
//! Every enumeration keeps values it does not know as text (`Other`), because
//! the on-disk format has no schema version and deepsec adds values over time.
//! Field names follow `deepsec/dist/config.d.ts` of deepsec 2.3.16.

use std::fmt;
use std::path::PathBuf;

/// Defines a string enum with a fallback `Other(String)` variant.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name {
            $($variant,)+
            /// A value this version of the reader does not know, kept verbatim.
            Other(String),
        }

        impl $name {
            /// Parses the on-disk text. Unknown text becomes `Other`.
            pub fn parse(text: &str) -> Self {
                match text {
                    $($text => $name::$variant,)+
                    other => $name::Other(other.to_string()),
                }
            }

            /// The on-disk text of this value.
            pub fn as_str(&self) -> &str {
                match self {
                    $($name::$variant => $text,)+
                    $name::Other(text) => text,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

text_enum!(
    /// Finding severity (`Severity` in config.d.ts).
    Severity {
        Critical => "CRITICAL",
        High => "HIGH",
        Medium => "MEDIUM",
        HighBug => "HIGH_BUG",
        Bug => "BUG",
        Low => "LOW",
    }
);

impl Severity {
    /// Rank used for ordering and minimum-severity filters: 0 is most severe.
    ///
    /// Order CRITICAL, HIGH, MEDIUM, HIGH_BUG, BUG, LOW is the one of the
    /// `Severity` type and of deepsec's `revalidate`, `metrics` and `report`
    /// code (cli.mjs `SEVERITY_ORDER2/4/5`). Unknown values rank after LOW.
    pub fn rank(&self) -> u8 {
        match self {
            Severity::Critical => 0,
            Severity::High => 1,
            Severity::Medium => 2,
            Severity::HighBug => 3,
            Severity::Bug => 4,
            Severity::Low => 5,
            Severity::Other(_) => 6,
        }
    }
}

text_enum!(
    /// Revalidation verdict (`RevalidationVerdict` in config.d.ts).
    Verdict {
        TruePositive => "true-positive",
        FalsePositive => "false-positive",
        Fixed => "fixed",
        Uncertain => "uncertain",
        AcceptedRisk => "accepted-risk",
        Duplicate => "duplicate",
    }
);

text_enum!(
    /// Finding confidence (`Confidence` in config.d.ts).
    Confidence {
        High => "high",
        Medium => "medium",
        Low => "low",
    }
);

text_enum!(
    /// Triage priority (`TriagePriority` in config.d.ts).
    TriagePriority {
        P0 => "P0",
        P1 => "P1",
        P2 => "P2",
        Skip => "skip",
    }
);

text_enum!(
    /// Per-file record status (`FileStatus` in config.d.ts).
    FileStatus {
        Pending => "pending",
        Processing => "processing",
        Analyzed => "analyzed",
        Error => "error",
    }
);

text_enum!(
    /// Kind of a run record (`RunMeta.type`).
    RunKind {
        Scan => "scan",
        Process => "process",
        Revalidate => "revalidate",
    }
);

text_enum!(
    /// Phase of a run record (`RunMeta.phase`).
    RunPhase {
        Running => "running",
        Done => "done",
        Error => "error",
    }
);

text_enum!(
    /// How a scan run chose its files (`RunMeta.scannerConfig.mode`). deepsec
    /// 2.3.16 writes `files` for the scan inside `process --diff/--files`
    /// (cli.mjs scanFiles) and writes no mode for a full `scan` (cli.mjs
    /// scan, `scannerConfig: { matcherSlugs }`); the schema also allows
    /// `full`.
    ScanMode {
        Full => "full",
        Files => "files",
    }
);

text_enum!(
    /// How a process run chose its files (`processorConfig.invocationMode`):
    /// `scan` takes the records a scan left waiting, `direct` the file list
    /// of `--diff`, `--diff-staged`, `--diff-working`, `--files` or
    /// `--files-from` (cli.mjs process2, `directMode = params.filePaths !==
    /// void 0`).
    InvocationMode {
        Scan => "scan",
        Direct => "direct",
    }
);

text_enum!(
    /// A phase of `deepsec setup` (keys of `setup-state.json` `phases`), in
    /// the order setup runs them (cli.mjs runSetupWorkflow; labels in
    /// `phaseLabel`). `Ord` follows this order.
    SetupPhase {
        Scaffold => "scaffold",
        Install => "install",
        Login => "login",
        Info => "info",
        BaselineScan => "baseline-scan",
        Coverage => "coverage",
        Matchers => "matchers",
        FinalScan => "final-scan",
        Process => "process",
    }
);

text_enum!(
    /// Status of one setup phase (`startPhase`, `completePhase`, `failPhase`).
    SetupPhaseStatus {
        Running => "running",
        Complete => "complete",
        Error => "error",
    }
);

/// What a run covered, from its record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunScope {
    /// A full `scan` (no `scannerConfig.mode`, or `full`), or a process run
    /// in `scan` mode (it takes every waiting record of the project).
    Full,
    /// A run on a file list. `source` is deepsec's label: `git-diff:<ref>`,
    /// `git-diff:staged`, `git-diff:working`, `files:cli` or
    /// `files-from:<path>` (cli.mjs resolveFiles). The list itself is not
    /// in the run record.
    Direct { source: Option<String> },
    /// A revalidate or triage run (they act on findings, not files).
    Findings,
    /// The record does not say (type missing, or a mode this reader does not
    /// know).
    Unknown,
}

text_enum!(
    /// Which kind of run wrote an analysis entry (`AnalysisEntry.phase`).
    /// A missing value means `process` (config.d.ts).
    AnalysisPhase {
        Process => "process",
        Revalidate => "revalidate",
    }
);

/// A problem with one file that did not stop the load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadWarning {
    /// The file the problem was found in.
    pub path: PathBuf,
    /// What was wrong, naming the field when one is missing or malformed,
    /// for example `findings[2].title: missing required field`.
    pub message: String,
}

impl fmt::Display for LoadWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

/// `Finding.revalidation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Revalidation {
    pub verdict: Verdict,
    pub reasoning: String,
    /// Severity set by revalidation. deepsec also writes it into
    /// `Finding.severity` (cli.mjs `finding.severity = adjustedSeverity`), so
    /// `Finding::severity` already holds the effective value.
    pub adjusted_severity: Option<Severity>,
    /// Set when the verdict is `duplicate`: a finding id, or a title for
    /// legacy records.
    pub duplicate_of: Option<String>,
    pub revalidated_at: Option<String>,
    /// The revalidate run that set the verdict.
    pub run_id: Option<String>,
    pub model: Option<String>,
}

/// `Finding.triage`.
#[derive(Debug, Clone, PartialEq)]
pub struct Triage {
    pub priority: TriagePriority,
    /// Known values: trivial, moderate, difficult. Kept as text.
    pub exploitability: Option<String>,
    /// Known values: critical, high, medium, low. Kept as text.
    pub impact: Option<String>,
    pub reasoning: String,
    pub triaged_at: Option<String>,
    pub model: Option<String>,
}

/// A person named in `gitInfo` or plugin ownership data. Personal data:
/// display only when the user asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Person {
    pub name: Option<String>,
    pub email: Option<String>,
}

/// Ownership data of the file a finding is in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Owners {
    /// `gitInfo.recentCommitters`, newest first as written by deepsec.
    pub recent_committers: Vec<Person>,
    /// `gitInfo.ownership.contributors` (plugin data).
    pub contributors: Vec<Person>,
    /// `gitInfo.ownership.escalationTeams[].slug`, or `name` when the slug
    /// is missing.
    pub teams: Vec<String>,
}

/// One entry of `FileRecord.analysisHistory`, reduced to what a browser shows.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisInfo {
    pub run_id: Option<String>,
    pub investigated_at: Option<String>,
    pub agent_type: Option<String>,
    pub model: Option<String>,
    /// `None` when the field is absent, which deepsec reads as `process`.
    pub phase: Option<AnalysisPhase>,
    /// Wave marker from `process --reinvestigate N`.
    pub reinvestigate_marker: Option<i64>,
    /// Per-file share of the batch cost, in USD.
    pub cost_usd: Option<f64>,
    pub finding_count: Option<f64>,
}

impl AnalysisInfo {
    /// True for entries written by a process (investigation) run.
    pub fn is_process(&self) -> bool {
        matches!(self.phase, None | Some(AnalysisPhase::Process))
    }
}

/// One finding, flattened with the data of the file it is in.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    /// `finding_<16 hex>`. Absent on records written before deepsec added
    /// ids; deepsec backfills them in memory only.
    pub finding_id: Option<String>,
    /// Source path relative to the project root, from `FileRecord.filePath`.
    pub file_path: String,
    /// The JSON file the finding was read from.
    pub record_path: PathBuf,
    /// Position in `FileRecord.findings`.
    pub index_in_file: usize,
    /// Effective severity (already adjusted by revalidation, see
    /// [`Revalidation::adjusted_severity`]).
    pub severity: Severity,
    pub vuln_slug: String,
    pub title: String,
    pub description: String,
    pub recommendation: String,
    /// 1-indexed line numbers.
    pub line_numbers: Vec<u64>,
    pub confidence: Option<Confidence>,
    pub revalidation: Option<Revalidation>,
    pub triage: Option<Triage>,
    /// The run that first appended the finding (`producedByRunId`).
    pub produced_by_run_id: Option<String>,
    /// The analysis entry of the run that produced the finding: agent,
    /// model, wave marker, time and cost. `None` when no process entry
    /// matches.
    pub discovery: Option<AnalysisInfo>,
    pub file_status: Option<FileStatus>,
    pub last_scanned_at: Option<String>,
    pub owners: Owners,
}

impl Finding {
    /// The verdict, or `None` when the finding was not revalidated.
    pub fn verdict(&self) -> Option<&Verdict> {
        self.revalidation.as_ref().map(|r| &r.verdict)
    }

    /// The agent that produced the finding (`analysisHistory[].agentType`).
    pub fn agent_type(&self) -> Option<&str> {
        self.discovery.as_ref()?.agent_type.as_deref()
    }

    /// When the finding was produced: `investigatedAt` of its discovery entry.
    pub fn discovered_at(&self) -> Option<&str> {
        self.discovery.as_ref()?.investigated_at.as_deref()
    }
}

/// A per-file record whose `status` is `error`: deepsec 2.3.16 sets it when an
/// agent batch failed or returned no result for the file (cli.mjs `process`).
#[derive(Debug, Clone, PartialEq)]
pub struct ErrorRecord {
    pub file_path: String,
    pub record_path: PathBuf,
    pub last_scanned_at: Option<String>,
    pub last_scanned_run_id: Option<String>,
    pub candidate_count: usize,
    pub finding_count: usize,
    /// The newest analysis entry, if any.
    pub last_analysis: Option<AnalysisInfo>,
}

/// `RunMeta.stats`. All fields are optional and numbers can be fractional.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunStats {
    pub files_scanned: Option<f64>,
    pub candidates_found: Option<f64>,
    pub files_processed: Option<f64>,
    pub findings_count: Option<f64>,
    pub total_cost_usd: Option<f64>,
    pub total_input_tokens: Option<f64>,
    pub total_output_tokens: Option<f64>,
    pub total_duration_ms: Option<f64>,
    pub findings_revalidated: Option<f64>,
    pub true_positives: Option<f64>,
    pub false_positives: Option<f64>,
    pub fixed: Option<f64>,
    pub uncertain: Option<f64>,
    pub duplicates: Option<f64>,
}

/// One `runs/<runId>.json` record.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRecord {
    pub run_id: String,
    pub record_path: PathBuf,
    pub project_id: Option<String>,
    pub kind: Option<RunKind>,
    pub phase: Option<RunPhase>,
    pub created_at: Option<String>,
    pub completed_at: Option<String>,
    pub pid: Option<u64>,
    pub hostname: Option<String>,
    /// `processorConfig.agentType`.
    pub agent_type: Option<String>,
    /// `processorConfig.model`.
    pub model: Option<String>,
    /// `scannerConfig.matcherSlugs`.
    pub matcher_slugs: Vec<String>,
    /// `scannerConfig.mode`; `None` for a full scan in deepsec 2.3.16.
    pub scan_mode: Option<ScanMode>,
    /// `scannerConfig.source`: the file-source label of a `files` scan.
    pub scan_source: Option<String>,
    /// `scannerConfig.fileCount`: files named to a `files` scan.
    pub scan_file_count: Option<f64>,
    /// `processorConfig.invocationMode`; `None` in records written before
    /// deepsec added direct mode.
    pub invocation_mode: Option<InvocationMode>,
    /// `processorConfig.source`: the file-source label of a direct run.
    pub process_source: Option<String>,
    pub stats: RunStats,
}

impl RunRecord {
    /// Whether `deepsec process|revalidate --run-id <id>` continues this run.
    ///
    /// `process --run-id` stops with "already completed" when the phase is
    /// `done` and continues otherwise (cli.mjs `process`); `revalidate
    /// --run-id` reuses any id. `scan` has no `--run-id`. An unknown phase
    /// would fail deepsec's own schema check, so it is not resumable.
    pub fn resumable(&self) -> bool {
        matches!(
            self.kind,
            Some(RunKind::Process) | Some(RunKind::Revalidate)
        ) && matches!(self.phase, Some(RunPhase::Running) | Some(RunPhase::Error))
    }

    /// What the run covered. A process record without `invocationMode`
    /// (older deepsec) counts as `Full`: direct mode did not exist then.
    pub fn scope(&self) -> RunScope {
        match &self.kind {
            Some(RunKind::Scan) => match &self.scan_mode {
                None | Some(ScanMode::Full) => RunScope::Full,
                Some(ScanMode::Files) => RunScope::Direct {
                    source: self.scan_source.clone(),
                },
                Some(ScanMode::Other(_)) => RunScope::Unknown,
            },
            Some(RunKind::Process) => match &self.invocation_mode {
                None | Some(InvocationMode::Scan) => RunScope::Full,
                Some(InvocationMode::Direct) => RunScope::Direct {
                    source: self.process_source.clone(),
                },
                Some(InvocationMode::Other(_)) => RunScope::Unknown,
            },
            Some(RunKind::Revalidate) => RunScope::Findings,
            Some(RunKind::Other(_)) | None => RunScope::Unknown,
        }
    }

    /// A full `scan` of the project (not the scan inside a direct process
    /// run). "Never scanned" in the advice means no such record.
    pub fn is_full_scan(&self) -> bool {
        self.kind == Some(RunKind::Scan) && self.scope() == RunScope::Full
    }

    /// A `triage` run: deepsec records it as type `revalidate` with
    /// `processorConfig.agentType` `triage` (cli.mjs triage).
    pub fn is_triage(&self) -> bool {
        self.kind == Some(RunKind::Revalidate) && self.agent_type.as_deref() == Some("triage")
    }

    /// Cost in USD from `stats.totalCostUsd`. deepsec does not always set it,
    /// and it can differ from the sum of per-file costs.
    pub fn cost_usd(&self) -> Option<f64> {
        self.stats.total_cost_usd
    }
}
