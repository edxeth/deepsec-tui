//! TUI state machine, separated from rendering so it is unit-testable.

use crate::config::{Config, Model, Provider};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Tab,
    Left,
    Right,
    Enter,
    Esc,
    Char(char),
    Backspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Providers,
    Models,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub provider: String,
    pub model_id: String,
    pub model_name: Option<String>,
    pub thinking: Option<String>,
    /// deepsec tuning flags; None = omit (deepsec default).
    pub concurrency: Option<u32>,
    pub batch_size: Option<u32>,
    pub limit: Option<u32>,
    pub min_severity: Option<&'static str>,
    pub max_cost_usd: Option<u32>,
    /// Selected --diff* flag (with optional ref) for process runs.
    pub diff: Option<String>,
    /// Emit --reinvestigate (another pass over all files).
    pub reinvestigate: bool,
    /// Text filter (e.g. --filter on revalidate/enrich).
    pub filter_text: Option<String>,
    /// Emit --force (redo already-done work).
    pub force: bool,
    /// Export/enrich mode: ready-to-use deepsec flags, bypassing the
    /// model-centric fields entirely.
    pub raw_flags: Option<String>,
    /// Menu mode: the deepsec subcommand deepsec-tui should execute.
    pub command: Option<String>,
}

impl Selection {
    pub fn empty() -> Selection {
        Selection {
            provider: String::new(),
            model_id: String::new(),
            model_name: None,
            thinking: None,
            concurrency: None,
            batch_size: None,
            limit: None,
            min_severity: None,
            max_cost_usd: None,
            diff: None,
            reinvestigate: false,
            force: false,
            filter_text: None,
            raw_flags: None,
            command: None,
        }
    }
}

/// The three wizard steps, derived from open state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Browse,
    Thinking,
    Tuning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuneKind {
    Concurrency,
    BatchSize,
    Limit,
    /// revalidate only: verdict findings at this severity or above.
    MinSeverity,
    /// init/setup only: hard spend ceiling in USD.
    MaxCostUsd,
    /// process only: analyze only files changed vs a git state.
    Diff,
    /// process only: run another analysis pass over all files.
    Reinvestigate,
    /// export only: which findings to include.
    ExportFilter,
    /// export only: output format.
    ExportFormat,
    /// export only: output path (free text).
    Out,
    /// enrich only: path-prefix filter (free text).
    Filter,
    /// revalidate/enrich: redo already-done work (the --force flag).
    Force,
}

/// Cyclic choices for the export filter row: label -> emitted flag.
pub const EXPORT_FILTERS: [(&str, &str); 2] = [
    ("true positives", "--only-true-positive"),
    ("+ resolved", "--include-resolved"),
];

/// Export formats reachable by cycling; value 0 = deepsec default (json,
/// flag omitted), value i selects EXPORT_FORMATS[i-1].
pub const EXPORT_FORMATS: [&str; 1] = ["md-dir"];

/// Cyclic choices for the diff row: mode label -> emitted flag.
/// Diff modes as (label, emitted flag). `--diff <ref>` needs a ref, so
/// the committed-changes choice is the self-contained HEAD~1 (last
/// commit); older ranges stay a native `--diff origin/main` call.
pub const DIFF_MODES: [(&str, &str); 3] = [
    ("last commit", "--diff HEAD~1"),
    ("staged", "--diff-staged"),
    ("working", "--diff-working"),
];

/// The command menu shown on bare invocation. Deliberately omitted:
/// sandbox (cloud execution, out of scope), init-project (positional path
/// arg, doesn't fit the menu), triage (hardcodes a non-Pi backend
/// upstream, so no model picker value).
pub const MENU: [(&str, &str, bool, bool); 10] = [
    // (command, description, is_settings_flow, is_direct)
    (
        "init",
        "set up a workspace and run the first audit",
        false,
        false,
    ),
    (
        "setup",
        "resume or reconcile the one-shot setup",
        false,
        false,
    ),
    (
        "process",
        "investigate findings with an agent",
        false,
        false,
    ),
    (
        "revalidate",
        "re-check findings, confirm true positives",
        false,
        false,
    ),
    ("export", "write the report (markdown or json)", true, false),
    ("enrich", "add git history + ownership context", true, false),
    ("scan", "regex matchers only, no AI", false, true),
    ("report", "summary of the current state", false, true),
    ("status", "workspace and findings state", false, true),
    ("metrics", "findings stats across projects", false, true),
];

