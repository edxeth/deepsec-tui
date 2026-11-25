//! Project picker (DESIGN.md §8.2, §8.11). A workspace can hold several
//! projects; the one picked here becomes the current project for every
//! command, the findings browser and past runs.
//!
//! The rows come from ctx.projects at once (ids, code folders, file and run
//! counts that the reader gives cheaply). Whether a code folder still
//! exists, the findings by check result and the last run are read off the
//! UI thread and fill in when ready; the list is usable meanwhile.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::ProjectChosen;
use super::models::smart_match;
use crate::app::ctx::Ctx;
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::screen::{Action, Msg, Screen};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, width, wrap};
use crate::ui::theme::Theme;
use crate::ui::widgets::{
    Piece, context_clean, draw_empty, draw_lines, filter_context, list_row_clean, pane, pane_marks,
    scroll_offset, tilde,
};
use crate::workspace::{self, ProjectSummary, RunRecord, Verdict, Workspace};

/// Column widths of DESIGN.md §8.2.
const ID_W: usize = 24;
const FILES_W: usize = 7;
const FINDINGS_W: usize = 10;
const LAST_W: usize = 26;
/// Cursor, marker, blank: the label starts at b+4 (DESIGN.md §6 Row columns).
const LEAD_W: usize = 3;

/// Findings of one project by check result, in the order of DESIGN.md §3.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FindingCounts {
    total: usize,
    /// (cleaned word, count), only states with a count above zero.
    by_state: Vec<(String, usize)>,
}

/// What the background work found for one project.
#[derive(Clone, Debug)]
enum Stats {
    Pending,
    Ready {
        findings: Result<FindingCounts, String>,
        /// '<kind>, <date>, <state>' (cleaned), None when no run exists.
        last_run: Option<String>,
    },
}

struct Row {
    /// The raw id: handed back to Home and on to --project-id.
    id: String,
    /// The id as drawn (cleaned).
    shown_id: String,
    /// The code folder as drawn (cleaned, ~ for $HOME).
    root: Option<String>,
    /// None until checked off the UI thread.
    root_missing: Option<bool>,
    not_scanned: bool,
    files: usize,
    runs: usize,
    stats: Stats,
}

impl Row {
    fn new(p: &ProjectSummary, ascii: bool) -> Self {
        Row {
            id: p.id.clone(),
            shown_id: clean_line(&p.id, ascii).into_string(),
            root: p
                .root_path
                .as_deref()
                .map(|r| clean_line(&tilde(r), ascii).into_string()),
            root_missing: None,
            not_scanned: p.not_scanned_yet(),
            files: p.file_record_count,
            runs: p.run_count,
            stats: Stats::Pending,
        }
    }

    fn last_run(&self) -> Option<&str> {
        match &self.stats {
            Stats::Ready { last_run, .. } => last_run.as_deref(),
            Stats::Pending => None,
        }
    }
}

/// The project list, read here when Home has not loaded it yet.
struct ListLoaded(Result<Vec<ProjectSummary>, String>);

/// Which code folders no longer exist: (id, missing).
struct RootsChecked(Vec<(String, bool)>);

struct StatsLoaded {
    id: String,
    findings: Result<FindingCounts, String>,
    last_run: Option<String>,
}

pub struct ProjectsScreen {
    rows: Vec<Row>,
    /// Index into rows.
    cursor: usize,
    filter: String,
    typing: bool,
    /// The project list is being read (Home had not loaded it).
    listing: bool,
    list_error: Option<String>,
    page: usize,
}

impl ProjectsScreen {
    /// Opened from Home with p. To pick a project, return
    /// Action::PopWith(Box::new(super::ProjectChosen(id))); Home makes it
    /// current and says so.
    pub fn new(ctx: &Ctx) -> Self {
        let mut s = ProjectsScreen {
            rows: Vec::new(),
            cursor: 0,
            filter: String::new(),
            typing: false,
            listing: ctx.projects.is_empty() && ctx.workspace.is_some(),
            list_error: None,
            page: 10,
        };
        s.set_rows(&ctx.projects, ctx);
        s
    }

    fn set_rows(&mut self, projects: &[ProjectSummary], ctx: &Ctx) {
        let ascii = ctx.theme.ascii;
        self.rows = projects.iter().map(|p| Row::new(p, ascii)).collect();
        self.cursor = ctx
            .project
            .as_deref()
            .and_then(|cur| self.rows.iter().position(|r| r.id == cur))
            .unwrap_or(0);
    }

    fn matches(&self, r: &Row) -> bool {
        self.filter.is_empty()
            || smart_match(&r.shown_id, &self.filter)
            || r.root
                .as_deref()
                .is_some_and(|p| smart_match(p, &self.filter))
    }

