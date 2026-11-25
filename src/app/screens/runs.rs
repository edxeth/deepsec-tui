//! Past runs (DESIGN.md §8.9): the run records of the current project,
//! newest first, and the resume of an unfinished process or revalidate run.
//!
//! Records are read off the UI thread. A run recorded as running is called
//! running only while its pid is alive and belongs to a deepsec process on
//! this host; otherwise it is unfinished and can be resumed. A resume never
//! starts anything: it opens the Review (or the model step) with run-id set.

use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;

use super::models::smart_match;
use crate::app::ctx::Ctx;
use crate::app::draft::{Draft, ModelChoice};
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::launch::{RunLife, run_life};
use crate::app::screen::{Action, Msg, Screen};
use crate::deepsec::{CommandId, ThinkingLevel};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, width};
use crate::ui::theme::Theme;
use crate::ui::time::{parse_iso, short_local};
use crate::ui::widgets::{
    Piece, context_clean, draw_empty, draw_lines, filter_context, list_row_clean, pane, pane_marks,
    scroll_offset,
};
use crate::workspace::{self, LoadWarning, RunKind, RunPhase, RunRecord};

/// The state shown in the State column.
#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Done,
    Failed,
    Running,
    Unfinished,
    /// Recorded as running on another host (cleaned host name).
    Elsewhere(String),
    /// A phase deepsec-tui does not know, or none (cleaned text).
    Unknown(String),
}

/// One run, with every text from the record already cleaned.
#[derive(Clone, Debug)]
struct RunRow {
    /// The record file it was read from.
    path: std::path::PathBuf,
    /// The id exactly as in the record (for --run-id).
    raw_id: String,
    id: String,
    kind: Option<RunKind>,
    kind_text: String,
    resumable: bool,
    state: State,
    pid: Option<u64>,
    hostname: Option<String>,
    started: Option<i64>,
    ended: Option<i64>,
    files: Option<f64>,
    /// Missing in the record: the theme's dash is drawn.
    outcome: Option<String>,
    cost: Option<f64>,
    /// processorConfig.model as recorded (only compared with the catalog).
    raw_model: Option<String>,
    model: Option<String>,
    /// processorConfig.modelConfig.thinkingLevel, cleaned.
    thinking: Option<String>,
}

struct Loaded {
    result: Result<(Vec<RunRow>, Vec<LoadWarning>), String>,
}

pub struct RunsScreen {
    project: Option<String>,
    rows: Vec<RunRow>,
    /// Records that could not be read: (file name, reason), cleaned; the
    /// help lists them.
    unreadable: Vec<(String, String)>,
    loading: bool,
    error: Option<String>,
    cursor: usize,
    filter: String,
    typing: bool,
    page: usize,
}

impl RunsScreen {
    /// Opened from Home (past runs row) for ctx.workspace and ctx.project.
    /// To prepare a resume, push super::review::ReviewScreen::new(draft, ctx)
    /// or super::form::FormScreen::new(draft, ctx) with a Draft whose
    /// values hold run-id.
    pub fn new(ctx: &Ctx) -> Self {
        RunsScreen {
            project: ctx.project.clone(),
            rows: Vec::new(),
            unreadable: Vec::new(),
            loading: false,
            error: None,
            cursor: 0,
            filter: String::new(),
            typing: false,
            page: 10,
        }
    }

    fn matches(&self, r: &RunRow) -> bool {
        self.filter.is_empty()
            || [
                r.id.as_str(),
                r.kind_text.as_str(),
                state_word(&r.state),
                r.model.as_deref().unwrap_or(""),
            ]
            .iter()
            .any(|h| smart_match(h, &self.filter))
    }