/// Valid --min-severity values, best-first (deepsec severity order).
pub const SEVERITIES: [&str; 6] = ["CRITICAL", "HIGH", "MEDIUM", "HIGH_BUG", "BUG", "LOW"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TuneRow {
    pub kind: TuneKind,
    pub value: u32, // 0 = deepsec default (flag omitted)
    /// Free-text value for path rows (Out).
    pub text: String,
}

impl TuneRow {
    pub fn label(&self) -> &'static str {
        match self.kind {
            TuneKind::Concurrency => "concurrency",
            TuneKind::BatchSize => "batch-size",
            TuneKind::Limit => "limit",
            TuneKind::MinSeverity => "min-severity",
            TuneKind::MaxCostUsd => "max-cost-usd",
            TuneKind::Diff => "diff",
            TuneKind::Reinvestigate => "reinvestigate",
            TuneKind::ExportFilter => "filter",
            TuneKind::ExportFormat => "format",
            TuneKind::Out => "out",
            TuneKind::Filter => "filter",
            TuneKind::Force => "force",
        }
    }

    /// Cyclic enum fields cycle with arrows instead of counting.
    fn is_enum(&self) -> bool {
        matches!(
            self.kind,
            TuneKind::MinSeverity
                | TuneKind::Reinvestigate
                | TuneKind::ExportFilter
                | TuneKind::ExportFormat
                | TuneKind::Force
        )
    }

    /// Hybrid rows (diff): presets cycle with arrows AND accept typed text.
    fn is_hybrid(&self) -> bool {
        matches!(self.kind, TuneKind::Diff)
    }

    /// Free-text rows (paths) type characters instead of numbers.
    fn is_text(&self) -> bool {
        matches!(self.kind, TuneKind::Out | TuneKind::Filter)
    }
    fn max(&self) -> u32 {
        match self.kind {
            TuneKind::Concurrency => 16,
            TuneKind::BatchSize => 10,
            TuneKind::Limit => 500,
            TuneKind::MinSeverity => SEVERITIES.len() as u32,
            TuneKind::MaxCostUsd => 1_000,
            TuneKind::Diff => DIFF_MODES.len() as u32,
            TuneKind::Reinvestigate => 1,
            TuneKind::ExportFilter => EXPORT_FILTERS.len() as u32,
            TuneKind::ExportFormat => EXPORT_FORMATS.len() as u32,
            TuneKind::Out => 0,
            TuneKind::Filter => 0,
            TuneKind::Force => 1,
        }
    }
    /// What deepsec actually uses when this flag is omitted. Concurrency's
    /// default is machine-dependent (cores-1, like deepsec's
    /// `defaultConcurrency()`), so it is resolved at display time.
    /// Sentinel meaning "no cap" (set by typing 0 in the editor).
    pub const INFINITE: u32 = u32::MAX;

    pub fn is_infinite(&self) -> bool {
        self.value == Self::INFINITE
    }

    /// Value emitted on the deepsec command line. Concurrency infinity is
    /// emitted as 1000: deepsec's worker pool clamps to the batch count, so
    /// this is equivalent to unbounded without a silly-looking integer.
    /// Limit infinity means all files — the flag is simply omitted.
    pub fn emit(&self) -> Option<u32> {
        if self.is_infinite() {
            match self.kind {
                // deepsec's worker pool clamps concurrency to the batch
                // count; its batcher merges all directory groups below
                // maxSize. Large sentinels therefore mean "truly unbounded"
                // without silly-looking integers on the command line —
                // except limit, where omitting the flag already means
                // "all files" natively.
                TuneKind::Concurrency => Some(1000),
                TuneKind::BatchSize => Some(100_000),
                _ => None,
            }
        } else {
            (self.value > 0).then_some(self.value)
        }
    }

    /// The severity selected on a MinSeverity row, if any.
    pub fn severity(&self) -> Option<&'static str> {
        if self.kind == TuneKind::MinSeverity && self.value > 0 && !self.is_infinite() {
            SEVERITIES.get((self.value - 1) as usize).copied()
        } else {
            None
        }
    }

    /// The emitted flag for the selected diff mode. A typed ref emits
    /// `--diff <ref>`; presets emit their preset flag; default omits.
    pub fn diff_flag(&self) -> Option<String> {
        if self.kind == TuneKind::Diff && self.value > 0 && !self.is_infinite() {
            if !self.text.is_empty() {
                Some(format!("--diff {}", self.text))
            } else {
                DIFF_MODES
                    .get((self.value - 1) as usize)
                    .map(|m| m.1.to_string())
            }
        } else {
            None
        }
    }

    /// Whether a Reinvestigate row is switched on.
    pub fn reinvestigate_on(&self) -> bool {
        self.kind == TuneKind::Reinvestigate && self.value > 0 && !self.is_infinite()
    }

    /// Whether a Force row is switched on.
    pub fn force_on(&self) -> bool {
        self.kind == TuneKind::Force && self.value > 0 && !self.is_infinite()
    }

    /// The flag for the selected export filter, if any.
    pub fn export_filter_flag(&self) -> Option<&'static str> {
        if self.kind == TuneKind::ExportFilter && self.value > 0 && !self.is_infinite() {
            EXPORT_FILTERS.get((self.value - 1) as usize).map(|m| m.1)
        } else {
            None
        }
    }

    /// Non-default export format, if selected.
    pub fn export_format(&self) -> Option<&'static str> {
        if self.kind == TuneKind::ExportFormat && self.value > 0 && !self.is_infinite() {
            EXPORT_FORMATS.get((self.value - 1) as usize).copied()
        } else {
            None
        }
    }

    pub fn default_display(&self) -> String {
        match self.kind {
            TuneKind::Concurrency => {
                let cores = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1);
                (cores.saturating_sub(1)).max(1).to_string()
            }
            TuneKind::BatchSize => "5".to_string(),
            TuneKind::Limit => "all".to_string(),
            TuneKind::MinSeverity => "all".to_string(),
            TuneKind::MaxCostUsd => "none".to_string(),
            TuneKind::Diff => "all files".to_string(),
            TuneKind::Reinvestigate => "off".to_string(),
            TuneKind::ExportFilter => "all".to_string(),
            TuneKind::ExportFormat => "json".to_string(),
            TuneKind::Out => "stdout".to_string(),
            TuneKind::Filter => "all".to_string(),
            TuneKind::Force => "off".to_string(),
        }
    }

    /// Value shown in the row (numbers, infinity, or the severity name).
    pub fn value_display(&self) -> String {
        if self.is_infinite() {
            "∞".to_string()
        } else if self.kind == TuneKind::MinSeverity && self.value > 0 {
            SEVERITIES[(self.value - 1) as usize].to_string()
        } else if self.kind == TuneKind::Diff && self.value > 0 {
            if !self.text.is_empty() {
                format!("ref: {}", self.text)
            } else {
                DIFF_MODES[(self.value - 1) as usize].0.to_string()
            }
        } else if self.kind == TuneKind::Reinvestigate && self.value > 0 {
            "all files".to_string()
        } else if self.kind == TuneKind::Force && self.value > 0 {
            "on".to_string()
        } else if self.kind == TuneKind::ExportFilter && self.value > 0 {
            EXPORT_FILTERS[(self.value - 1) as usize].0.to_string()
        } else if self.kind == TuneKind::ExportFormat && self.value > 0 {
            EXPORT_FORMATS[(self.value - 1) as usize].to_string()
        } else if self.is_text() {
            if self.text.is_empty() {
                format!("default ({})", self.default_display())
            } else {
                self.text.clone()
            }
        } else if self.value == 0 {
            format!("default ({})", self.default_display())
        } else {
            self.value.to_string()
        }
    }

    pub fn description(&self) -> &'static str {
        match self.kind {
            TuneKind::Concurrency => "how many agents run at the same time",
            TuneKind::BatchSize => "how many files each agent reviews",
            TuneKind::Limit => "review at most this many files (most severe first)",
            TuneKind::MinSeverity => "only verdict findings at this severity or above",
            TuneKind::MaxCostUsd => "stop at a resumable point once spend exceeds this",
            TuneKind::Diff => "analyze only files changed vs a git state",
            TuneKind::Reinvestigate => "another analysis pass over all files",
            TuneKind::ExportFilter => "which findings the export includes",
            TuneKind::ExportFormat => "json dump or a folder of markdown files",
            TuneKind::Out => "where to write, e.g. ../myapp-findings (empty = stdout for json)",
            TuneKind::Filter => {
                "only files whose path starts with this, e.g. src/Api (empty = all)"
            }
            TuneKind::Force => "redo already-done work — needed after fixing code",
        }
    }
}

#[derive(Clone, Debug)]
struct TuningModal {
    rows: Vec<TuneRow>,
    index: usize,
    /// When Some, the focused row is being edited as a typed number.
    editing: Option<String>,
}

impl TuningModal {
    /// The row after the value rows: the confirm action.
    fn confirm_row(&self) -> usize {
        self.rows.len()
    }
    fn on_confirm(&self) -> bool {
        self.index == self.confirm_row()
    }
}

/// Model identity captured between the thinking modal and the tuning modal.
#[derive(Clone, Debug)]
struct PendingSel {
    provider: String,
    model_id: String,
    model_name: Option<String>,
    thinking: Option<String>,
}

#[derive(Clone, Debug)]
struct Modal {
    slug: String,
    /// "off" first, then the model's other level names.
    rows: Vec<String>,
    index: usize,
}

impl Modal {
    fn none_row(&self) -> usize {
        self.rows.len().saturating_sub(1)
    }
    fn is_none(&self) -> bool {
        self.index == 0 && self.rows.first().is_some_and(|r| r == "off")
    }
}

pub struct App {
    pub providers: Vec<Provider>,
    #[allow(dead_code)] // no longer used for preselection; kept for future use
    pub default_thinking: Option<String>,
    pub filter: String,
    pub filter_mode: bool,
    pub focus: Focus,
    prov_index: usize,
    model_index: usize,
    modal: Option<Modal>,
    tuning: Option<TuningModal>,
    pending: Option<PendingSel>,
    /// Thinking-level index chosen when leaving step 2 forward, so going
    /// back from run settings restores the exact selection.
    last_thinking: usize,
    pub tuning_enabled: bool,
    /// `?` keybind glossary overlay, available on every screen.
    pub show_help: bool,
    /// Export/enrich wizard: settings-only flow, no model/thinking steps.
    pub export_mode: bool,
    /// Command menu (bare invocation): pick the deepsec command first.
    menu_open: bool,
    menu_index: usize,
    /// Command chosen from the menu; Some means deepsec-tui should exec deepsec.
    pub run_command: Option<String>,
    /// Which deepsec subcommand the selection is for (init/setup/process/
    /// revalidate). Gates which tuning fields are offered: init/setup accept
    /// only --concurrency; process/revalidate also --batch-size/--limit.
    for_command: Option<String>,
    pub selected: Option<Selection>,
    pub aborted: bool,
}

