//! Reading deepsec's setup checkpoint, `<data_root>/<id>/setup/setup-state.json`
//! (cli.mjs `setupStatePath`), and the setup lock
//! `<workspace>/.deepsec-setup.lock` (cli.mjs `acquireSetupLock`).
//!
//! Shape (deepsec 2.3.16, `createSetupState`, `startPhase`, `completePhase`,
//! `failPhase`): `version` (1), `projectId`, `phases` (phase name ->
//! `{status: running|complete|error, startedAt, completedAt?}`),
//! `currentPhase` (set while a phase runs, cleared when it ends),
//! `lastError` (`{phase, code, message, at}`), `processRunId`,
//! `baselineScanRunId`, `finalScanRunId`. deepsec
//! ignores a file whose `version` is not 1, whose `projectId` differs or
//! that has no `phases` object (`readSetupState`) and then starts setup from
//! the beginning; this reader reports such a file as unreadable, not as
//! "no setup", so the advice can say that it does not know.

use std::io;
use std::path::Path;

use serde_json::Value;

use super::discovery::Workspace;
use super::error::WorkspaceError;
use super::json::Fields;
use super::model::{LoadWarning, SetupPhase, SetupPhaseStatus};
use super::read::{json_error, read_record};

/// File name of deepsec's setup lock in the workspace folder.
pub const SETUP_LOCK_FILE: &str = ".deepsec-setup.lock";

/// The `lastError` of a setup checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupError {
    pub phase: Option<SetupPhase>,
    /// deepsec's code. For an error thrown inside a phase deepsec writes the
    /// error's class name (`failPhase`: `error.name`), which for its own
    /// protocol errors is `SetupProtocolError`, not the protocol code; only
    /// the coverage gate writes its code (`NO_SCAN_CANDIDATES`,
    /// `SCAN_COVERAGE_INSUFFICIENT`).
    pub code: Option<String>,
    pub at: Option<String>,
}

/// A parsed `setup-state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SetupState {
    /// Phases present in the file, in setup order, with their status
    /// (`None` when the status is missing or not text).
    pub phases: Vec<(SetupPhase, Option<SetupPhaseStatus>)>,
    pub current_phase: Option<SetupPhase>,
    pub last_error: Option<SetupError>,
    pub process_run_id: Option<String>,
    /// `baselineScanRunId` and `finalScanRunId`: the scans setup ran
    /// itself, written once each scan finished (cli.mjs 77078, 77183).
    pub baseline_scan_run_id: Option<String>,
    pub final_scan_run_id: Option<String>,
    pub updated_at: Option<String>,
}

/// Why setup is not complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStop {
    /// deepsec asked for something: the coverage gate (exit 2, "safe to
    /// resume") or a login or model question.
    NeedsInput,
    /// A cost or duration limit stopped the AI review (exit 3).
    Limit,
    /// A phase failed.
    Failed,
    /// A phase was left running and no setup process holds the lock
    /// (ctrl+c, a crash, a closed terminal).
    Interrupted,
    /// Nothing failed, but setup did not reach the AI review: `--through`,
    /// a duration limit between phases, or a stop between phases.
    NotFinished,
}

/// Where setup stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupProgress {
    /// The `process` phase is complete and nothing failed or runs.
    Complete,
    /// A setup process holds the lock and a phase runs.
    Running { phase: Option<SetupPhase> },
    /// `at`: the phase it stopped in or before.
    Stopped {
        at: Option<SetupPhase>,
        why: SetupStop,
    },
}

/// Result of [`read_setup_state`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupRead {
    /// No `setup-state.json`: setup never ran for this project.
    Missing,
    /// The file exists but cannot be used (reason in the text).
    Unreadable(String),
    Read(SetupState),
}

impl SetupState {
    /// The status of one phase, when the file has it.
    pub fn status(&self, phase: &SetupPhase) -> Option<&SetupPhaseStatus> {
        self.phases
            .iter()
            .find(|(p, _)| p == phase)
            .and_then(|(_, s)| s.as_ref())
    }

    /// Where setup stands. `setup_alive`: a live process holds the setup
    /// lock (see [`read_setup_lock_pid`]; the caller checks the pid).
    ///
    /// Limits: a later setup that stopped by `--through` before the AI
    /// review leaves the old `process` checkpoint complete, so it reads as
    /// complete (deepsec keeps one entry per phase and overwrites it only
    /// when the phase starts again).
    pub fn progress(&self, setup_alive: bool) -> SetupProgress {
        let running = self
            .phases
            .iter()
            .find(|(_, s)| s == &Some(SetupPhaseStatus::Running))
            .map(|(p, _)| p.clone())
            .or_else(|| self.current_phase.clone());
        if let Some(phase) = running {
            return if setup_alive {
                SetupProgress::Running { phase: Some(phase) }
            } else {
                SetupProgress::Stopped {
                    at: Some(phase),
                    why: SetupStop::Interrupted,
                }
            };
        }
        if setup_alive {
            return SetupProgress::Running { phase: None };
        }
        if let Some(err) = &self.last_error {
            return SetupProgress::Stopped {
                at: err.phase.clone(),
                why: classify(err),
            };
        }
        if let Some((phase, _)) = self
            .phases
            .iter()
            .find(|(_, s)| s == &Some(SetupPhaseStatus::Error))
        {
            return SetupProgress::Stopped {
                at: Some(phase.clone()),
                why: SetupStop::Failed,
            };
        }
        if self.status(&SetupPhase::Process) == Some(&SetupPhaseStatus::Complete) {
            return SetupProgress::Complete;
        }
        let first_open = REQUIRED_PHASES
            .iter()
            .find(|p| self.status(p) != Some(&SetupPhaseStatus::Complete))
            .cloned();
        SetupProgress::Stopped {
            at: first_open,
            why: SetupStop::NotFinished,
        }
    }
}

