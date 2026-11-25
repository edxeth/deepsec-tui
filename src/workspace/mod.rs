//! Read-only access to a deepsec workspace: discovery, projects, findings,
//! runs and matcher slugs. No UI, no writes, no deepsec process.
//!
//! Formats follow deepsec 2.3.16 (`dist/config.d.ts`, `dist/cli.mjs`). The
//! files have no schema version and are written in place during runs, so every
//! loader collects per-file problems as [`LoadWarning`]s and keeps going.

mod config_scan;
mod discovery;
mod error;
mod file_facts;
mod filter;
mod findings;
mod json;
mod model;
mod projects;
mod read;
mod runs;
mod setup_state;
mod sha256;
mod slugs;

#[cfg(test)]
mod facts_tests;
#[cfg(test)]
mod filter_props;
#[cfg(test)]
mod tests;

pub use config_scan::{ConfigScan, DeclaredProject, scan_config_projects};
pub use discovery::{
    CONFIG_FILENAMES, WORKSPACE_DIR_NAME, Workspace, discover, discover_with_data_root,
    is_valid_project_id,
};
pub use error::WorkspaceError;
pub use file_facts::{
    CheckLimits, DEFAULT_MAX_FILE_BYTES, FileCounts, FileSummary, PASS_AGENT, Pass, Passes,
    RecordVersion, ReviewCounts, Reviewed, check_paths, check_paths_in, deepsec_content_hash,
    deepsec_skips_path, read_record_version, reviewed_in_current_version, summarize_files,
    summarize_files_while,
};
pub use filter::{
    FindingFilter, SortKey, VerdictMatch, filter_findings, path_has_prefix, sort_findings,
};
pub use findings::{FindingsLoad, load_findings};
pub use model::{
    AnalysisInfo, AnalysisPhase, Confidence, ErrorRecord, FileStatus, Finding, InvocationMode,
    LoadWarning, Owners, Person, Revalidation, RunKind, RunPhase, RunRecord, RunScope, RunStats,
    ScanMode, SetupPhase, SetupPhaseStatus, Severity, Triage, TriagePriority, Verdict,
};
pub use projects::{ProjectList, ProjectSummary, list_projects};
pub use read::{MAX_JSON_DEPTH, MAX_RECORD_BYTES, is_valid_run_id, open_record, read_record};
pub use runs::{RecordedSoFar, RunList, RunPass, list_runs, recorded_so_far};
pub use setup_state::{
    SETUP_LOCK_FILE, SetupError, SetupProgress, SetupRead, SetupState, SetupStop,
    read_setup_lock_pid, read_setup_state,
};
pub use slugs::{SlugList, SlugSource, builtin_slugs, locate_deepsec_dist, matcher_slugs};