impl App {
    pub fn new(cfg: Config, tuning_enabled: bool) -> Self {
        let mut app = App {
            providers: cfg.providers,
            default_thinking: cfg.default_thinking_level,
            filter: String::new(),
            filter_mode: false,
            focus: Focus::Providers,
            prov_index: 0,
            model_index: 0,
            modal: None,
            tuning: None,
            pending: None,
            last_thinking: 0,
            tuning_enabled,
            show_help: false,
            export_mode: false,
            menu_open: false,
            menu_index: 0,
            run_command: None,
            for_command: None,
            selected: None,
            aborted: false,
        };
        // Preselect the default model from settings.json when visible.
        // "provider/model" or a bare "model" id — but a bare id resolves only
        // when exactly one provider defines it (ambiguous = no preselect, like
        // pi's findExactModelReferenceMatch). An invalid ":suffix" means the
        // value is unknown — also no preselect.
        if let Some(base) = cfg
            .default_model
            .as_deref()
            .and_then(crate::config::parse_default_model)
        {
            match base.split_once('/') {
                Some((prov, model)) => {
                    if let Some(pi) = app.providers.iter().position(|p| p.name == prov)
                        && let Some(mi) = app.providers[pi]
                            .models
                            .iter()
                            .position(|m| m.entry.id == model)
                    {
                        app.prov_index = pi;
                        app.model_index = mi;
                        app.focus = Focus::Models;
                    }
                }
                None => {
                    let matches: Vec<(usize, usize)> = app
                        .providers
                        .iter()
                        .enumerate()
                        .filter_map(|(pi, p)| {
                            p.models
                                .iter()
                                .position(|m| m.entry.id == base)
                                .map(|mi| (pi, mi))
                        })
                        .collect();
                    if let [(pi, mi)] = matches[..] {
                        app.prov_index = pi;
                        app.model_index = mi;
                        app.focus = Focus::Models;
                    }
                }
            }
        }
        app
    }

    pub fn visible_provider_indices(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        (0..self.providers.len())
            .filter(|&i| {
                let p = &self.providers[i];
                f.is_empty()
                    || p.name.to_lowercase().contains(&f)
                    || p.models.iter().any(|m| {
                        m.entry.id.to_lowercase().contains(&f)
                            || m.display_name().to_lowercase().contains(&f)
                    })
            })
            .collect()
    }

    pub fn provider_index(&self) -> usize {
        self.prov_index
    }

    pub fn model_index(&self) -> usize {
        self.model_index
    }

    pub fn current_provider(&self) -> Option<&Provider> {
        self.providers.get(self.prov_index)
    }

    pub fn current_model(&self) -> Option<&Model> {
        self.current_provider()?.models.get(self.model_index)
    }

    pub fn modal_rows(&self) -> &[String] {
        self.modal
            .as_ref()
            .map(|m| m.rows.as_slice())
            .unwrap_or(&[])
    }

    pub fn modal_index(&self) -> usize {
        self.modal.as_ref().map(|m| m.index).unwrap_or(0)
    }

    pub fn step(&self) -> Step {
        if self.tuning.is_some() {
            Step::Tuning
        } else if self.modal.is_some() {
            Step::Thinking
        } else {
            Step::Browse
        }
    }

    pub fn help_open(&self) -> bool {
        self.show_help
    }

    pub fn tuning_edit_buf(&self) -> String {
        self.tuning
            .as_ref()
            .and_then(|t| t.editing.clone())
            .unwrap_or_default()
    }

    pub fn tuning_editing(&self) -> bool {
        self.tuning
            .as_ref()
            .and_then(|t| t.editing.as_ref())
            .is_some()
    }

    pub fn enable_menu(&mut self) {
        self.menu_open = true;
    }

    pub fn menu_open(&self) -> bool {
        self.menu_open
    }

    pub fn menu_index(&self) -> usize {
        self.menu_index
    }

    fn menu_choose(&mut self, idx: usize) {
        let Some((name, _, _settings, direct)) = MENU.get(idx).copied() else {
            return;
        };
        let name = name.to_string();
        self.menu_open = false;
        self.run_command = Some(name.clone());
        if direct {
            // plain command: run immediately, no wizard
            self.selected = Some(Selection {
                command: Some(name),
                ..Selection::empty()
            });
        } else {
            self.set_for_command(Some(name));
        }
    }

    pub fn set_for_command(&mut self, cmd: Option<String>) {
        self.for_command = cmd.clone();
        let settings = matches!(self.for_command.as_deref(), Some("export") | Some("enrich"));
        if settings && self.tuning_enabled {
            self.export_mode = true;
            let rows = default_tuning_rows(self.for_command.as_deref());
            self.tuning = Some(TuningModal {
                rows,
                index: 0,
                editing: None,
            });
        }
    }

    pub fn tuning_rows(&self) -> &[TuneRow] {
        self.tuning
            .as_ref()
            .map(|t| t.rows.as_slice())
            .unwrap_or(&[])
    }

    pub fn tuning_index(&self) -> usize {
        self.tuning.as_ref().map(|t| t.index).unwrap_or(0)
    }

    pub fn tuning_open(&self) -> bool {
        self.tuning.is_some()
    }

    pub fn modal_title(&self) -> String {
        self.modal
            .as_ref()
            .map(|m| m.slug.clone())
            .unwrap_or_default()
    }