    /// Indices of the rows the filter keeps.
    fn visible(&self) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|&i| self.matches(&self.rows[i]))
            .collect()
    }

    /// The row under the cursor, when the filter shows it.
    fn selected(&self) -> Option<&Row> {
        self.rows.get(self.cursor).filter(|r| self.matches(r))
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

    fn pick(&self) -> Action {
        match self.selected() {
            Some(r) => Action::PopWith(Box::new(ProjectChosen(r.id.clone()))),
            None => Action::None,
        }
    }

    /// The workspace folder as drawn.
    fn workspace_name(ctx: &Ctx) -> Option<String> {
        ctx.workspace
            .as_ref()
            .map(|w| clean_line(&tilde(&w.dir), ctx.theme.ascii).into_string())
    }

    fn header(&self, t: &Theme, wide: bool, cells: usize) -> Line<'static> {
        let mut s = " ".repeat(LEAD_W);
        s.push_str(&left("Project", ID_W, t));
        if wide {
            let folder_w = folder_width(cells);
            s.push_str("  ");
            s.push_str(&left("Code folder", folder_w, t));
            s.push(' ');
        } else {
            s.push(' ');
        }
        s.push_str(&right("Files", FILES_W));
        s.push_str(&right("Findings", FINDINGS_W));
        s.push_str("  ");
        s.push_str("Last run");
        Line::styled(s, t.dim())
    }

    fn row_line(&self, i: usize, ctx: &Ctx, wide: bool, cells: usize) -> Line<'static> {
        let t = &ctx.theme;
        let cl = |s: &str| clean_line(s, t.ascii);
        let r = &self.rows[i];
        let current = ctx.project.as_deref() == Some(r.id.as_str());
        let marker = current.then(|| Piece::new(t.g.changed, t.strong()));
        let mut p = vec![Piece::raw(cl(&left(
            &fit(&r.shown_id, ID_W, Fit::Mid, t),
            ID_W,
            t,
        )))];
        let missing = r.root_missing == Some(true);
        if wide {
            let folder_w = folder_width(cells);
            p.push(Piece::raw("  "));
            match (&r.root, missing) {
                (Some(root), true) => {
                    p.push(Piece::new(t.g.warn, t.warn()));
                    p.push(Piece::raw(" "));
                    let w = folder_w.saturating_sub(2);
                    p.push(Piece::raw(cl(&left(&fit(root, w, Fit::Mid, t), w, t))));
                }
                (Some(root), false) => p.push(Piece::raw(cl(&left(
                    &fit(root, folder_w, Fit::Mid, t),
                    folder_w,
                    t,
                )))),
                (None, _) => p.push(Piece::raw(cl(&left("unknown", folder_w, t)))),
            }
            p.push(Piece::raw(" "));
        } else {
            p.push(Piece::raw(" "));
        }
        p.push(count_piece(Some(Ok(r.files)), FILES_W, t));
        let findings = match &r.stats {
            Stats::Pending => None,
            Stats::Ready { findings, .. } => Some(findings.as_ref().map(|c| c.total)),
        };
        p.push(count_piece(findings, FINDINGS_W, t));
        p.push(Piece::raw("  "));
        let last_w = if wide {
            LAST_W
        } else {
            cells.saturating_sub(LEAD_W + ID_W + 1 + FILES_W + FINDINGS_W + 2 + 1)
        };
        if missing && !wide {
            p.push(Piece::new(t.g.warn, t.warn()));
            p.push(Piece::raw(" "));
            let w = last_w.saturating_sub(2);
            p.push(Piece::raw(cl(&left("code folder missing", w, t))));
        } else if r.not_scanned {
            p.push(Piece::raw(cl(&left("not scanned yet", last_w, t))));
        } else {
            match &r.stats {
                Stats::Pending => p.push(Piece::new(cl(&left(t.g.ellipsis, last_w, t)), t.dim())),
                Stats::Ready { last_run, .. } => match last_run {
                    Some(l) => p.push(Piece::raw(cl(&left(
                        &fit(l, last_w, Fit::End, t),
                        last_w,
                        t,
                    )))),
                    None => p.push(Piece::raw(cl(&left("never run", last_w, t)))),
                },
            }
        }
        // DESIGN.md §6 Row columns and §10: the shared row helper reverses
        // the selected row and takes the colour off its markers.
        list_row_clean(t, i == self.cursor, true, marker, p, cells)
    }

    /// Context parts of the selected row, in priority order (DESIGN.md §6).
    fn parts(&self, r: &Row, t: &Theme) -> Vec<Vec<Piece>> {
        let cl = |s: &str| Piece::raw(clean_line(s, t.ascii));
        let mut parts = vec![vec![cl(&r.shown_id)]];
        match (&r.root, r.root_missing) {
            (Some(root), Some(true)) => parts.push(vec![
                Piece::new(t.g.warn, t.warn()),
                cl(&format!(" {root} no longer exists")),
            ]),
            (Some(root), _) => parts.push(vec![cl(root)]),
            (None, _) => parts.push(vec![Piece::raw("code folder unknown")]),
        }
        if r.not_scanned {
            parts.push(vec![Piece::raw("not scanned yet")]);
        } else if let Stats::Ready { .. } = r.stats {
            let text = match r.last_run() {
                Some(l) => format!("last run {l}"),
                None => "never run".to_string(),
            };
            parts.push(vec![cl(&text)]);
        }
        parts.push(vec![cl(&plural(r.runs, "run", "runs"))]);
        if let Stats::Ready { findings, .. } = &r.stats {
            let text = match findings {
                Ok(c) if c.total == 0 => "no findings".to_string(),
                Ok(c) => {
                    let states: Vec<String> = c
                        .by_state
                        .iter()
                        .map(|(word, n)| format!("{n} {word}"))
                        .collect();
                    format!(
                        "{}: {}",
                        plural(c.total, "finding", "findings"),
                        states.join(", ")
                    )
                }
                Err(e) => format!("findings could not be read: {e}"),
            };
            parts.push(vec![cl(&text)]);
        }
        // DESIGN.md §6 Glossary: the state word of the last run, when there
        // is room.
        if let Some(term) = r.last_run().and_then(crate::glossary::first_in) {
            parts.push(vec![cl(&term.line())]);
        }
        parts
    }
}