/// The phases every setup runs, in order. `matchers` and `final-scan` run
/// only when the coverage gate fails, so they are left out.
const REQUIRED_PHASES: [SetupPhase; 7] = [
    SetupPhase::Scaffold,
    SetupPhase::Install,
    SetupPhase::Login,
    SetupPhase::Info,
    SetupPhase::BaselineScan,
    SetupPhase::Coverage,
    SetupPhase::Process,
];

/// The stop reason of a `lastError`. Coverage codes are deepsec's own
/// (exit 2). A `SetupProtocolError` (class name, see [`SetupError::code`])
/// in the login phase is one of the VERCEL_* questions (all `needs_input`);
/// in the process phase it is COST_LIMIT_REACHED or DURATION_LIMIT_REACHED
/// (both `limit`). Anything else is a failure.
fn classify(err: &SetupError) -> SetupStop {
    match (err.code.as_deref(), err.phase.as_ref()) {
        (Some("NO_SCAN_CANDIDATES" | "SCAN_COVERAGE_INSUFFICIENT"), _) => SetupStop::NeedsInput,
        (Some("SetupProtocolError"), Some(SetupPhase::Login)) => SetupStop::NeedsInput,
        (Some("SetupProtocolError"), Some(SetupPhase::Process)) => SetupStop::Limit,
        _ => SetupStop::Failed,
    }
}

/// Reads `setup/setup-state.json` of a project through the bounded reader
/// (regular file, no symbolic links below the data root, size cap). A
/// missing file is [`SetupRead::Missing`]; anything that deepsec itself
/// would not accept, or that cannot be read or parsed (for example a file
/// replaced while it is read), is [`SetupRead::Unreadable`]. Field problems
/// that do not make the file useless go to `warnings`.
pub fn read_setup_state(
    ws: &Workspace,
    project_id: &str,
    warnings: &mut Vec<LoadWarning>,
) -> Result<SetupRead, WorkspaceError> {
    let path = ws
        .project_data_dir(project_id)?
        .join("setup")
        .join("setup-state.json");
    let bytes = match read_record(&ws.data_root, &path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(SetupRead::Missing),
        Err(e) => return Ok(SetupRead::Unreadable(format!("cannot read: {e}"))),
    };
    let value: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return Ok(SetupRead::Unreadable(json_error(&e))),
    };
    let Some(obj) = value.as_object() else {
        return Ok(SetupRead::Unreadable("expected a JSON object".to_string()));
    };
    if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Ok(SetupRead::Unreadable(
            "version is not 1; deepsec would start setup over".to_string(),
        ));
    }
    if obj.get("projectId").and_then(Value::as_str) != Some(project_id) {
        return Ok(SetupRead::Unreadable(format!(
            "projectId is not {project_id:?}; deepsec would start setup over"
        )));
    }
    let mut f = Fields::new(obj, String::new(), &path, warnings);
    let Some(phases) = f.object("phases", true) else {
        return Ok(SetupRead::Unreadable(
            "phases is missing or not an object; deepsec would start setup over".to_string(),
        ));
    };
    let mut state = SetupState::default();
    for (name, entry) in phases {
        let status = entry
            .get("status")
            .and_then(Value::as_str)
            .map(SetupPhaseStatus::parse);
        if status.is_none() {
            f.warn(&format!("phases.{name}.status"), "missing or not a string");
        }
        state.phases.push((SetupPhase::parse(name), status));
    }
    state.phases.sort_by(|a, b| a.0.cmp(&b.0));
    state.current_phase = f
        .string("currentPhase", false)
        .map(|p| SetupPhase::parse(&p));
    state.process_run_id = f.string("processRunId", false);
    state.baseline_scan_run_id = f.string("baselineScanRunId", false);
    state.final_scan_run_id = f.string("finalScanRunId", false);
    state.updated_at = f.string("updatedAt", false);
    if let Some(err) = f.object("lastError", false) {
        let text = |k: &str| err.get(k).and_then(Value::as_str).map(str::to_string);
        state.last_error = Some(SetupError {
            phase: text("phase").map(|p| SetupPhase::parse(&p)),
            code: text("code"),
            at: text("at"),
        });
    }
    Ok(SetupRead::Read(state))
}

/// The pid in the workspace's setup lock, when the lock exists and names
/// one. Read through the bounded reader below the workspace folder.
pub fn read_setup_lock_pid(ws: &Workspace) -> Option<u64> {
    let bytes = read_record(&ws.dir, Path::new(SETUP_LOCK_FILE)).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.get("pid")?.as_u64()
}