    pub fn on_key(&mut self, key: Key) {
        if self.menu_open {
            match key {
                Key::Up => self.menu_index = self.menu_index.saturating_sub(1),
                Key::Down => {
                    if self.menu_index + 1 < MENU.len() {
                        self.menu_index += 1;
                    }
                }
                Key::Enter => self.menu_choose(self.menu_index),
                Key::Char('?') => {
                    self.show_help = true;
                }
                Key::Char('q') | Key::Esc => {
                    self.aborted = true;
                }
                _ => {}
            }
            return;
        }
        if self.show_help {
            if matches!(key, Key::Esc | Key::Enter | Key::Char('?')) {
                self.show_help = false;
            }
            return;
        }
        if self.filter_mode {
            match key {
                Key::Esc => {
                    self.filter.clear();
                    self.filter_mode = false;
                    self.clamp_selection();
                }
                Key::Enter => {
                    self.filter_mode = false;
                }
                Key::Backspace => {
                    self.filter.pop();
                    self.clamp_selection();
                }
                Key::Char(c) => {
                    self.filter.push(c);
                    self.clamp_selection();
                }
                _ => {}
            }
            return;
        }
        if self.tuning.is_some() {
            // typed-number editing for the focused field
            if self.tuning_editing() {
                if let Some(t) = self.tuning.as_mut() {
                    match key {
                        Key::Char(c) => {
                            if let Some(buf) = t.editing.as_mut() {
                                buf.push(c);
                            }
                        }
                        Key::Backspace => {
                            if let Some(buf) = t.editing.as_mut() {
                                buf.pop();
                            }
                        }
                        Key::Enter => {
                            if let Some(buf) = t.editing.take() {
                                let r = &mut t.rows[t.index];
                                if r.is_hybrid() {
                                    // typed ref: store it and mark nonzero
                                    // so value_display/diff_flag pick it up
                                    r.text = buf;
                                    r.value = 1;
                                } else if r.is_text() {
                                    r.text = buf;
                                } else {
                                    let v: u32 = buf.parse().unwrap_or(0);
                                    if r.is_enum() {
                                        // severity rows don't take numbers
                                    } else if v == 0 {
                                        // typing 0 means infinity — numeric fields
                                        r.value = TuneRow::INFINITE;
                                    } else {
                                        r.value = v.min(r.max());
                                    }
                                }
                            }
                        }
                        Key::Esc => {
                            t.editing = None;
                        }
                        _ => {}
                    }
                }
                return;
            }
            match key {
                Key::Up | Key::Down | Key::Left | Key::Right | Key::Char('d') | Key::Tab => {
                    if let Some(t) = self.tuning.as_mut() {
                        match key {
                            Key::Up => t.index = t.index.saturating_sub(1),
                            Key::Down => {
                                if t.index < t.confirm_row() {
                                    t.index += 1;
                                }
                            }
                            Key::Right => {
                                let r = &mut t.rows[t.index];
                                if r.is_enum() {
                                    // 0 = default(all), 1..=6 = severities, wrap
                                    r.value = (r.value + 1) % (r.max() + 1);
                                } else if r.is_infinite() {
                                    // past the top wraps back to 1
                                    r.value = 1;
                                } else if r.value < r.max() {
                                    r.value += 1;
                                }
                            }
                            Key::Left => {
                                let r = &mut t.rows[t.index];
                                if r.is_enum() {
                                    let m = r.max();
                                    r.value = if r.value == 0 { m } else { r.value - 1 };
                                } else if r.is_infinite() {
                                    r.value = 0;
                                } else if r.value <= 1 {
                                    // below the minimum — including straight
                                    // from the default state — wraps to ∞
                                    r.value = TuneRow::INFINITE;
                                } else {
                                    r.value = r.value.saturating_sub(1);
                                }
                            }
                            Key::Char('d') => t.rows[t.index].value = 0,
                            Key::Tab => t.index = t.confirm_row(),
                            _ => {}
                        }
                    }
                }
                Key::Char('?') => {
                    self.show_help = true;
                }
                Key::Char(c) => {
                    if let Some(t) = self.tuning.as_mut()
                        && !t.rows[t.index].is_enum()
                    {
                        // typing jumps straight into the editor (digits for
                        // numbers, anything for text/hybrid rows)
                        let r = &t.rows[t.index];
                        if c.is_ascii_digit() || r.is_text() || r.is_hybrid() {
                            t.editing = Some(c.to_string());
                        }
                    }
                }
                Key::Enter => {
                    let starts = self.tuning.as_ref().is_some_and(|t| t.on_confirm());
                    if starts && self.export_mode {
                        let tuning = self.tuning.take().expect("tuning checked above");
                        let mut flags = String::new();
                        for r in &tuning.rows {
                            if let Some(f) = r.export_filter_flag() {
                                flags.push_str(f);
                                flags.push(' ');
                            }
                            if let Some(fmt) = r.export_format() {
                                flags.push_str(&format!("--format {fmt} "));
                            }
                            if let Some(sev) = r.severity() {
                                flags.push_str(&format!("--min-severity {sev} "));
                            }
                            if r.kind == TuneKind::Concurrency
                                && let Some(v) = r.emit()
                            {
                                flags.push_str(&format!("--concurrency {v} "));
                            }
                            if r.force_on() {
                                flags.push_str("--force ");
                            }
                            if r.is_text() && !r.text.is_empty() {
                                flags.push_str(&format!("--{} {} ", r.label(), r.text));
                            }
                        }
                        let flags = flags.trim_end().to_string();
                        self.selected = Some(Selection {
                            raw_flags: Some(flags),
                            command: self.run_command.clone(),
                            ..Selection::empty()
                        });
                    } else if starts {
                        let tuning = self.tuning.take().expect("tuning checked above");
                        let pending = self.pending.take().expect("pending set with tuning");
                        let val = |k: TuneKind| {
                            tuning
                                .rows
                                .iter()
                                .find(|r| r.kind == k)
                                .and_then(|r| r.emit())
                        };
                        let sev = tuning
                            .rows
                            .iter()
                            .find(|r| r.kind == TuneKind::MinSeverity)
                            .and_then(|r| r.severity());
                        let diff = tuning
                            .rows
                            .iter()
                            .find(|r| r.kind == TuneKind::Diff)
                            .and_then(|r| r.diff_flag());
                        let reinv = tuning.rows.iter().any(|r| r.reinvestigate_on());
                        let force = tuning.rows.iter().any(|r| r.force_on());
                        let filter_text = tuning
                            .rows
                            .iter()
                            .find(|r| r.kind == TuneKind::Filter)
                            .filter(|r| !r.text.is_empty())
                            .map(|r| r.text.clone());
                        self.selected = Some(Selection {
                            provider: pending.provider,
                            model_id: pending.model_id,
                            model_name: pending.model_name,
                            thinking: pending.thinking,
                            concurrency: val(TuneKind::Concurrency),
                            batch_size: val(TuneKind::BatchSize),
                            limit: val(TuneKind::Limit),
                            min_severity: sev,
                            max_cost_usd: val(TuneKind::MaxCostUsd),
                            diff,
                            reinvestigate: reinv,
                            force,
                            filter_text,
                            raw_flags: None,
                            command: self.run_command.clone(),
                        });
                    } else if let Some(t) = self.tuning.as_mut()
                        && !t.rows[t.index].is_enum()
                    {
                        // open typed editing on the focused field
                        let r = &t.rows[t.index];
                        let preload = if r.is_text() || r.is_hybrid() {
                            r.text.clone()
                        } else if r.value == TuneRow::INFINITE {
                            "0".to_string() // 0 re-commits as infinity
                        } else if r.value > 0 {
                            r.value.to_string()
                        } else {
                            String::new()
                        };
                        t.editing = Some(preload);
                    }
                }
                Key::Esc => {
                    // back one step: reopen thinking with the prior choice
                    self.tuning = None;
                    self.open_modal();
                }
                _ => {}
            }
            return;
        }
        if let Some(modal) = self.modal.as_mut() {
            match key {
                Key::Up => modal.index = modal.index.saturating_sub(1),
                Key::Down => {
                    if modal.index < modal.none_row() {
                        modal.index += 1;
                    }
                }
                Key::Enter => {
                    let modal = self.modal.take().expect("modal checked above");
                    let (provider, model_id) = modal
                        .slug
                        .split_once('/')
                        .map(|(p, m)| (p.to_string(), m.to_string()))
                        .unwrap_or((modal.slug.clone(), String::new()));
                    let thinking = if modal.is_none() {
                        None
                    } else {
                        Some(modal.rows[modal.index].clone())
                    };
                    self.last_thinking = modal.index;
                    let pending = PendingSel {
                        provider,
                        model_id,
                        model_name: self.current_model().and_then(|m| m.entry.name.clone()),
                        thinking,
                    };
                    if self.tuning_enabled {
                        let rows = default_tuning_rows(self.for_command.as_deref());
                        self.pending = Some(pending);
                        self.tuning = Some(TuningModal {
                            rows,
                            index: 0,
                            editing: None,
                        });
                    } else {
                        self.selected = Some(Selection {
                            provider: pending.provider,
                            model_id: pending.model_id,
                            model_name: pending.model_name,
                            thinking: pending.thinking,
                            concurrency: None,
                            batch_size: None,
                            limit: None,
                            min_severity: None,
                            max_cost_usd: None,
                            diff: None,
                            reinvestigate: false,
                            force: false,
                            filter_text: None,
                            raw_flags: None,
                            command: None,
                        });
                    }
                }
                Key::Char('?') => {
                    self.show_help = true;
                }
                Key::Esc | Key::Left | Key::Right | Key::Tab => {
                    self.modal = None;
                }
                _ => {}
            }
            return;
        }
        match key {
            Key::Char('q') => {
                self.aborted = true;
            }
            Key::Char('?') => {
                self.show_help = true;
            }
            Key::Char('/') => {
                self.filter_mode = true;
            }
            Key::Up => self.move_up(),
            Key::Down => self.move_down(),
            Key::Tab => self.switch_pane(),
            Key::Right => {
                if self.focus == Focus::Providers {
                    self.switch_pane();
                } else {
                    self.open_modal();
                }
            }
            Key::Left => {
                if self.focus == Focus::Models {
                    self.switch_pane();
                }
            }
            Key::Enter => match self.focus {
                Focus::Providers => self.switch_pane(),
                Focus::Models => self.open_modal(),
            },
            Key::Esc => {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.clamp_selection();
                } else {
                    self.aborted = true;
                }
            }
            _ => {}
        }
    }

    fn move_up(&mut self) {
        match self.focus {
            Focus::Providers => {
                let vis = self.visible_provider_indices();
                if let Some(pos) = vis.iter().position(|&i| i == self.prov_index)
                    && pos > 0
                {
                    self.prov_index = vis[pos - 1];
                    self.model_index = 0;
                }
            }
            Focus::Models => {
                self.model_index = self.model_index.saturating_sub(1);
            }
        }
    }

    fn move_down(&mut self) {
        match self.focus {
            Focus::Providers => {
                let vis = self.visible_provider_indices();
                if let Some(pos) = vis.iter().position(|&i| i == self.prov_index)
                    && pos + 1 < vis.len()
                {
                    self.prov_index = vis[pos + 1];
                    self.model_index = 0;
                }
            }
            Focus::Models => {
                if let Some(p) = self.current_provider()
                    && self.model_index + 1 < p.models.len()
                {
                    self.model_index += 1;
                }
            }
        }
    }

    fn switch_pane(&mut self) {
        self.focus = match self.focus {
            Focus::Providers => Focus::Models,
            Focus::Models => Focus::Providers,
        };
    }

    fn open_modal(&mut self) {
        let Some(provider) = self.current_provider() else {
            return;
        };
        let Some(model) = provider.models.get(self.model_index) else {
            return;
        };
        let slug = model.slug(&provider.name);
        let mut rows: Vec<String> = model
            .thinking_levels()
            .into_iter()
            .filter(|l| *l != "off") // synthesized below, always first
            .map(str::to_string)
            .collect();
        // "off" is always the top row: no thinking. No settings-default
        // preselection — index 0 (off) is the neutral starting point.
        rows.insert(0, "off".to_string());
        let mut index = 0;
        // Returning from a later step restores the exact prior selection.
        if self.last_thinking > 0 && self.last_thinking < rows.len() {
            index = self.last_thinking;
        }
        self.modal = Some(Modal { slug, rows, index });
    }

    fn clamp_selection(&mut self) {
        let vis = self.visible_provider_indices();
        if vis.is_empty() {
            return;
        }
        if !vis.contains(&self.prov_index) {
            self.prov_index = vis[0];
            self.model_index = 0;
        }
        if let Some(p) = self.current_provider()
            && self.model_index >= p.models.len()
        {
            self.model_index = p.models.len().saturating_sub(1);
        }
    }
}