/// Code folder column width: what the fixed columns leave (wide band).
fn folder_width(cells: usize) -> usize {
    cells.saturating_sub(LEAD_W + ID_W + 2 + 1 + FILES_W + FINDINGS_W + 2 + LAST_W + 1)
}

fn left(text: &str, cells: usize, t: &Theme) -> String {
    crate::ui::text::pad(text, cells, t)
}

fn right(text: &str, cells: usize) -> String {
    format!("{}{text}", " ".repeat(cells.saturating_sub(width(text))))
}

/// A right-aligned count; zero is DIM (DESIGN.md §2), not known yet is an
/// ellipsis, unreadable is '?'.
fn count_piece(n: Option<Result<usize, &String>>, cells: usize, t: &Theme) -> Piece {
    let cl = |s: String| clean_line(&s, t.ascii);
    match n {
        None => Piece::new(cl(right(t.g.ellipsis, cells)), t.dim()),
        Some(Err(_)) => Piece::raw(cl(right("?", cells))),
        Some(Ok(0)) => Piece::new(cl(right("0", cells)), t.dim()),
        Some(Ok(n)) => Piece::raw(cl(right(&n.to_string(), cells))),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// '<kind>, <Mon D HH:MM local>, <state>' (DESIGN.md §8.2 Last run), raw.
fn describe_run(r: &RunRecord) -> String {
    let kind = r
        .kind
        .as_ref()
        .map(|k| k.as_str().to_string())
        .unwrap_or_else(|| "run".into());
    let when = r
        .created_at
        .as_deref()
        .map(crate::ui::time::iso_short_local)
        .unwrap_or_else(|| "unknown time".into());
    // The words of Past runs and Home's advice, by the same rule. The picker
    // reads no file summary, so for a run on another machine deepsec's hour
    // is measured from the record's createdAt, which life_of uses for a run
    // that holds no files (deepsec stamps a run's locks once, at its start,
    // cli.mjs 72801-72827): "not known" after the hour, as in Past runs,
    // never "running" for ever.
    let no_locks = workspace::FileSummary::default();
    let state = crate::advice::RunState::of(r.phase.as_ref(), || {
        crate::app::guidance::life_of(r, Some(&no_locks), crate::app::guidance::now_secs())
    });
    format!("{kind}, {when}, {}", state.word())
}

/// The word of a check result (DESIGN.md §3 Check result, 120+ columns).
fn verdict_word(v: Option<&Verdict>) -> String {
    match v {
        None => "not checked".into(),
        Some(Verdict::TruePositive) => "true positive".into(),
        Some(Verdict::Uncertain) => "uncertain".into(),
        Some(Verdict::Fixed) => "fixed".into(),
        Some(Verdict::AcceptedRisk) => "accepted risk".into(),
        Some(Verdict::Duplicate) => "duplicate".into(),
        Some(Verdict::FalsePositive) => "false positive".into(),
        Some(Verdict::Other(s)) => s.clone(),
    }
}

fn verdict_rank(v: Option<&Verdict>) -> usize {
    match v {
        Some(Verdict::TruePositive) => 0,
        Some(Verdict::Uncertain) => 1,
        None => 2,
        Some(Verdict::Fixed) => 3,
        Some(Verdict::AcceptedRisk) => 4,
        Some(Verdict::Duplicate) => 5,
        Some(Verdict::FalsePositive) => 6,
        Some(Verdict::Other(_)) => 7,
    }
}

/// Findings and last run of one project (the slow part: every record is
/// parsed). Runs on the background thread.
fn project_stats(ws: &Workspace, p: &ProjectSummary) -> StatsLoaded {
    if p.not_scanned_yet() && p.file_record_count == 0 && p.run_count == 0 {
        return StatsLoaded {
            id: p.id.clone(),
            findings: Ok(FindingCounts::default()),
            last_run: None,
        };
    }
    let findings = workspace::load_findings(ws, &p.id)
        .map(|load| {
            let mut by: Vec<(usize, String, usize)> = Vec::new();
            for f in &load.findings {
                let v = f.verdict();
                let word = verdict_word(v);
                match by.iter_mut().find(|(_, w, _)| *w == word) {
                    Some(e) => e.2 += 1,
                    None => by.push((verdict_rank(v), word, 1)),
                }
            }
            by.sort();
            FindingCounts {
                total: load.findings.len(),
                by_state: by.into_iter().map(|(_, w, n)| (w, n)).collect(),
            }
        })
        .map_err(|e| match e {
            // The id is the first part of the context line already; its
            // debug form would show escaped control characters as text.
            workspace::WorkspaceError::InvalidProjectId { .. } => {
                "the project id is not valid".to_string()
            }
            e => e.to_string(),
        });
    let last_run = workspace::list_runs(ws, &p.id)
        .ok()
        .and_then(|l| l.runs.first().map(describe_run));
    StatsLoaded {
        id: p.id.clone(),
        findings,
        last_run,
    }
}

impl Screen for ProjectsScreen {
    fn title(&self) -> String {
        "Projects".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.typing {
            // DESIGN.md §5: the filter's type-mode hints.
            return vec![KeyId::Keep, KeyId::Clear, KeyId::F1Help];
        }
        vec![
            KeyId::Move,
            KeyId::Pick,
            KeyId::Back,
            KeyId::Filter,
            KeyId::Quit,
        ]
    }

    fn typing(&self) -> bool {
        self.typing
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        let Some(ws) = ctx.workspace.clone() else {
            return Action::None;
        };
        let known = ctx.projects.clone();
        Action::spawn(move |r| {
            let projects = if known.is_empty() {
                match workspace::list_projects(&ws) {
                    Ok(l) => {
                        if !r.send(ListLoaded(Ok(l.projects.clone()))) {
                            return;
                        }
                        l.projects
                    }
                    Err(e) => {
                        r.send(ListLoaded(Err(e.to_string())));
                        return;
                    }
                }
            } else {
                known
            };
            // Cheap checks first, so a missing folder shows before the counts.
            let roots = projects
                .iter()
                .filter_map(|p| {
                    let root: &PathBuf = p.root_path.as_ref()?;
                    Some((p.id.clone(), !root.exists()))
                })
                .collect();
            if !r.send(RootsChecked(roots)) {
                return;
            }
            for p in &projects {
                if !r.send(project_stats(&ws, p)) {
                    return;
                }
            }
        })
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let msg = match msg.downcast::<ListLoaded>() {
            Ok(l) => {
                self.listing = false;
                return match l.0 {
                    Ok(list) => {
                        self.set_rows(&list, ctx);
                        Action::SetProjects(list)
                    }
                    Err(e) => {
                        self.list_error = Some(clean_line(&e, ctx.theme.ascii).into_string());
                        Action::None
                    }
                };
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<RootsChecked>() {
            Ok(c) => {
                for (id, missing) in c.0 {
                    if let Some(r) = self.rows.iter_mut().find(|r| r.id == id) {
                        r.root_missing = Some(missing);
                    }
                }
                return Action::None;
            }
            Err(m) => m,
        };
        if let Ok(s) = msg.downcast::<StatsLoaded>()
            && let Some(r) = self.rows.iter_mut().find(|r| r.id == s.id)
        {
            let ascii = ctx.theme.ascii;
            let c = |text: &str| clean_line(text, ascii).into_string();
            r.stats = Stats::Ready {
                findings: s
                    .findings
                    .map(|f| FindingCounts {
                        total: f.total,
                        by_state: f.by_state.iter().map(|(w, n)| (c(w), *n)).collect(),
                    })
                    .map_err(|e| c(&e)),
                last_run: s.last_run.as_deref().map(c),
            };
        }
        Action::None
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::Move => {
                self.move_cursor(ev);
                Action::None
            }
            KeyId::Pick => self.pick(),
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

    fn on_quit(&mut self, _ev: &KeyEvent, _ctx: &Ctx) -> Action {
        // DESIGN.md §5: ctrl+c while typing cancels typing and never quits.
        if self.typing {
            self.filter.clear();
            self.typing = false;
            return Action::None;
        }
        Action::Quit(crate::app::QUIT_CODE)
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let wide = ctx.wide();
        let total = self.rows.len();
        let vis = self.visible();
        let right_text = if self.filter.is_empty() {
            plural(total, "project", "projects")
        } else {
            format!("{} of {total} match", vis.len())
        };
        let ws = Self::workspace_name(ctx);
        // The header names the screen and the workspace folder (its full
        // path is in Home's help); the box keeps only the count.
        let block = pane(t, "", Some(clean_line(&right_text, t.ascii)), true);
        let inner = block.inner(area);
        let empty = |lines: Vec<&str>| -> Vec<Line<'static>> {
            lines
                .into_iter()
                .flat_map(|l| wrap(l, inner.width as usize, 0))
                .map(Line::raw)
                .collect()
        };
        let ws_text = ws.clone().unwrap_or_else(|| "this folder".into());
        let message = if self.listing {
            Some(empty(vec![&format!(
                "Reading the projects of this workspace{}",
                t.g.ellipsis
            )]))
        } else if let Some(e) = &self.list_error {
            Some(empty(vec![
                &format!("Cannot read the projects in {ws_text}."),
                e,
                "esc goes back.",
            ]))
        } else if total == 0 {
            Some(empty(vec![
                &format!("No projects in {ws_text}."),
                "Run init-project from Home to add one.",
            ]))
        } else if vis.is_empty() {
            Some(empty(vec![
                &format!(
                    "No project matches \"{}\".",
                    clean_line(&self.filter, t.ascii)
                ),
                "esc clears the filter.",
            ]))
        } else {
            None
        };
        if let Some(lines) = message {
            f.render_widget(block, area);
            draw_empty(f, inner, lines);
            return;
        }
        // Rows use the cells from b+1 (cursor) to one cell before the right
        // border (DESIGN.md §6 Row columns), whatever the pane padding.
        let rows_area = Rect::new(
            area.x + 1,
            area.y + 1,
            area.width.saturating_sub(3),
            area.height.saturating_sub(2),
        );
        let cells = rows_area.width as usize;
        let h = (rows_area.height as usize).saturating_sub(1);
        self.page = h.max(1);
        let cur = vis.iter().position(|&i| i == self.cursor).unwrap_or(0);
        let off = scroll_offset(cur, vis.len(), h);
        let below = vis.len().saturating_sub(off + h);
        f.render_widget(pane_marks(block, t, true, off, below), area);
        let mut lines = vec![self.header(t, wide, cells)];
        lines.extend(
            vis.iter()
                .skip(off)
                .take(h)
                .map(|&i| self.row_line(i, ctx, wide, cells)),
        );
        draw_lines(f, rows_area, lines);
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        if self.typing || !self.filter.is_empty() {
            let vis = self.visible().len();
            return filter_context(t, &self.filter, vis, self.rows.len(), "projects");
        }
        match self.selected() {
            Some(r) => context_clean(self.parts(r, t), t, ctx.size.0),
            None => Line::default(),
        }
    }

    fn help_extra(&self, ctx: &Ctx) -> Vec<(String, Vec<(String, String)>)> {
        let g = ctx.theme.g;
        vec![(
            "In this list".to_string(),
            vec![
                (g.changed.to_string(), "The current project.".to_string()),
                (
                    g.warn.to_string(),
                    "The code folder no longer exists. Results can still be read; scans need the folder."
                        .to_string(),
                ),
                (
                    "not scanned yet".to_string(),
                    "Named in the config file, never scanned.".to_string(),
                ),
            ],
        ), {
            use crate::glossary::{ENDED_EARLY, KILLED, NOT_KNOWN};
            crate::glossary::section(&[&ENDED_EARLY, &KILLED, &NOT_KNOWN])
        }]
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crossterm::event::{KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::app::screens::home::HomeScreen;
    use crate::app::{App, Outcome};
    use crate::ui::text::fit_with;

    /// A synthetic workspace: <tmp>/repo/.deepsec with a config file and a
    /// data folder; code folders under <tmp>/code.
    struct Fx {
        _tmp: tempfile::TempDir,
        root: PathBuf,
    }

    impl Fx {
        fn new() -> Fx {
            let tmp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(tmp.path()).unwrap();
            fs::create_dir_all(root.join("repo/.deepsec/data")).unwrap();
            let fx = Fx { _tmp: tmp, root };
            fx.config(&[]);
            fx
        }

        fn data(&self) -> PathBuf {
            self.root.join("repo/.deepsec/data")
        }

        /// A code folder that exists.
        fn code(&self, name: &str) -> PathBuf {
            let p = self.root.join("code").join(name);
            fs::create_dir_all(&p).unwrap();
            p
        }

        /// A project with project.json (scanned or registered).
        fn register(&self, id: &str, root: &Path) {
            write(
                &self.data().join(id).join("project.json"),
                &serde_json::json!({"projectId": id, "rootPath": root}).to_string(),
            );
        }

        /// The config file declares these ids, each with an existing code folder.
        fn config(&self, ids: &[&str]) {
            let list: Vec<String> = ids
                .iter()
                .map(|id| {
                    self.code(id);
                    format!("{{ id: \"{id}\", root: \"../../code/{id}\" }}")
                })
                .collect();
            write(
                &self.root.join("repo/.deepsec/deepsec.config.ts"),
                &format!("export default {{ projects: [{}] }};", list.join(", ")),
            );
        }

        /// One file record with a finding per verdict (None = not checked).
        fn findings(&self, id: &str, verdicts: &[Option<&str>]) {
            let findings: Vec<serde_json::Value> = verdicts
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let mut f = serde_json::json!({
                        "severity": "HIGH", "vulnSlug": "xss", "title": format!("t{i}"),
                        "description": "d", "recommendation": "r", "lineNumbers": [1],
                        "confidence": "high"
                    });
                    if let Some(v) = v {
                        f["revalidation"] = serde_json::json!({"verdict": v, "reasoning": "x"});
                    }
                    f
                })
                .collect();
            write(
                &self.data().join(id).join("files/src/a.ts.json"),
                &serde_json::json!({
                    "filePath": "src/a.ts", "projectId": id, "candidates": [],
                    "findings": findings, "analysisHistory": [], "status": "analyzed"
                })
                .to_string(),
            );
        }

        fn run(&self, id: &str, run_id: &str, kind: &str, phase: &str, created: &str) {
            write(
                &self.data().join(id).join(format!("runs/{run_id}.json")),
                &serde_json::json!({
                    "runId": run_id, "projectId": id, "type": kind, "phase": phase,
                    "createdAt": created, "stats": {}
                })
                .to_string(),
            );
        }

        /// A run record with these extra fields (a pid, a hostname).
        fn run_with(&self, id: &str, run_id: &str, phase: &str, extra: serde_json::Value) {
            let mut v = serde_json::json!({
                "runId": run_id, "projectId": id, "type": "process", "phase": phase,
                "createdAt": "2026-11-24T13:15:02.000Z", "stats": {}
            });
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            write(
                &self.data().join(id).join(format!("runs/{run_id}.json")),
                &v.to_string(),
            );
        }

        fn ctx(&self, current: Option<&str>) -> Ctx {
            let mut ctx = Ctx::for_tests();
            ctx.start_dir = self.root.join("repo");
            ctx.workspace = workspace::discover_with_data_root(&ctx.start_dir, None).ok();
            assert!(ctx.workspace.is_some());
            ctx.project = current.map(String::from);
            ctx
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// web-store, payments-api, admin-ui; payments-api is current.
    fn three() -> Fx {
        let fx = Fx::new();
        for id in ["web-store", "payments-api", "admin-ui"] {
            fx.register(id, &fx.code(id));
        }
        fx.config(&["web-store", "payments-api", "admin-ui"]);
        fx
    }

    /// Home, loaded, then the picker opened with p and its counts read.
    fn picker(ctx: Ctx) -> App {
        let mut app = App::new(ctx, Box::new(HomeScreen::new()));
        app.wait_jobs();
        key(&mut app, KeyCode::Char('p'));
        assert_eq!(app.titles(), vec!["Home", "Projects"]);
        app.wait_jobs();
        app
    }

    fn key(app: &mut App, code: KeyCode) -> Outcome {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn typ(app: &mut App, s: &str) {
        for c in s.chars() {
            key(app, KeyCode::Char(c));
        }
    }

    fn render(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    /// Body rows of the list box that hold this text.
    fn rows_with<'a>(rows: &'a [String], text: &str) -> Vec<&'a String> {
        rows[2..body_end(rows)]
            .iter()
            .filter(|r| r.contains(text))
            .collect()
    }

    /// The context line: the 1 to 3 rows between the body box and the
    /// hints, joined with spaces (DESIGN.md §4).
    fn context(rows: &[String]) -> String {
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

    /// Move the cursor to the row whose context line starts with this id.
    fn select(app: &mut App, shown: &str) {
        key(app, KeyCode::Char('g'));
        for _ in 0..20 {
            if context(&render(app, 120, 36)).starts_with(&format!(" {shown}  ")) {
                return;
            }
            key(app, KeyCode::Down);
        }
        panic!("no row {shown}");
    }

    // DESIGN.md §8.2: every project is listed once and only the current one carries ●.
    #[test]
    fn three_projects_are_listed_and_the_current_one_is_marked() {
        let fx = three();
        let mut app = picker(fx.ctx(Some("payments-api")));
        let rows = render(&mut app, 120, 36);
        let screen = rows.join("\n");
        assert!(screen.contains("3 projects"), "{screen}");
        let data: Vec<&String> = rows[3..33]
            .iter()
            .filter(|r| !r.trim_matches(|c| c == '┃' || c == ' ').is_empty())
            .collect();
        assert_eq!(data.len(), 3, "{screen}");
        for id in ["web-store", "payments-api", "admin-ui"] {
            let found = rows_with(&rows, id);
            assert_eq!(found.len(), 1, "{id}\n{screen}");
            let marked = found[0].contains('●');
            assert_eq!(marked, id == "payments-api", "{}", found[0]);
        }
        // The cursor starts on the current project.
        assert!(rows_with(&rows, "payments-api")[0].starts_with("┃›●"));
    }

    // SCREENS.md ProjectChosen contract: the pick reaches Home, which makes it current and says so.
    #[test]
    fn picking_another_project_makes_home_show_it() {
        let fx = three();
        let mut app = App::new(fx.ctx(Some("payments-api")), Box::new(HomeScreen::new()));
        app.wait_jobs();
        key(&mut app, KeyCode::Char('p'));
        // Usable at once: the pick does not wait for the counts.
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Enter);
        app.wait_jobs();
        assert_eq!(app.titles(), vec!["Home"]);
        assert_eq!(app.ctx.project.as_deref(), Some("admin-ui"));
        assert_eq!(app.note().unwrap().text, "Project is now admin-ui.");
        let rows = render(&mut app, 100, 30);
        assert!(rows[0].ends_with("project admin-ui "), "{}", rows[0]);
    }

    // DESIGN.md §5: esc leaves the picker and changes nothing.
    #[test]
    fn esc_keeps_the_current_project() {
        let fx = three();
        let mut app = picker(fx.ctx(Some("payments-api")));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Esc);
        app.wait_jobs();
        assert_eq!(app.titles(), vec!["Home"]);
        assert_eq!(app.ctx.project.as_deref(), Some("payments-api"));
        assert!(app.note().is_none(), "{:?}", app.note());
    }

    // DESIGN.md §8.2: a project known only from the config file says it was never scanned.
    #[test]
    fn config_only_project_shows_not_scanned_yet() {
        let fx = three();
        fx.config(&["web-store", "payments-api", "admin-ui", "legacy-jobs"]);
        let mut app = picker(fx.ctx(Some("web-store")));
        for (w, h) in [(120, 36), (80, 24)] {
            let rows = render(&mut app, w, h);
            let legacy = rows_with(&rows, "legacy-jobs");
            assert_eq!(legacy.len(), 1, "{}", rows.join("\n"));
            assert!(legacy[0].contains("not scanned yet"), "{}", legacy[0]);
            assert!(!rows_with(&rows, "web-store")[0].contains("not scanned yet"));
        }
    }

    // DESIGN.md §5 filter: the filter narrows the list, enter never picks a hidden row.
    #[test]
    fn filter_narrows_and_enter_never_picks_a_hidden_row() {
        let fx = three();
        let mut app = picker(fx.ctx(Some("payments-api")));
        key(&mut app, KeyCode::Char('/'));
        typ(&mut app, "zzz");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.titles(), vec!["Home", "Projects"]);
        let screen = render(&mut app, 120, 36).join("\n");
        assert!(screen.contains("No project matches \"zzz\"."), "{screen}");
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Char('/'));
        typ(&mut app, "adm");
        let rows = render(&mut app, 120, 36);
        assert_eq!(rows_with(&rows, "admin-ui").len(), 1);
        assert!(rows_with(&rows, "payments-api").is_empty());
        assert!(rows_with(&rows, "web-store").is_empty());
        assert!(rows[1].contains("1 of 3 match"), "{}", rows[1]);
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        app.wait_jobs();
        assert_eq!(app.ctx.project.as_deref(), Some("admin-ui"));
    }

    // DESIGN.md §5: typing a filter shows 'enter keep   esc clear   F1 help', never '? help'.
    #[test]
    fn filter_typing_shows_filter_hints() {
        let fx = three();
        let mut app = picker(fx.ctx(Some("payments-api")));
        key(&mut app, KeyCode::Char('/'));
        let hints = render(&mut app, 80, 24)[23].clone();
        assert!(
            hints.contains("enter keep   esc clear   F1 help"),
            "{hints}"
        );
        assert!(!hints.contains("? help"), "{hints}");
    }

    // DESIGN.md §6 Clean text: an id with an escape sequence is drawn without it.
    #[test]
    fn project_id_with_escape_sequence_is_drawn_clean() {
        let fx = three();
        fx.register("evil\u{1b}[31mred", &fx.code("evil"));
        fx.run(
            "evil\u{1b}[31mred",
            "r1",
            "scan\u{1b}]0;x\u{7}",
            "done",
            "2026-11-20T10:00:00Z",
        );
        let mut app = picker(fx.ctx(Some("web-store")));
        select(&mut app, "evil\u{FFFD}red");
        let rows = render(&mut app, 120, 36);
        let screen = rows.join("\n");
        assert!(!screen.contains("[31m"), "{screen}");
        let evil = rows_with(&rows, "evil\u{FFFD}red");
        assert_eq!(evil.len(), 1, "{screen}");
        assert!(
            context(&rows).starts_with(" evil\u{FFFD}red  "),
            "{}",
            context(&rows)
        );
    }

    // DESIGN.md §8.2 (brief): a project whose code folder is gone is flagged and can still be picked.
    #[test]
    fn missing_code_folder_is_flagged_and_can_be_picked() {
        let fx = three();
        fx.register("gone", &fx.root.join("code/was-here"));
        let mut app = picker(fx.ctx(Some("web-store")));
        select(&mut app, "gone");
        let rows = render(&mut app, 120, 36);
        let gone = rows_with(&rows, "gone");
        assert!(gone[0].contains("! "), "{}", gone[0]);
        assert!(!rows_with(&rows, "web-store")[0].contains("! "));
        assert!(
            context(&rows).contains("! /")
                && context(&rows).contains("/code/was-here no longer exists"),
            "{}",
            context(&rows)
        );
        let narrow = render(&mut app, 80, 24);
        assert!(rows_with(&narrow, "gone")[0].contains("! code folder missing"));
        key(&mut app, KeyCode::Enter);
        app.wait_jobs();
        assert_eq!(app.ctx.project.as_deref(), Some("gone"));
    }

    // Real run: the words of a last run follow Past runs, and the process outranks its record
    // while it lives: "running" for a record that says error while its deepsec process lives,
    // "ended early" once it is gone, "killed" for a record that still says running with no
    // process.
    #[test]
    fn the_last_run_words_follow_the_process() {
        let fx = three();
        let mut child = std::process::Command::new("sh")
            .args(["-c", "while :; do sleep 1; done", "deepsec"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let pid = child.id();
        let last = |fx: &_, phase: &str, pid: u32| {
            let fx: &Fx = fx;
            fx.run_with("web-store", "r2", phase, serde_json::json!({ "pid": pid }));
            let mut app = picker(fx.ctx(Some("web-store")));
            context(&render(&mut app, 200, 36))
        };
        let live = last(&fx, "error", pid);
        let _ = child.kill();
        let _ = child.wait();
        assert!(live.contains(", running"), "{live}");
        let gone = last(&fx, "error", pid);
        assert!(gone.contains(", ended early"), "{gone}");
        let killed = last(&fx, "running", pid);
        assert!(killed.contains(", killed"), "{killed}");
    }

    // A run recorded as running on another machine is "running" within
    // deepsec's hour and "not known" after it, the words of Past runs; the picker reads no file
    // records, so the hour is measured from the record's createdAt (deepsec stamps a run's file
    // locks once, when it starts).
    #[test]
    fn a_run_on_another_machine_is_not_running_for_ever() {
        let fx = three();
        let last = |created: &str| {
            fx.run_with(
                "web-store",
                "r2",
                "running",
                serde_json::json!({"pid": 1, "hostname": "other-host.invalid", "createdAt": created}),
            );
            let mut app = picker(fx.ctx(Some("web-store")));
            context(&render(&mut app, 200, 36))
        };
        let old = last("2026-11-24T13:15:02.000Z");
        assert!(old.contains(", not known"), "{old}");
        let now = last("2999-01-01T00:00:00.000Z");
        assert!(now.contains(", running"), "{now}");
    }

    // DESIGN.md §8.2: counts load off the UI thread: files, findings, last run, runs, findings by state.
    #[test]
    fn counts_fill_in_from_the_records() {
        let fx = three();
        fx.findings("web-store", &[None, None, Some("true-positive")]);
        fx.run("web-store", "r1", "scan", "done", "2026-11-20T10:00:00Z");
        fx.run(
            "web-store",
            "r2",
            "process",
            "running",
            "2026-11-24T13:15:02.000Z",
        );
        let mut app = picker(fx.ctx(Some("web-store")));
        let rows = render(&mut app, 120, 36);
        let row = rows_with(&rows, "web-store")[0];
        // The run time in local time (validation 2 defect 4).
        let when = crate::ui::time::iso_short_local("2026-11-24T13:15:02.000Z");
        assert!(
            row.contains(&format!("      1         3  process, {when}, ki")),
            "{row}"
        );
        assert!(rows_with(&rows, "admin-ui")[0].contains("never run"));
        let ctx_line = context(&rows);
        assert!(
            ctx_line.contains(&format!("last run process, {when}, killed")),
            "{ctx_line}"
        );
        let wide = render(&mut app, 200, 36);
        assert!(
            context(&wide).contains("2 runs  ·  3 findings: 1 true positive, 2 not checked"),
            "{}",
            context(&wide)
        );
    }

    // DESIGN.md §4 Clip rule, §6 Ellipsis: a 60-character id is cut only with the ellipsis,
    // its full text is on the context line, nothing is drawn over the border.
    #[test]
    fn long_values_are_cut_with_the_ellipsis_at_every_size() {
        let fx = three();
        let long = format!("p{}", "abcdefghij".repeat(6).get(..59).unwrap());
        assert_eq!(long.len(), 60);
        let deep = fx.code(&"very-long-folder-name/".repeat(5));
        fx.register(&long, &deep);
        fx.findings(&long, &[None]);
        fx.run(&long, "r1", "revalidate", "running", "2026-11-21T09:40:00Z");
        let mut app = picker(fx.ctx(Some("web-store")));
        select(&mut app, &long);
        for (w, h) in [(120u16, 36u16), (100, 30), (80, 24)] {
            let rows = render(&mut app, w, h);
            let screen = rows.join("\n");
            let row = rows_with(&rows, &fit_with(&long, ID_W, Fit::Mid, "…"));
            assert_eq!(row.len(), 1, "{w}x{h}\n{screen}");
            let row = row[0];
            assert!(!row.contains(&long), "{row}");
            if w >= 120 {
                assert!(!row.contains(&deep.display().to_string()), "{row}");
                assert!(row.contains("…e/very-long-folder-name/ "), "{row}");
            }
            // Last run: whole, or cut with the ellipsis.
            assert!(
                row.contains("revalidate, Nov 21 09:40, killed") || row.contains("…"),
                "{row}"
            );
            assert!(
                context(&rows).starts_with(&format!(" {long}  ")),
                "{w}: {}",
                context(&rows)
            );
            for r in &rows[2..body_end(&rows)] {
                assert!(r.starts_with('┃') && r.ends_with('┃'), "{w}x{h}: {r}");
            }
            assert!(rows.iter().all(|r| width(r) == w as usize));
        }
    }

    // DESIGN.md §8.2: no projects shows why and the command that adds one.
    #[test]
    fn empty_workspace_names_init_project() {
        let fx = Fx::new();
        let mut app = picker(fx.ctx(None));
        let screen = render(&mut app, 80, 24).join("\n");
        assert!(screen.contains("0 projects"), "{screen}");
        assert!(
            screen.contains("Run init-project from Home to add one."),
            "{screen}"
        );
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.titles(), vec!["Home", "Projects"]);
    }
}