    fn visible(&self) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|&i| self.matches(&self.rows[i]))
            .collect()
    }

    fn selected(&self) -> Option<&RunRow> {
        self.visible()
            .contains(&self.cursor)
            .then(|| &self.rows[self.cursor])
    }

    fn snap_cursor(&mut self) {
        let vis = self.visible();
        if !vis.contains(&self.cursor)
            && let Some(&first) = vis.first()
        {
            self.cursor = first;
        }
    }

    fn move_cursor(&mut self, ev: &KeyEvent) {
        let vis = self.visible();
        let Some(n) = nav(ev) else { return };
        let pos = vis.iter().position(|&i| i == self.cursor).unwrap_or(0);
        if let Some(&i) = vis.get(apply_nav(pos, vis.len(), self.page, n)) {
            self.cursor = i;
        }
    }

    /// r or enter on the selected run.
    fn resume(&self, ctx: &Ctx) -> Action {
        let Some(row) = self.selected() else {
            return Action::None;
        };
        if !row.resumable {
            return match (&row.state, &row.kind) {
                (State::Done, _) => {
                    Action::note("This run is finished; there is nothing to resume.")
                }
                (State::Failed, Some(RunKind::Scan)) => super::start_command(CommandId::Scan, ctx),
                _ => Action::note(format!(
                    "deepsec can resume only unfinished process and revalidate runs; this is a {} run.",
                    row.kind_text
                )),
            };
        }
        // The process may have started or ended since the list was read.
        if row.state != State::Failed {
            match run_life(row.pid, row.hostname.as_deref()) {
                RunLife::Alive => {
                    return Action::warn(
                        "This run is still going in another terminal. Resume works once it stops.",
                    );
                }
                RunLife::Elsewhere(host) => {
                    return Action::warn(format!(
                        "This run is recorded as running on {}; deepsec-tui cannot check that machine. Resume it there.",
                        clean_line(&host, ctx.theme.ascii)
                    ));
                }
                RunLife::Dead => {}
            }
        }
        let command = match row.kind {
            Some(RunKind::Process) => CommandId::Process,
            Some(RunKind::Revalidate) => CommandId::Revalidate,
            _ => return Action::None,
        };
        if !is_plain_word(&row.raw_id) {
            return Action::err(format!(
                "The run id {} has characters deepsec cannot take; resume it by hand.",
                row.id
            ));
        }
        let Some(project) = self.project.clone() else {
            return Action::None;
        };
        let Some(cfg) = ctx.config() else {
            return Action::Push(Box::new(super::error::ErrorScreen::pi(ctx, true)));
        };
        let mut draft = Draft::new(command);
        draft.values.insert("run-id".into(), row.raw_id.clone());
        draft.values.insert("project-id".into(), project);
        draft.thinking = row.thinking.as_deref().and_then(ThinkingLevel::parse);
        let model = row.raw_model.as_deref().and_then(|m| {
            let (prov, id) = m.split_once('/')?;
            let p = cfg.providers.iter().find(|p| p.name == prov)?;
            let e = p.models.iter().find(|x| x.entry.id == id)?;
            Some(ModelChoice {
                provider: p.name.clone(),
                id: e.entry.id.clone(),
                name: e.entry.name.clone(),
            })
        });
        match model {
            Some(m) => {
                draft.model = Some(m);
                // The resumed run pins its provider like a new one.
                draft.sync_provider_pin(crate::app::launch::config_sets_ai_route(ctx));
                Action::Push(Box::new(super::review::ReviewScreen::new(draft, ctx)))
            }
            None => {
                let why = match &row.model {
                    Some(m) => format!("Model {m} of this run is not in your Pi config; pick one."),
                    None => "This run names no model; pick one.".to_string(),
                };
                Action::Batch(vec![
                    Action::Push(super::first_step(draft, ctx)),
                    Action::warn(why),
                ])
            }
        }
    }

    fn header_spans(&self, t: &Theme, wide: bool, run_w: usize) -> Vec<Piece> {
        let h = |s: String| Piece::new(clean_line(&s, t.ascii), t.dim());
        let mut s = vec![
            h(left("Started", 14, t)),
            h(left("Command", 12, t)),
            h(left("State", 14, t)),
        ];
        if wide {
            s.push(h(right("Files", 9, t)));
        }
        s.push(h(right("Outcome", 12, t)));
        s.push(h(right("Cost", 9, t)));
        if wide {
            s.push(Piece::raw("  "));
            s.push(h(left("Model", MODEL_W, t)));
            s.push(Piece::raw("  "));
            s.push(h(left("Run id", run_w, t)));
        }
        s
    }

    fn row_spans(&self, r: &RunRow, t: &Theme, wide: bool, run_w: usize) -> Vec<Piece> {
        let cl = |s: String| Piece::raw(clean_line(&s, t.ascii));
        let dash = t.g.dash;
        let started = r
            .started
            .and_then(short_local)
            .unwrap_or_else(|| dash.to_string());
        let (glyph, style) = state_look(&r.state, t);
        let word = state_word(&r.state);
        let mut s = vec![
            cl(left(&started, 14, t)),
            cl(left(&r.kind_text, 12, t)),
            Piece::new(glyph, style),
            Piece::raw(" "),
            cl(left(word, 12, t)),
        ];
        if wide {
            s.push(cl(right(&count(r.files, dash), 9, t)));
        }
        s.push(cl(right(r.outcome.as_deref().unwrap_or(dash), 12, t)));
        s.push(cl(right(&cost_text(r), 9, t)));
        if wide {
            let model = r.model.as_deref().unwrap_or(dash);
            s.push(Piece::raw("  "));
            s.push(cl(left_mid(model, MODEL_W, t)));
            s.push(Piece::raw("  "));
            s.push(cl(left_mid(&r.id, run_w, t)));
        }
        s
    }
}

const MODEL_W: usize = 22;
/// Started + Command + State + Files + Outcome + Cost + 2 gaps + Model + gap.
const WIDE_FIXED: usize = 14 + 12 + 14 + 9 + 12 + 9 + 2 + MODEL_W + 2;

fn left(text: &str, cells: usize, t: &Theme) -> String {
    let v = fit(text, cells.saturating_sub(2), Fit::End, t);
    format!("{v}{}", " ".repeat(cells.saturating_sub(width(&v))))
}

fn left_mid(text: &str, cells: usize, t: &Theme) -> String {
    let v = fit(text, cells, Fit::Mid, t);
    format!("{v}{}", " ".repeat(cells.saturating_sub(width(&v))))
}

fn right(text: &str, cells: usize, t: &Theme) -> String {
    let v = fit(text, cells.saturating_sub(1), Fit::End, t);
    format!("{}{v}", " ".repeat(cells.saturating_sub(width(&v))))
}

fn state_word(s: &State) -> &str {
    match s {
        State::Done => "done",
        State::Failed => "failed",
        State::Running | State::Elsewhere(_) => "running",
        State::Unfinished => "unfinished",
        State::Unknown(p) => p,
    }
}