/// Tuning always starts neutral (0 = flag omitted, deepsec's default applies).
/// The end user chooses every value; the picker never presets them.
fn default_tuning_rows(for_command: Option<&str>) -> Vec<TuneRow> {
    let row = |kind| TuneRow {
        kind,
        value: 0,
        text: String::new(),
    };
    // Flag surface per subcommand (verified against deepsec 2.3.5 --help):
    //   init/setup:      --concurrency only
    //   process/revalidate: --concurrency --batch-size --limit
    match for_command {
        Some("export") => vec![
            row(TuneKind::ExportFilter),
            row(TuneKind::ExportFormat),
            row(TuneKind::MinSeverity),
            TuneRow {
                kind: TuneKind::Out,
                value: 0,
                text: String::new(),
            },
        ],
        Some("enrich") => vec![
            row(TuneKind::Concurrency),
            row(TuneKind::MinSeverity),
            row(TuneKind::Force),
            TuneRow {
                kind: TuneKind::Filter,
                value: 0,
                text: String::new(),
            },
        ],
        Some("init") | Some("setup") => {
            vec![row(TuneKind::Concurrency), row(TuneKind::MaxCostUsd)]
        }
        Some("revalidate") => vec![
            row(TuneKind::Concurrency),
            row(TuneKind::BatchSize),
            row(TuneKind::Limit),
            row(TuneKind::MinSeverity),
            row(TuneKind::Force),
            TuneRow {
                kind: TuneKind::Filter,
                value: 0,
                text: String::new(),
            },
        ],
        Some("process") => vec![
            row(TuneKind::Concurrency),
            row(TuneKind::BatchSize),
            row(TuneKind::Limit),
            row(TuneKind::Diff),
            row(TuneKind::Reinvestigate),
        ],
        _ => vec![
            row(TuneKind::Concurrency),
            row(TuneKind::BatchSize),
            row(TuneKind::Limit),
        ],
    }
}

