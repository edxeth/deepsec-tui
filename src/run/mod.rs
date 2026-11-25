//! Runs deepsec as a child process and turns its output into typed events.
//!
//! - [`RunPlan`] describes the child; [`RunPlan::start`] runs it in
//!   [`RunMode::Handoff`] (terminal handed over) or [`RunMode::Monitored`]
//!   (own process group, stdout and stderr lines in arrival order,
//!   [`RunHandle`] with an event channel; stdout optionally copied
//!   unchanged through [`StdoutCopy`]).
//! - [`parse_line`] recognises deepsec 2.3.16 `process`/`revalidate` lines.
//! - [`RunStats`] folds events into totals, elapsed time and throughput.
//! - [`disk::DiskWatcher`] reads the same run from the data root (run record
//!   and file records), independent of the output stream.
//!
//! No UI, no async runtime: threads and `std::sync::mpsc`. Unix only.

mod ansi;
pub mod disk;
mod event;
mod parse;
mod process;
mod stats;

// The re-exports are this module's public API.
pub use ansi::strip_ansi;
pub use event::{
    BatchCounts, CopyEnd, ExitMeaning, ExitOutcome, OutputLine, Progress, RetryKind, RunCommand,
    RunEvent, SummaryLabel,
};
pub use parse::parse_line;
pub use process::{
    DEFAULT_PROGRAM, Leftover, MAX_LINE_BYTES, PI_AGENT_DIR_ENV, RunControl, RunHandle, RunMode,
    RunPlan, STOP_GRACE, Started, StdoutCopy, end_groups,
};
pub use stats::RunStats;