fn state_look(s: &State, t: &Theme) -> (&'static str, Style) {
    match s {
        State::Done => (t.g.ok, t.ok()),
        State::Failed => (t.g.err, t.err()),
        State::Running | State::Elsewhere(_) => (t.g.running, t.fill()),
        State::Unfinished => (t.g.unfinished, t.warn()),
        State::Unknown(_) => ("?", t.text()),
    }
}

/// A count from the record, or the dash when it is missing.
fn count(n: Option<f64>, dash: &str) -> String {
    match n {
        Some(v) if v.is_finite() && v >= 0.0 => format!("{}", v.round() as u64),
        _ => dash.to_string(),
    }
}

/// DESIGN.md §8.9: a scan costs nothing; a missing cost is unknown, never $0.
fn cost_text(r: &RunRow) -> String {
    match r.cost {
        Some(c) if c.is_finite() && c >= 0.0 => format!("${c:.2}"),
        _ if r.kind == Some(RunKind::Scan) => "free".into(),
        _ => "unknown".into(),
    }
}

fn duration_text(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

/// A run id deepsec takes as one argument: printable ASCII, no spaces.
fn is_plain_word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic())
}

// ------------------------------------------------------------------ time

/// The start time from a run id (YYYYMMDDHHMMSS in UTC, then '-').
fn time_from_run_id(id: &str) -> Option<i64> {
    let ts = id.get(..14)?;
    if !ts.bytes().all(|c| c.is_ascii_digit()) || id.as_bytes().get(14) != Some(&b'-') {
        return None;
    }
    parse_iso(&format!(
        "{}-{}-{}T{}:{}:{}Z",
        &ts[0..4],
        &ts[4..6],
        &ts[6..8],
        &ts[8..10],
        &ts[10..12],
        &ts[12..14]
    ))
}

// --------------------------------------------------------------- loading

/// processorConfig.modelConfig.thinkingLevel; the reader does not keep it.
fn thinking_of(data_root: &Path, path: &Path) -> Option<String> {
    let v: serde_json::Value =
        serde_json::from_slice(&workspace::read_record(data_root, path).ok()?).ok()?;
    v.pointer("/processorConfig/modelConfig/thinkingLevel")?
        .as_str()
        .map(String::from)
}

fn to_row(r: RunRecord, data_root: &Path, ascii: bool) -> RunRow {
    let c = |s: &str| clean_line(s, ascii).into_string();
    let resumable = r.resumable();
    let state = match &r.phase {
        Some(RunPhase::Done) => State::Done,
        Some(RunPhase::Error) => State::Failed,
        Some(RunPhase::Running) => match run_life(r.pid, r.hostname.as_deref()) {
            RunLife::Alive => State::Running,
            RunLife::Dead => State::Unfinished,
            RunLife::Elsewhere(h) => State::Elsewhere(c(&h)),
        },
        Some(RunPhase::Other(p)) => State::Unknown(c(p)),
        None => State::Unknown("unknown".into()),
    };
    let s = &r.stats;
    let (files, outcome) = match &r.kind {
        Some(RunKind::Scan) => (
            s.files_scanned,
            s.candidates_found
                .map(|n| format!("{} spots", count(Some(n), "?"))),
        ),
        Some(RunKind::Revalidate) => (
            None,
            s.findings_revalidated
                .map(|n| format!("{} checked", count(Some(n), "?"))),
        ),
        _ => (
            s.files_processed,
            s.findings_count
                .map(|n| format!("{} new", count(Some(n), "?"))),
        ),
    };
    let started = r
        .created_at
        .as_deref()
        .and_then(parse_iso)
        .or_else(|| time_from_run_id(&r.run_id));
    RunRow {
        id: c(&r.run_id),
        kind_text: r.kind.as_ref().map_or("unknown".into(), |k| c(k.as_str())),
        kind: r.kind.clone(),
        resumable,
        state,
        pid: r.pid,
        hostname: r.hostname.clone(),
        started,
        ended: r.completed_at.as_deref().and_then(parse_iso),
        files,
        outcome,
        cost: r.cost_usd(),
        model: r.model.as_deref().map(c),
        raw_model: r.model.clone(),
        thinking: thinking_of(data_root, &r.record_path).map(|t| c(&t)),
        path: r.record_path.clone(),
        raw_id: r.run_id,
    }
}

fn load(
    ws: &workspace::Workspace,
    project: &str,
    ascii: bool,
) -> Result<(Vec<RunRow>, Vec<LoadWarning>), String> {
    let list = workspace::list_runs(ws, project).map_err(|e| e.to_string())?;
    let rows = list
        .runs
        .into_iter()
        .map(|r| to_row(r, &ws.data_root, ascii))
        .collect();
    Ok((rows, list.warnings))
}

impl Screen for RunsScreen {
    fn title(&self) -> String {
        "Past runs".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.typing {
            // DESIGN.md §5: the filter's type-mode hints.
            return vec![KeyId::Keep, KeyId::Clear, KeyId::F1Help];
        }
        let act = match self.selected() {
            Some(r) if !r.resumable && r.state == State::Failed => KeyId::Run,
            _ => KeyId::Resume,
        };
        // DESIGN.md §5 hint priority: help, move, resume / runs again,
        // back, filter, quit. enter does what r does (quiet_keys).
        vec![KeyId::Move, act, KeyId::Back, KeyId::Filter, KeyId::Quit]
    }