pub fn run_tui(
    cfg: Config,
    format: &str,
    for_command: Option<String>,
    menu: bool,
) -> Result<i32, String> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    use crossterm::execute;
    use crossterm::terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    };
    use ratatui::backend::CrosstermBackend;
    use std::io::stderr;

    let mut app = App::new(cfg, matches!(format, "deepsec" | "human"));
    if menu {
        app.enable_menu();
    }
    app.set_for_command(for_command);
    // Render on stderr so command substitution can capture the selection on
    // stdout while the TUI stays visible on the user's terminal (fzf pattern).
    enable_raw_mode().map_err(|e| e.to_string())?;
    execute!(stderr(), EnterAlternateScreen).map_err(|e| e.to_string())?;
    let backend = CrosstermBackend::new(stderr());
    let mut terminal = ratatui::Terminal::new(backend).map_err(|e| e.to_string())?;
    // NOTE: any stdout printing must happen AFTER ratatui::restore() below —
    // text printed while the alternate screen is active is discarded on restore.
    let result = (|| -> Result<Option<Selection>, String> {
        loop {
            terminal
                .draw(|frame| crate::ui::render(&app, frame))
                .map_err(|e| e.to_string())?;
            let ev = event::read().map_err(|e| e.to_string())?;
            let key = match ev {
                Event::Key(k) => {
                    if k.kind != KeyEventKind::Press {
                        continue;
                    }
                    match (k.code, k.modifiers) {
                        (KeyCode::Char('c'), m) if m.contains(KeyModifiers::CONTROL) => {
                            app.aborted = true;
                            break;
                        }
                        (KeyCode::Up, _) => Key::Up,
                        (KeyCode::Down, _) => Key::Down,
                        (KeyCode::Tab, _) => Key::Tab,
                        (KeyCode::Left, _) => Key::Left,
                        (KeyCode::Right, _) => Key::Right,
                        (KeyCode::Enter, _) => Key::Enter,
                        (KeyCode::Esc, _) => Key::Esc,
                        (KeyCode::Backspace, _) => Key::Backspace,
                        (KeyCode::Char(c), _) => Key::Char(c),
                        _ => continue,
                    }
                }
                _ => continue,
            };
            app.on_key(key);
            if let Some(selection) = app.selected.take() {
                return Ok(Some(selection));
            }
            if app.aborted {
                return Ok(None);
            }
        }
        Ok(None)
    })();
    execute!(stderr(), LeaveAlternateScreen).map_err(|e| e.to_string())?;
    disable_raw_mode().map_err(|e| e.to_string())?;
    execute!(stderr(), crossterm::cursor::Show).map_err(|e| e.to_string())?;
    match result {
        Ok(Some(selection)) => {
            // Menu mode: deepsec-tui executes deepsec itself. Print-mode
            // (--for / command substitution) stays print-only.
            if let Some(command) = &selection.command {
                let mut args = String::new();
                if !selection.provider.is_empty() {
                    args = crate::output::format_selection(&selection, "deepsec")
                        .trim()
                        .to_string();
                } else if let Some(flags) = &selection.raw_flags {
                    args = flags.clone();
                }
                println!("\u{276f} deepsec {command} {args}");
                let mut cmd = std::process::Command::new("deepsec");
                cmd.arg(command);
                for a in args.split_whitespace() {
                    cmd.arg(a);
                }
                // Workspace commands must run from the workspace root.
                let ws_needed = matches!(
                    command.as_str(),
                    "process"
                        | "revalidate"
                        | "export"
                        | "report"
                        | "status"
                        | "metrics"
                        | "triage"
                        | "enrich"
                        | "scan"
                );
                if ws_needed
                    && !std::path::Path::new("deepsec.config.ts").exists()
                    && std::path::Path::new(".deepsec/deepsec.config.ts").exists()
                {
                    cmd.current_dir(".deepsec");
                }
                let status = cmd
                    .status()
                    .map_err(|e| format!("failed to run deepsec: {e}"))?;
                return Ok(status.code().unwrap_or(0));
            }
            print!("{}", crate::output::format_selection(&selection, format));
            Ok(0)
        }
        Ok(None) => Ok(1),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Source, load};

    fn fixture_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            r#"{"providers": {
                "alpha": {"models": [
                    {"id": "a1", "name": "Alpha One", "reasoning": true,
                     "thinkingLevelMap": {"low": null, "high": "hi", "max": "mx"}},
                    {"id": "a2"}
                ]},
                "beta": {"models": [{"id": "b1"}]}
            }}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"defaultThinkingLevel": "max", "defaultModel": "alpha/a1"}"#,
        )
        .unwrap();
        let app = App::new(load(dir.path()).unwrap(), false);
        (dir, app)
    }

    #[test]
    fn default_model_preselected() {
        let (_t, app) = fixture_app();
        assert_eq!(app.current_provider().unwrap().name, "alpha");
        assert_eq!(app.current_model().unwrap().entry.id, "a1");
        assert_eq!(app.focus, Focus::Models);
    }

    #[test]
    fn default_model_bare_id_resolves() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            r#"{"providers": {
                "alpha": {"models": [{"id": "a1"}]},
                "beta": {"models": [{"id": "shared"}, {"id": "b2"}]}
            }}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"defaultModel": "b2"}"#,
        )
        .unwrap();
        let app = App::new(load(dir.path()).unwrap(), false);
        assert_eq!(app.current_provider().unwrap().name, "beta");
        assert_eq!(app.current_model().unwrap().entry.id, "b2");
        assert_eq!(app.focus, Focus::Models);
    }

    #[test]
    fn default_model_ambiguous_bare_id_no_preselect() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            r#"{"providers": {
                "alpha": {"models": [{"id": "shared"}]},
                "beta": {"models": [{"id": "shared"}]}
            }}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"defaultModel": "shared"}"#,
        )
        .unwrap();
        let app = App::new(load(dir.path()).unwrap(), false);
        assert_eq!(
            app.focus,
            Focus::Providers,
            "ambiguous bare id must not preselect"
        );
    }

    #[test]
    fn default_model_with_suffix_and_unknown_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            r#"{"providers": {"alpha": {"models": [{"id": "a1"}, {"id": "a2"}]}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"defaultModel": "alpha/a2:max"}"#,
        )
        .unwrap();
        let app = App::new(load(dir.path()).unwrap(), false);
        assert_eq!(app.current_model().unwrap().entry.id, "a2");

        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"defaultModel": "nowhere/x1"}"#,
        )
        .unwrap();
        let app = App::new(load(dir.path()).unwrap(), false);
        assert_eq!(app.focus, Focus::Providers, "unknown default ignored");

        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"defaultModel": "a1:notalevel"}"#,
        )
        .unwrap();
        let app = App::new(load(dir.path()).unwrap(), false);
        assert_eq!(
            app.focus,
            Focus::Providers,
            "invalid thinking suffix means unknown default"
        );
    }

    #[test]
    fn full_flow_select_with_thinking() {
        let (_t, mut app) = fixture_app();
        app.on_key(Key::Enter); // open modal on preselected a1
        // no default preselection: "off" (first row) is the start
        assert_eq!(app.modal_rows()[app.modal_index()], "off");
        // rows: off, minimal, medium (low excluded by null), high, max
        for _ in 0..4 {
            app.on_key(Key::Down); // down to max
        }
        assert_eq!(app.modal_rows()[app.modal_index()], "max");
        app.on_key(Key::Enter); // confirm chosen level
        let sel = app.selected.expect("selection made");
        assert_eq!(sel.provider, "alpha");
        assert_eq!(sel.model_id, "a1");
        assert_eq!(sel.thinking.as_deref(), Some("max"));
    }

    #[test]
    fn off_is_first_row_and_selects_without_thinking() {
        let (_t, mut app) = fixture_app();
        app.on_key(Key::Enter); // open modal
        // "off" is the FIRST row, above every real level
        assert_eq!(app.modal_rows()[0], "off");
        app.on_key(Key::Enter); // accept off
        let sel = app.selected.unwrap();
        assert_eq!(sel.thinking, None);
    }

    #[test]
    fn model_without_levels_still_selectable() {
        let (_t, mut app) = fixture_app();
        app.on_key(Key::Down); // a1 -> a2
        assert_eq!(app.current_model().unwrap().entry.id, "a2");
        app.on_key(Key::Enter);
        assert_eq!(app.modal_rows(), vec!["off"]); // only "off", no levels
        assert_eq!(app.modal_index(), 0);
        app.on_key(Key::Enter);
        let sel = app.selected.unwrap();
        assert_eq!(sel.model_id, "a2");
        assert_eq!(sel.thinking, None);
    }

    #[test]
    fn filter_narrows_and_clamps() {
        let (_t, mut app) = fixture_app();
        app.on_key(Key::Char('/'));
        assert!(app.filter_mode);
        app.on_key(Key::Char('b'));
        app.on_key(Key::Char('1'));
        assert_eq!(app.visible_provider_indices().len(), 1);
        assert_eq!(app.current_provider().unwrap().name, "beta");
        app.on_key(Key::Enter); // leave filter mode
        // focus is Models (default model preselected); Enter opens the modal
        app.on_key(Key::Enter);
        assert_eq!(app.modal_title(), "beta/b1");
    }

    #[test]
    fn esc_clears_filter_then_aborts() {
        let (_t, mut app) = fixture_app();
        app.on_key(Key::Char('/'));
        app.on_key(Key::Char('z'));
        app.on_key(Key::Esc); // clears filter
        assert!(!app.filter_mode);
        assert!(app.filter.is_empty());
        assert!(!app.aborted);
        app.on_key(Key::Esc); // aborts
        assert!(app.aborted);
    }

    #[test]
    fn q_aborts_only_outside_filter() {
        let (_t, mut app) = fixture_app();
        app.on_key(Key::Char('/'));
        app.on_key(Key::Char('q'));
        assert!(!app.aborted);
        assert_eq!(app.filter, "q");
        app.on_key(Key::Esc);
        app.on_key(Key::Char('q'));
        assert!(app.aborted);
    }

    #[test]
    fn provider_navigation_resets_model_index() {
        let (_t, mut app) = fixture_app();
        app.on_key(Key::Left); // focus providers
        app.on_key(Key::Down); // alpha -> beta
        assert_eq!(app.current_provider().unwrap().name, "beta");
        assert_eq!(app.model_index(), 0);
    }

    #[test]
    fn modal_esc_returns_to_models() {
        let (_t, mut app) = fixture_app();
        app.on_key(Key::Enter); // open modal
        assert!(!app.modal_rows().is_empty());
        app.on_key(Key::Esc);
        assert!(app.modal_rows().is_empty());
        assert_eq!(app.current_model().unwrap().entry.id, "a1");
    }

    fn tuning_fixture_app(provider: &str, model: &str) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            format!(
                r#"{{"providers": {{"{provider}": {{"models": [
                    {{"id": "{model}", "reasoning": true,
                     "thinkingLevelMap": {{"high": "hi", "max": "mx"}}}}]}}}}}}"#
            ),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            format!(r#"{{"defaultThinkingLevel": "max", "defaultModel": "{provider}/{model}"}}"#),
        )
        .unwrap();
        let app = App::new(load(dir.path()).unwrap(), true);
        (dir, app)
    }

    #[test]
    fn tuning_starts_neutral_user_sets_values() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Enter); // open thinking modal (off preselected)
        for _ in 0..5 {
            app.on_key(Key::Down);
        } // choose max
        app.on_key(Key::Enter); // accept -> tuning opens
        assert!(app.tuning_open());
        let rows = app.tuning_rows();
        assert_eq!(rows[0].label(), "concurrency");
        assert_eq!(rows[0].value, 0, "no presets — user always chooses");
        assert_eq!(rows[1].value, 0);
        assert_eq!(rows[2].value, 0);
        app.on_key(Key::Right);
        app.on_key(Key::Right);
        app.on_key(Key::Tab); // jump to the start row
        app.on_key(Key::Enter); // confirm with concurrency = 2
        let sel = app.selected.expect("selection");
        assert_eq!(sel.concurrency, Some(2));
        assert_eq!(sel.batch_size, None);
        assert_eq!(sel.limit, None);
        assert_eq!(
            sel.thinking.as_deref(),
            Some("max"),
            "chosen level flows through"
        );
    }

    #[test]
    fn tuning_non_glm_defaults_empty() {
        let (_t, mut app) = tuning_fixture_app("commandcode", "deepseek-v4-flash");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        assert!(app.tuning_open());
        assert_eq!(app.tuning_rows()[0].value, 0);
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert_eq!(sel.concurrency, None);
    }

    #[test]
    fn tuning_adjust_and_reset() {
        let (_t, mut app) = tuning_fixture_app("commandcode", "deepseek-v4-flash");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        // focus batch-size row, raise to 3, then 'd' resets, then set 2
        app.on_key(Key::Down);
        app.on_key(Key::Right);
        app.on_key(Key::Right);
        app.on_key(Key::Right);
        assert_eq!(app.tuning_rows()[1].value, 3);
        app.on_key(Key::Char('d'));
        assert_eq!(app.tuning_rows()[1].value, 0);
        app.on_key(Key::Right);
        app.on_key(Key::Right);
        // limit row up by one
        app.on_key(Key::Down);
        app.on_key(Key::Right);
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert_eq!(sel.batch_size, Some(2));
        assert_eq!(sel.limit, Some(1));
        assert_eq!(sel.concurrency, None);
    }

    #[test]
    fn tuning_esc_goes_back_to_thinking_and_restores_choice() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        // pick "high" (row 0 of levels: high, max) instead of default max
        app.on_key(Key::Enter); // thinking modal
        app.on_key(Key::Enter); // accept current -> tuning
        assert!(app.tuning_open());
        app.on_key(Key::Esc); // back
        assert!(!app.tuning_open(), "tuning closed");
        assert!(app.selected.is_none(), "nothing launched");
        assert!(!app.modal_rows().is_empty(), "thinking modal restored");
        assert_eq!(app.step(), crate::app::Step::Thinking);
        // forward again: tuning reopens without losing the model
        app.on_key(Key::Enter);
        assert!(app.tuning_open());
    }

    #[test]
    fn tuning_disabled_keeps_old_flow() {
        let (_t, app) = tuning_fixture_app("zai", "glm-5.3");
        // rebuild with tuning disabled
        let cfg = load(_t.path()).unwrap();
        let mut app2 = App::new(cfg, false);
        app2.on_key(Key::Enter);
        app2.on_key(Key::Enter);
        assert!(!app2.tuning_open());
        let sel = app2.selected.expect("selection without tuning step");
        assert_eq!(sel.concurrency, None);
        drop(app);
    }

    #[test]
    fn tuning_fields_match_target_command() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.set_for_command(Some("init".into()));
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        assert_eq!(
            app.tuning_rows().len(),
            2,
            "init: concurrency + max-cost-usd"
        );
        assert_eq!(app.tuning_rows()[0].label(), "concurrency");
        assert_eq!(app.tuning_rows()[1].label(), "max-cost-usd");

        let (_t2, mut app2) = tuning_fixture_app("zai", "glm-5.3");
        app2.set_for_command(Some("revalidate".into()));
        app2.on_key(Key::Enter);
        app2.on_key(Key::Enter);
        assert_eq!(
            app2.tuning_rows().len(),
            6,
            "revalidate: + batch-size, limit, min-severity, force, filter"
        );
        assert_eq!(app2.tuning_rows()[3].label(), "min-severity");

        let (_t4, mut app4) = tuning_fixture_app("zai", "glm-5.3");
        app4.set_for_command(Some("process".into()));
        app4.on_key(Key::Enter);
        app4.on_key(Key::Enter);
        assert_eq!(
            app4.tuning_rows().len(),
            5,
            "process adds diff + reinvestigate"
        );
        assert_eq!(app4.tuning_rows()[3].label(), "diff");
        assert_eq!(app4.tuning_rows()[4].label(), "reinvestigate");
        for _ in 0..3 {
            app4.on_key(Key::Down);
        }
        app4.on_key(Key::Right);
        assert_eq!(
            app4.tuning_rows()[3].diff_flag(),
            Some("--diff HEAD~1".to_string())
        );
        app4.on_key(Key::Right);
        assert_eq!(
            app4.tuning_rows()[3].diff_flag(),
            Some("--diff-staged".to_string())
        );
        app4.on_key(Key::Down);
        app4.on_key(Key::Right);
        assert!(app4.tuning_rows()[4].reinvestigate_on());
        app4.on_key(Key::Tab);
        app4.on_key(Key::Enter);
        let sel = app4.selected.expect("selection");
        assert_eq!(sel.diff, Some("--diff-staged".to_string()));
        assert!(sel.reinvestigate);

        let (_t3, mut app3) = tuning_fixture_app("zai", "glm-5.3");
        app3.on_key(Key::Enter);
        app3.on_key(Key::Enter);
        assert_eq!(
            app3.tuning_rows().len(),
            3,
            "no --for: full set (direct use)"
        );
    }

    #[test]
    fn enter_on_field_opens_editor_not_start() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        // Enter on a value row must open the editor, NOT start deepsec
        app.on_key(Key::Enter);
        assert!(app.tuning_open());
        assert!(app.tuning_editing(), "editor opened on focused field");
        assert!(app.selected.is_none(), "no selection — nothing started");
        // digits type; Esc cancels the edit, keeping old value
        app.on_key(Key::Char('7'));
        app.on_key(Key::Esc);
        assert!(!app.tuning_editing());
        assert_eq!(app.tuning_rows()[0].value, 0);
        // still open: only Tab/Enter on the start row confirms
        assert!(app.tuning_open());
    }

    #[test]
    fn editor_digits_commit_exact_value() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        app.on_key(Key::Enter); // editor on concurrency
        app.on_key(Key::Char('2'));
        app.on_key(Key::Enter); // commit "2"
        assert_eq!(app.tuning_rows()[0].value, 2);
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert_eq!(sel.concurrency, Some(2));
    }

    #[test]
    fn help_overlay_toggles_in_all_states() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Char('?'));
        assert!(app.help_open());
        app.on_key(Key::Esc); // closes help only
        assert!(!app.help_open());
        assert!(!app.aborted);
        app.on_key(Key::Enter); // thinking modal
        app.on_key(Key::Char('?'));
        assert!(app.help_open());
        app.on_key(Key::Enter); // any key closes
        assert!(!app.help_open());
        assert!(!app.modal_rows().is_empty(), "still in thinking modal");
        app.on_key(Key::Enter); // -> tuning
        app.on_key(Key::Char('?'));
        assert!(app.help_open());
    }

    #[test]
    fn default_display_shows_real_defaults() {
        let c = TuneRow {
            kind: TuneKind::Concurrency,
            value: 0,
            text: String::new(),
        };
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        assert_eq!(
            c.default_display(),
            (cores.saturating_sub(1)).max(1).to_string()
        );
        assert_eq!(
            TuneRow {
                kind: TuneKind::BatchSize,
                value: 0,
                text: String::new(),
            }
            .default_display(),
            "5"
        );
        assert_eq!(
            TuneRow {
                kind: TuneKind::Limit,
                value: 0,
                text: String::new(),
            }
            .default_display(),
            "all"
        );
    }

    #[test]
    fn editor_zero_means_infinity() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        // editor on concurrency; type 0 -> infinity
        app.on_key(Key::Enter);
        app.on_key(Key::Char('0'));
        app.on_key(Key::Enter);
        assert!(app.tuning_rows()[0].is_infinite());
        // down to limit (row 2, past batch-size); editor 0 -> infinity (all files)
        app.on_key(Key::Down);
        app.on_key(Key::Down);
        app.on_key(Key::Enter);
        app.on_key(Key::Char('0'));
        app.on_key(Key::Enter);
        assert!(app.tuning_rows()[2].is_infinite());
        // start: concurrency emits 1000, limit omitted (all)
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert_eq!(sel.concurrency, Some(1000));
        assert_eq!(sel.limit, None);
        assert_eq!(sel.batch_size, None);
    }

    #[test]
    fn batch_size_zero_means_infinity_too() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        app.on_key(Key::Down); // batch-size
        app.on_key(Key::Enter); // editor
        app.on_key(Key::Char('0'));
        app.on_key(Key::Enter);
        assert!(app.tuning_rows()[1].is_infinite());
        // start: batch-size infinity emits the unbounded sentinel
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert_eq!(sel.batch_size, Some(100_000));
    }

    #[test]
    fn left_from_infinity_returns_to_default() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        app.on_key(Key::Char('0'));
        app.on_key(Key::Enter);
        assert!(app.tuning_rows()[0].is_infinite());
        app.on_key(Key::Left);
        assert_eq!(app.tuning_rows()[0].value, 0);
    }

    #[test]
    fn left_below_one_wraps_to_infinity_ring() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        let row = app.tuning_rows()[0].value;
        assert_eq!(row, 0);
        app.on_key(Key::Left); // default (0) -> infinity directly
        assert!(
            app.tuning_rows()[0].is_infinite(),
            "left from default wraps to ∞"
        );
        app.on_key(Key::Left); // infinity -> default
        assert_eq!(app.tuning_rows()[0].value, 0);
        app.on_key(Key::Right); // 0 -> 1
        assert_eq!(app.tuning_rows()[0].value, 1);
        app.on_key(Key::Left); // 1 -> infinity
        assert!(app.tuning_rows()[0].is_infinite());
        app.on_key(Key::Right); // infinity -> 1 (wrap back)
        assert_eq!(app.tuning_rows()[0].value, 1);
        app.on_key(Key::Left); // 1 -> infinity
        app.on_key(Key::Left); // infinity -> default
        assert_eq!(app.tuning_rows()[0].value, 0);
    }

    #[test]
    fn typing_digit_opens_editor_directly() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.on_key(Key::Enter);
        app.on_key(Key::Enter);
        // type 0 straight on the concurrency field: editor opens preseeded
        app.on_key(Key::Char('0'));
        assert!(app.tuning_editing());
        assert_eq!(app.tuning_edit_buf(), "0");
        app.on_key(Key::Enter); // commit -> infinity
        assert!(app.tuning_rows()[0].is_infinite());
        // and a normal digit works the same way on batch-size
        app.on_key(Key::Down);
        app.on_key(Key::Char('4'));
        assert!(app.tuning_editing());
        assert_eq!(app.tuning_edit_buf(), "4");
        app.on_key(Key::Enter);
        assert_eq!(app.tuning_rows()[1].value, 4);
    }

    #[test]
    fn menu_direct_command_selects_immediately() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.enable_menu();
        assert!(app.menu_open());
        // "status" is entry index 8 (after triage was removed)
        for _ in 0..8 {
            app.on_key(Key::Down);
        }
        app.on_key(Key::Enter);
        assert!(!app.menu_open());
        assert_eq!(app.run_command.as_deref(), Some("status"));
        let sel = app.selected.expect("direct command selected");
        assert_eq!(sel.command.as_deref(), Some("status"));
        assert_eq!(sel.raw_flags, None);
    }

    #[test]
    fn menu_wizard_command_sets_for_command() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.enable_menu();
        for _ in 0..2 {
            app.on_key(Key::Down); // -> process
        }
        app.on_key(Key::Enter);
        assert!(!app.menu_open());
        assert_eq!(app.run_command.as_deref(), Some("process"));
        assert!(
            app.selected.is_none(),
            "wizard begins, nothing selected yet"
        );
    }

    #[test]
    fn menu_export_opens_settings_directly() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.enable_menu();
        for _ in 0..4 {
            app.on_key(Key::Down); // -> export
        }
        app.on_key(Key::Enter);
        assert!(!app.menu_open());
        assert_eq!(app.run_command.as_deref(), Some("export"));
        assert!(app.tuning_open(), "settings flow, no model step");
        assert_eq!(app.tuning_rows().len(), 4);
    }

    #[test]
    fn menu_enrich_settings_rows_and_flags() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.enable_menu();
        for _ in 0..5 {
            app.on_key(Key::Down); // -> enrich
        }
        app.on_key(Key::Enter);
        assert!(app.tuning_open());
        let labels: Vec<&str> = app.tuning_rows().iter().map(|r| r.label()).collect();
        assert_eq!(
            labels,
            vec!["concurrency", "min-severity", "force", "filter"]
        );
        // set concurrency 2 via editor, severity HIGH, filter src/Api
        app.on_key(Key::Char('2'));
        app.on_key(Key::Enter);
        app.on_key(Key::Down);
        for _ in 0..2 {
            app.on_key(Key::Right); // CRITICAL -> HIGH
        }
        app.on_key(Key::Down);
        app.on_key(Key::Down); // skip the force row to filter
        app.on_key(Key::Enter); // editor on filter
        app.on_key(Key::Backspace); // drop "all"? text starts empty; ensure empty
        for c in "src/Api".chars() {
            app.on_key(Key::Char(c));
        }
        app.on_key(Key::Enter);
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert_eq!(
            sel.raw_flags.as_deref(),
            Some("--concurrency 2 --min-severity HIGH --filter src/Api")
        );
    }

    #[test]
    fn value_display_uses_default_wording() {
        let r = TuneRow {
            kind: TuneKind::Concurrency,
            value: 0,
            text: String::new(),
        };
        assert!(r.value_display().starts_with("default ("));
    }

    #[test]
    fn revalidate_force_row_toggles_and_emits() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.set_for_command(Some("revalidate".into()));
        app.on_key(Key::Enter); // thinking modal
        for _ in 0..5 {
            app.on_key(Key::Down);
        } // max
        app.on_key(Key::Enter); // -> tuning
        let labels: Vec<&str> = app.tuning_rows().iter().map(|r| r.label()).collect();
        assert_eq!(
            labels,
            vec![
                "concurrency",
                "batch-size",
                "limit",
                "min-severity",
                "force",
                "filter"
            ]
        );
        assert!(!app.tuning_rows()[4].force_on());
        for _ in 0..4 {
            app.on_key(Key::Down);
        }
        app.on_key(Key::Right); // toggle on
        assert!(app.tuning_rows()[4].force_on());
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert!(sel.force);
    }

    #[test]
    fn diff_row_accepts_typed_ref() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.set_for_command(Some("process".into()));
        app.on_key(Key::Enter); // thinking
        for _ in 0..5 {
            app.on_key(Key::Down);
        }
        app.on_key(Key::Enter); // -> tuning
        for _ in 0..3 {
            app.on_key(Key::Down);
        } // diff row
        // typing HEAD~22 jumps into the editor
        for c in "HEAD~22".chars() {
            app.on_key(Key::Char(c));
        }
        assert!(app.tuning_editing());
        assert_eq!(app.tuning_edit_buf(), "HEAD~22");
        app.on_key(Key::Enter); // commit
        assert_eq!(app.tuning_rows()[3].value_display(), "ref: HEAD~22");
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert_eq!(sel.diff, Some("--diff HEAD~22".to_string()));
    }

    #[test]
    fn revalidate_filter_row_emits() {
        let (_t, mut app) = tuning_fixture_app("zai", "glm-5.3");
        app.set_for_command(Some("revalidate".into()));
        app.on_key(Key::Enter); // thinking
        for _ in 0..5 {
            app.on_key(Key::Down);
        }
        app.on_key(Key::Enter); // -> tuning
        let labels: Vec<&str> = app.tuning_rows().iter().map(|r| r.label()).collect();
        assert_eq!(
            labels,
            vec![
                "concurrency",
                "batch-size",
                "limit",
                "min-severity",
                "force",
                "filter"
            ]
        );
        for _ in 0..5 {
            app.on_key(Key::Down);
        } // filter row
        for c in "app/".chars() {
            app.on_key(Key::Char(c));
        }
        app.on_key(Key::Enter); // commit text
        app.on_key(Key::Tab);
        app.on_key(Key::Enter);
        let sel = app.selected.expect("selection");
        assert_eq!(sel.filter_text.as_deref(), Some("app/"));
    }

    #[test]
    fn reasoning_flag_and_source_exposed() {
        let (_t, app) = fixture_app();
        let m = app.current_model().unwrap();
        assert!(m.is_reasoning());
        assert_eq!(m.source, Source::UserFile);
    }
}