    fn quiet_keys(&self) -> Vec<KeyId> {
        if self.typing {
            Vec::new()
        } else {
            vec![KeyId::Open]
        }
    }

    fn key_help(&self, key: KeyId) -> Option<&'static str> {
        match key {
            KeyId::Resume => Some(
                "Prepare a resume of the selected run on the review screen. Nothing runs before you confirm there. enter does the same.",
            ),
            KeyId::Run => Some(
                "Run the selected command again: its review screen opens first. enter does the same.",
            ),
            _ => None,
        }
    }

    fn typing(&self) -> bool {
        self.typing
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        let (Some(ws), Some(project)) = (ctx.workspace.clone(), self.project.clone()) else {
            return Action::None;
        };
        self.loading = true;
        let ascii = ctx.theme.ascii;
        Action::spawn(move |r| {
            r.send(Loaded {
                result: load(&ws, &project, ascii),
            });
        })
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let Ok(m) = msg.downcast::<Loaded>() else {
            return Action::None;
        };
        self.loading = false;
        match m.result {
            Err(e) => {
                self.error = Some(clean_line(&e, ctx.theme.ascii).into_string());
                Action::None
            }
            Ok((rows, warnings)) => {
                // A warning about a record that is not in the list means the
                // record could not be read at all.
                let mut unreadable = Vec::new();
                for w in &warnings {
                    let name = w
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if !rows.iter().any(|r| r.path == w.path) {
                        unreadable.push((
                            clean_line(&name, ctx.theme.ascii).into_string(),
                            clean_line(&w.message, ctx.theme.ascii).into_string(),
                        ));
                    }
                }
                self.rows = rows;
                self.unreadable = unreadable;
                self.cursor = 0;
                match self.unreadable.len() {
                    0 => Action::None,
                    n => Action::warn(format!(
                        "{n} run record{} could not be read and {} not listed. ? lists {}.",
                        if n == 1 { "" } else { "s" },
                        if n == 1 { "is" } else { "are" },
                        if n == 1 { "it" } else { "them" },
                    )),
                }
            }
        }
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        match key {
            KeyId::Move => {
                self.move_cursor(ev);
                Action::None
            }
            KeyId::Resume | KeyId::Run | KeyId::Open => self.resume(ctx),
            KeyId::Filter => {
                self.typing = true;
                Action::None
            }
            KeyId::Back if !self.filter.is_empty() => {
                self.filter.clear();
                Action::None
            }
            KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn on_text(&mut self, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match ev.code {
            KeyCode::Esc => {
                self.filter.clear();
                self.typing = false;
            }
            KeyCode::Enter => self.typing = false,
            KeyCode::Backspace => {
                self.filter.pop();
                self.snap_cursor();
            }
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                self.move_cursor(ev)
            }
            KeyCode::Char(c) => {
                self.filter.push(c);
                self.snap_cursor();
            }
            _ => {}
        }
        Action::None
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let project = self
            .project
            .as_deref()
            .map(|p| fit(&clean_line(p, t.ascii), 24, Fit::Mid, t));
        let title = match &project {
            Some(p) => format!("Past runs of {p}"),
            None => "Past runs".into(),
        };
        let total = self.rows.len();
        let vis = self.visible();
        let right_text = if self.loading || self.error.is_some() || project.is_none() {
            String::new()
        } else if self.filter.is_empty() {
            format!("{total} run{}", if total == 1 { "" } else { "s" })
        } else {
            format!("{} of {total} match", vis.len())
        };
        let block = pane(
            t,
            clean_line(&title, t.ascii),
            Some(clean_line(&right_text, t.ascii)),
            true,
        );
        let inner = block.inner(area);
        let empty = |f: &mut Frame, block, lines| {
            f.render_widget(block, area);
            draw_empty(f, inner, lines);
        };
        if ctx.workspace.is_none() || project.is_none() {
            return empty(
                f,
                block,
                vec![
                    Line::raw("No project selected."),
                    Line::raw("Pick one with p on Home."),
                ],
            );
        }
        if self.loading {
            return empty(
                f,
                block,
                vec![Line::raw(format!("Reading run records{}", t.g.ellipsis))],
            );
        }
        if let Some(e) = &self.error {
            let w = inner.width as usize;
            let mut lines = vec![Line::raw("Could not read the run records.")];
            lines.extend(crate::ui::text::wrap(e, w, 0).into_iter().map(Line::raw));
            return empty(f, block, lines);
        }
        if total == 0 {
            return empty(
                f,
                block,
                vec![
                    Line::raw("No runs yet."),
                    Line::raw("Run scan or process from Home."),
                ],
            );
        }
        if vis.is_empty() {
            return empty(
                f,
                block,
                vec![
                    Line::raw(format!(
                        "No runs match \"{}\".",
                        clean_line(&self.filter, t.ascii)
                    )),
                    Line::raw("esc clears the filter."),
                ],
            );
        }
        // Rows use the cells from b+1 (cursor) to one cell before the right
        // border (DESIGN.md §6 Row columns), as in every other list.
        let rows_area = Rect::new(
            area.x + 1,
            area.y + 1,
            area.width.saturating_sub(3),
            area.height.saturating_sub(2),
        );
        let cells = rows_area.width as usize;
        let wide = ctx.wide();
        let run_w = cells.saturating_sub(3 + WIDE_FIXED).max(1);
        let h = (rows_area.height as usize).saturating_sub(1);
        self.page = h.max(1);
        let cur = vis.iter().position(|&i| i == self.cursor).unwrap_or(0);
        let off = scroll_offset(cur, vis.len(), h);
        let below = vis.len().saturating_sub(off + h);
        let mut lines = vec![list_row_clean(
            t,
            false,
            true,
            None,
            self.header_spans(t, wide, run_w),
            cells,
        )];
        for &i in vis.iter().skip(off).take(h) {
            let spans = self.row_spans(&self.rows[i], t, wide, run_w);
            lines.push(list_row_clean(
                t,
                i == self.cursor,
                true,
                None,
                spans,
                cells,
            ));
        }
        f.render_widget(pane_marks(block, t, true, off, below), area);
        draw_lines(f, rows_area, lines);
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        if self.typing || !self.filter.is_empty() {
            let vis = self.visible().len();
            return filter_context(t, &self.filter, vis, self.rows.len(), "runs");
        }
        let Some(r) = self.selected() else {
            return Line::default();
        };
        let wide = ctx.wide();
        let mut parts = vec![format!("run {}", r.id)];
        if let Some(m) = &r.model {
            parts.push(match &r.thinking {
                Some(l) => format!("{m} {} {l}", t.g.dot),
                None => m.clone(),
            });
        }
        let action = match &r.state {
            State::Running => Some("still running in another terminal".to_string()),
            State::Elsewhere(h) => Some(format!("running on {h}")),
            _ if r.resumable => Some("r resumes".to_string()),
            State::Failed if r.kind == Some(RunKind::Scan) => Some("r runs it again".to_string()),
            _ => None,
        };
        parts.extend(action);
        if !wide && let Some(n) = r.files {
            parts.push(format!("{} files", count(Some(n), "?")));
        }
        if let (Some(a), Some(b)) = (r.started, r.ended) {
            parts.push(format!("took {}", duration_text(b - a)));
        }
        // Parts that do not fit are dropped whole from the end (DESIGN.md §6).
        let parts = parts
            .into_iter()
            .map(|p| vec![Piece::raw(clean_line(&p, t.ascii))])
            .collect();
        context_clean(parts, t, ctx.size.0)
    }

    fn help_extra(&self, ctx: &Ctx) -> Vec<(String, Vec<(String, String)>)> {
        let g = ctx.theme.g;
        let mut out = vec![
            (
                "States".to_string(),
                vec![
                    (g.ok.to_string(), "done: the run finished.".to_string()),
                    (
                        g.unfinished.to_string(),
                        "unfinished: the run stopped before the end; r prepares a resume.".to_string(),
                    ),
                    (
                        g.err.to_string(),
                        "failed: deepsec recorded an error; process and revalidate runs can be resumed.".to_string(),
                    ),
                    (
                        g.running.to_string(),
                        "running: its deepsec process is still alive.".to_string(),
                    ),
                ],
            ),
            (
                "Cost".to_string(),
                vec![(
                    "$".to_string(),
                    "The total deepsec recorded for the run. unknown: deepsec recorded none."
                        .to_string(),
                )],
            ),
        ];
        if !self.unreadable.is_empty() {
            out.push((
                "Records that could not be read".to_string(),
                self.unreadable
                    .iter()
                    .map(|(name, why)| (g.warn.to_string(), format!("{name}: {why}")))
                    .collect(),
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::{Value, json};

    use super::*;
    use crate::app::App;
    use crate::app::ctx::PiState;
    use crate::app::screen::NoteKind;
    use crate::config::{self, Baseline};
    use std::os::unix::fs::OpenOptionsExt;

    const PROC_ID: &str = "20261124131502-a1b2c3d4e5f60718";
    const DONE_ID: &str = "20261124160200-7d6c5b4a39210000";
    const SCAN_ID: &str = "20261123101100-88bb99cc00dd0000";

    struct Fx {
        _tmp: tempfile::TempDir,
        runs: PathBuf,
    }

    fn fixture() -> (Fx, Ctx) {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let agent = root.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(
            agent.join("models.json"),
            r#"{"providers": {"alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions",
                "models": [{"id": "a1", "name": "Alpha One", "reasoning": true}]}}}"#,
        )
        .unwrap();
        std::fs::write(
            agent.join("settings.json"),
            r#"{"defaultModel": "alpha/a1"}"#,
        )
        .unwrap();
        let repo = root.join("repo");
        let data = repo.join(".deepsec/data/web-store");
        std::fs::create_dir_all(data.join("runs")).unwrap();
        std::fs::write(
            repo.join(".deepsec/deepsec.config.ts"),
            "export default { projects: [{ id: \"web-store\", root: \"..\" }] };",
        )
        .unwrap();
        std::fs::write(
            data.join("project.json"),
            r#"{"projectId":"web-store","rootPath":"/x"}"#,
        )
        .unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.start_dir = repo.clone();
        ctx.agent_dir = agent.clone();
        ctx.pi = PiState::from_load(&agent, config::load(&agent, &Baseline::None));
        ctx.workspace = workspace::discover_with_data_root(&repo, None).ok();
        ctx.project = Some("web-store".into());
        (
            Fx {
                _tmp: tmp,
                runs: data.join("runs"),
            },
            ctx,
        )
    }

    fn record(id: &str, kind: &str, phase: &str, created: &str, pid: Option<u32>) -> Value {
        let mut v = json!({
            "runId": id, "projectId": "web-store", "rootPath": "/x", "createdAt": created,
            "type": kind, "phase": phase, "stats": {},
        });
        if let Some(p) = pid {
            v["pid"] = json!(p);
        }
        if kind != "scan" {
            v["processorConfig"] = json!({
                "agentType": "pi", "model": "alpha/a1",
                "modelConfig": {"model": "alpha/a1", "thinkingLevel": "high"},
            });
        }
        v
    }

    fn write(fx: &Fx, v: &Value) {
        let id = v["runId"].as_str().unwrap();
        std::fs::write(fx.runs.join(format!("{id}.json")), v.to_string()).unwrap();
    }

    /// A pid that belonged to a process that has ended (reaped).
    fn dead_pid() -> u32 {
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let pid = c.id();
        c.wait().unwrap();
        pid
    }

    fn open(ctx: Ctx) -> App {
        let s = RunsScreen::new(&ctx);
        let mut app = App::new(ctx, Box::new(s));
        app.wait_jobs();
        app
    }

    fn key(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn render(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    /// The context line: the 1 to 3 rows between the body box and the
    /// hints, joined with spaces (DESIGN.md §4).
    fn context(app: &mut App, w: u16, h: u16) -> String {
        context_of(&render(app, w, h))
    }

    fn context_of(rows: &[String]) -> String {
        let bottom = body_end(rows);
        rows[bottom + 1..rows.len() - 1]
            .iter()
            .map(|r| r.trim_end())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The row of the body box's bottom border.
    fn body_end(rows: &[String]) -> usize {
        rows.iter()
            .rposition(|r| r.starts_with('┗') || r.starts_with('└'))
            .unwrap()
    }

    fn standard(fx: &Fx) {
        let mut done = record(
            DONE_ID,
            "revalidate",
            "done",
            "2026-11-24T16:02:00.000Z",
            Some(1),
        );
        done["completedAt"] = json!("2026-11-24T16:14:30.000Z");
        done["stats"] = json!({"findingsRevalidated": 9, "totalCostUsd": 1.12});
        write(fx, &done);
        let mut p = record(
            PROC_ID,
            "process",
            "running",
            "2026-11-24T13:15:02.000Z",
            Some(dead_pid()),
        );
        p["stats"] = json!({"filesProcessed": 14, "findingsCount": 11, "totalCostUsd": 4.82});
        write(fx, &p);
        let mut s = record(SCAN_ID, "scan", "done", "2026-11-23T10:11:00.000Z", Some(1));
        s["stats"] = json!({"filesScanned": 300, "candidatesFound": 188});
        write(fx, &s);
    }

    // DESIGN.md §8.9: newest first, by the time the run started.
    #[test]
    fn runs_are_listed_newest_first() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.push(context(&mut app, 120, 36));
            key(&mut app, KeyCode::Down);
        }
        for (line, id) in seen.iter().zip([DONE_ID, PROC_ID, SCAN_ID]) {
            assert!(line.contains(&format!("run {id}")), "{line}");
        }
    }

    // A finished run has nothing to resume: r stays on the list and says so.
    #[test]
    fn done_run_offers_no_resume() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs"]);
        assert!(app.note().unwrap().text.contains("nothing to resume"));
        assert!(!context(&mut app, 120, 36).contains("r resumes"));
    }

    // Resume opens the paid-run Review with run-id, the run's model and level and the same project; nothing runs.
    #[test]
    fn unfinished_process_run_resumes_on_review_with_run_id_and_project() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Down);
        assert!(context(&mut app, 120, 36).contains("r resumes"));
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
        let screen = render(&mut app, 200, 50).join("\n");
        assert!(screen.contains(&format!("--run-id {PROC_ID}")), "{screen}");
        assert!(screen.contains("--project-id web-store"), "{screen}");
        assert!(screen.contains("--model alpha/a1"), "{screen}");
        assert!(screen.contains("--thinking-level high"), "{screen}");
    }

    // DESIGN.md §8.11: on a resume the Review's [ Back to settings ] opens the
    // settings of the run, and its context line says so without claiming the user came from there;
    // esc goes back one screen, to Past runs (DESIGN.md §5).
    #[test]
    fn resume_review_back_tells_where_it_leads() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Char('r'));
        let rows = render(&mut app, 120, 36);
        assert!(rows.join("\n").contains("[ Back to settings ]"));
        let ctx_line = context_of(&rows);
        assert!(
            ctx_line.contains("enter opens the settings. Nothing has run."),
            "{ctx_line}"
        );
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.titles(), vec!["Past runs"]);
        key(&mut app, KeyCode::Char('r'));
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.titles(), vec!["Past runs", "Settings"]);
    }

    // A record that says running but whose pid is gone is unfinished and can be resumed.
    #[test]
    fn running_record_with_dead_pid_is_unfinished_and_resumable() {
        let (fx, ctx) = fixture();
        let v = record(
            PROC_ID,
            "revalidate",
            "running",
            "2026-11-24T13:15:02.000Z",
            Some(dead_pid()),
        );
        write(&fx, &v);
        let mut app = open(ctx);
        let screen = render(&mut app, 120, 36).join("\n");
        assert!(screen.contains("unfinished"), "{screen}");
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
    }

    // A running record whose pid is alive and is a deepsec process (this test binary, deepsec_tui-*) is not resumable.
    #[test]
    fn running_record_with_live_deepsec_pid_is_not_resumable() {
        let (fx, ctx) = fixture();
        let v = record(
            PROC_ID,
            "process",
            "running",
            "2026-11-24T13:15:02.000Z",
            Some(std::process::id()),
        );
        write(&fx, &v);
        let mut app = open(ctx);
        let screen = render(&mut app, 120, 36).join("\n");
        assert!(screen.contains("running"), "{screen}");
        assert!(!screen.contains("unfinished"), "{screen}");
        assert!(context(&mut app, 120, 36).contains("still running in another terminal"));
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs"]);
        assert_eq!(app.note().unwrap().kind, NoteKind::Warn);
    }

    // A reused pid (alive, but not deepsec) does not keep a dead run running.
    #[cfg(target_os = "linux")]
    #[test]
    fn running_record_whose_pid_is_another_program_is_unfinished() {
        let (fx, ctx) = fixture();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let v = record(
            PROC_ID,
            "process",
            "running",
            "2026-11-24T13:15:02.000Z",
            Some(child.id()),
        );
        write(&fx, &v);
        let mut app = open(ctx);
        let screen = render(&mut app, 120, 36).join("\n");
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(screen.contains("unfinished"), "{screen}");
    }

    // A run recorded on another host cannot be checked here, so it is not resumed from here.
    #[test]
    fn running_record_from_another_host_is_not_resumable() {
        let (fx, ctx) = fixture();
        let mut v = record(
            PROC_ID,
            "process",
            "running",
            "2026-11-24T13:15:02.000Z",
            Some(dead_pid()),
        );
        v["hostname"] = json!("other-host.invalid");
        write(&fx, &v);
        let mut app = open(ctx);
        assert!(context(&mut app, 120, 36).contains("running on other-host.invalid"));
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs"]);
    }

    // The brief: a cost deepsec did not record is unknown, never $0.
    #[test]
    fn missing_cost_is_unknown_not_zero() {
        let (fx, ctx) = fixture();
        let mut v = record(
            PROC_ID,
            "process",
            "done",
            "2026-11-24T13:15:02.000Z",
            Some(1),
        );
        v["stats"] = json!({"filesProcessed": 0});
        write(&fx, &v);
        let mut app = open(ctx);
        let screen = render(&mut app, 80, 24).join("\n");
        assert!(screen.contains("unknown"), "{screen}");
        assert!(!screen.contains("$0"), "{screen}");
    }

    // DESIGN.md §8.11: a record that cannot be read is reported; the others load.
    #[test]
    fn malformed_record_gives_a_warning_and_the_rest_loads() {
        let (fx, ctx) = fixture();
        standard(&fx);
        std::fs::write(
            fx.runs.join("20261101000000-ffffffffffffffff.json"),
            "{\"runId\": ",
        )
        .unwrap();
        let mut app = open(ctx);
        let note = app.note().expect("a warning").clone();
        assert_eq!(note.kind, NoteKind::Warn);
        assert!(
            note.text.starts_with("1 run record could not be read"),
            "{}",
            note.text
        );
        assert!(render(&mut app, 120, 36)[1].contains("3 runs"));
    }

    // DESIGN.md §5: typing a filter shows 'enter keep   esc clear   F1 help', never '? help'.
    #[test]
    fn filter_typing_shows_filter_hints() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Char('/'));
        let hints = render(&mut app, 80, 24)[23].clone();
        assert!(
            hints.contains("enter keep   esc clear   F1 help"),
            "{hints}"
        );
        assert!(!hints.contains("? help"), "{hints}");
    }

    // DESIGN.md §5 hint priority, Past runs: help, move, resume / runs again, back, filter, quit.
    #[test]
    fn hints_follow_the_priority_table() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Down);
        let hints = render(&mut app, 120, 36)[35].clone();
        assert!(
            hints.contains("? help   ↑↓ move   r resume   esc back   / filter   q quit"),
            "{hints}"
        );
        // enter does what r does; it is not hinted after q quit (screen review #11).
        assert!(hints.trim_end().ends_with("q quit"), "{hints}");
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
    }

    // DESIGN.md §8.11: a run record that cannot be parsed is reported on the context line; the
    // ones that were read are listed and not counted, whatever their file names.
    #[test]
    fn broken_run_record_is_reported_and_the_rest_listed() {
        let (fx, ctx) = fixture();
        standard(&fx);
        std::fs::write(fx.runs.join("broken.json"), "{ not json").unwrap();
        let mut app = open(ctx);
        let line = app.context_text().join(" ");
        assert!(line.contains("1 run record could not be read"), "{line}");
        key(&mut app, KeyCode::Down);
        let rows = render(&mut app, 120, 36).join("\n");
        assert!(rows.contains("revalidate"), "{rows}");
    }

    // DESIGN.md §8.9 empty state.
    #[test]
    fn no_runs_shows_the_empty_state() {
        let (_fx, ctx) = fixture();
        let mut app = open(ctx);
        let screen = render(&mut app, 80, 24).join("\n");
        assert!(screen.contains("No runs yet."), "{screen}");
        assert!(
            screen.contains("Run scan or process from Home."),
            "{screen}"
        );
    }

    // DESIGN.md §4 clip rule and §8.9 columns: nothing cut without the ellipsis, nothing on the border,
    // right-aligned headers end where their values end, and the context line has the full run id.
    #[test]
    fn rows_fit_at_every_size_with_ellipsis_and_full_id_in_context() {
        let long_model = "averyveryverylongprovider/an-extremely-long-model-identifier-9";
        let long_id = "20261124131502-a1b2c3d4e5f60718ffffeeeeddddcccc";
        for (w, h) in [(120u16, 36u16), (100, 30), (80, 24)] {
            let (fx, mut ctx) = fixture();
            let mut v = record(
                long_id,
                "process",
                "error",
                "2026-11-24T13:15:02.000Z",
                Some(1),
            );
            v["processorConfig"]["model"] = json!(long_model);
            v["stats"] = json!({"filesProcessed": 31, "findingsCount": 4, "totalCostUsd": 6.3});
            write(&fx, &v);
            ctx.size = (w, h);
            let mut app = open(ctx);
            let rows = render(&mut app, w, h);
            let (head, row) = (&rows[2], &rows[3]);
            for (y, line) in rows.iter().enumerate().take(body_end(&rows)).skip(2) {
                let cells: Vec<char> = line.chars().collect();
                assert_eq!(cells.len(), w as usize, "row {y} at {w}");
                assert_eq!(cells[0], '┃', "row {y} at {w}: {line}");
                assert_eq!(cells[w as usize - 1], '┃', "row {y} at {w}: {line}");
            }
            let col_end = |line: &str, word: &str| {
                let i = line
                    .find(word)
                    .unwrap_or_else(|| panic!("{word} in {line}"));
                line[..i].chars().count() + word.chars().count()
            };
            assert_eq!(col_end(head, "Outcome"), col_end(row, "4 new"), "{w}");
            assert_eq!(col_end(head, "Cost"), col_end(row, "$6.30"), "{w}");
            if w >= 120 {
                assert!(!row.contains(long_model) && !row.contains(long_id), "{row}");
                assert_eq!(row.matches('…').count(), 2, "{row}");
            }
            let ctx_line = context_of(&rows);
            assert!(ctx_line.contains(&format!("run {long_id}")), "{ctx_line}");
        }
    }

    // The thinking-level reread goes through a bounded, contained
    // read: a FIFO never blocks it and a link to a file outside the data folder is not followed (closure review F16 / audit A3).
    #[test]
    fn thinking_reread_is_bounded_and_stays_in_the_data_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let data = base.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let body = r#"{"processorConfig":{"modelConfig":{"thinkingLevel":"high"}}}"#;
        std::fs::write(data.join("ok.json"), body).unwrap();
        std::fs::write(base.join("outside.json"), body).unwrap();
        std::os::unix::fs::symlink(base.join("outside.json"), data.join("link.json")).unwrap();
        let fifo =
            std::ffi::CString::new(data.join("pipe.json").into_os_string().into_encoded_bytes())
                .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert_eq!(
            thinking_of(&data, &data.join("ok.json")).as_deref(),
            Some("high")
        );
        assert_eq!(thinking_of(&data, &data.join("link.json")), None);
        let (tx, rx) = std::sync::mpsc::channel();
        let (d, p) = (data.clone(), data.join("pipe.json"));
        std::thread::spawn(move || tx.send(thinking_of(&d, &p)).unwrap());
        let got = rx.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(got, Ok(None), "the FIFO read blocked or returned a value");
        // Unblock a stuck reader so the thread ends.
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(data.join("pipe.json"));
    }

    // Times are read as UTC instants (reference: date -u -d <iso> +%s).
    #[test]
    fn iso_times_and_run_ids_give_utc_seconds() {
        assert_eq!(parse_iso("2026-11-24T13:15:02.123Z"), Some(1_795_526_102));
        assert_eq!(parse_iso("2024-02-29T23:59:59Z"), Some(1_709_251_199));
        assert_eq!(parse_iso("2000-01-01T00:00:00+02:00"), Some(946_677_600));
        assert_eq!(parse_iso("2026-11-24 13:15"), None);
        assert_eq!(time_from_run_id(PROC_ID), Some(1_795_526_102));
        assert_eq!(time_from_run_id("not-a-run-id"), None);
    }

    // DESIGN.md §4: the context line has up to 3 rows; a run id longer than one row is shown whole,
    // wrapped, not cut with the ellipsis.
    #[test]
    fn long_run_id_wraps_on_the_context_line() {
        let long_id = format!("20261124131502-{}", "abcdef0123".repeat(12));
        let (fx, mut ctx) = fixture();
        write(
            &fx,
            &record(
                &long_id,
                "process",
                "done",
                "2026-11-24T13:15:02.000Z",
                None,
            ),
        );
        ctx.size = (80, 24);
        let mut app = open(ctx);
        let rows = render(&mut app, 80, 24);
        let bottom = body_end(&rows);
        let joined: String = rows[bottom + 1..23].iter().map(|r| r.trim()).collect();
        assert!(
            joined.contains(&format!("run{long_id}")),
            "{}",
            rows.join("\n")
        );
        assert!(!joined.contains('…'), "{joined}");
    }
}
