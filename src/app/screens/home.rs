//! Home (DESIGN.md §8.1): the commands grouped, cost marks from the
//! command table, the workspace and project summary.

use std::any::Any;

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::{
    ProjectChosen, findings::FindingsScreen, projects::ProjectsScreen, run_view, runs::RunsScreen,
    start_command,
};
use crate::app::ctx::Ctx;
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::screen::{Action, Msg, Screen};
use crate::deepsec::{CommandId, ModelUse};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, pad, wrap};
use crate::ui::widgets::{
    draw_lines, list_row_cols, pane, pane_marks, row_area, scroll_offset, tilde,
};
use crate::workspace::{self, ProjectSummary, RunPhase, RunRecord};

/// What a Home row opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Command(CommandId),
    Findings,
    PastRuns,
}

struct Row {
    group: &'static str,
    entry: Entry,
    label: &'static str,
    desc: &'static str,
    about: &'static str,
}

/// DESIGN.md §9 "Home commands" and the about texts.
const ROWS: &[Row] = &[
    Row {
        group: "Set up",
        entry: Entry::Command(CommandId::Init),
        label: "init",
        desc: "Create a workspace, run the first audit",
        about: "Creates a .deepsec workspace for a codebase and runs the whole first audit: install, threat model, scan, AI investigation. deepsec draws its own full-screen dashboard while it runs.",
    },
    Row {
        group: "Set up",
        entry: Entry::Command(CommandId::Setup),
        label: "setup",
        desc: "Continue an interrupted init",
        about: "Picks up an init that stopped and resumes at the first unfinished step. deepsec draws its own full-screen dashboard while it runs.",
    },
    Row {
        group: "Set up",
        entry: Entry::Command(CommandId::InitProject),
        label: "init-project",
        desc: "Add another project to this workspace",
        about: "Registers one more codebase in this workspace. Run setup for it afterwards.",
    },
    Row {
        group: "Find",
        entry: Entry::Command(CommandId::Scan),
        label: "scan",
        desc: "Find candidate spots with pattern rules",
        about: "Runs pattern rules over the project and records every candidate spot. No AI, no cost. Run it before process.",
    },
    Row {
        group: "Find",
        entry: Entry::Command(CommandId::Process),
        label: "process",
        desc: "Investigate candidates with AI",
        about: "An AI agent reads each candidate file and writes findings with a severity, a description and a fix.",
    },
    Row {
        group: "Check",
        entry: Entry::Command(CommandId::Revalidate),
        label: "revalidate",
        desc: "Re-check findings for false positives",
        about: "An AI agent reads each finding again and marks it true positive, false positive, fixed, uncertain or duplicate.",
    },
    Row {
        group: "Check",
        entry: Entry::Command(CommandId::Triage),
        label: "triage",
        desc: "Sort findings into P0, P1 and P2",
        about: "A light AI pass that ranks findings by priority without reading code. Cheaper than revalidate.",
    },
    Row {
        group: "Share",
        entry: Entry::Command(CommandId::Enrich),
        label: "enrich",
        desc: "Add git history and owners, then push",
        about: "Adds recent committers and owners to files with findings. When it ends, it commits the workspace data folder and pushes it with git.",
    },
    Row {
        group: "Read results",
        entry: Entry::Findings,
        label: "findings",
        desc: "Browse findings in this project",
        about: "Lists findings with severity and check result. Filter, search and read each one.",
    },
    Row {
        group: "Read results",
        entry: Entry::PastRuns,
        label: "past runs",
        desc: "See past runs, resume unfinished ones",
        about: "Lists every run of this project with its cost. An unfinished process or revalidate run can be resumed.",
    },
    Row {
        group: "Read results",
        entry: Entry::Command(CommandId::Report),
        label: "report",
        desc: "Write a markdown and JSON report",
        about: "Writes report.md and report.json for the project from the current findings.",
    },
    Row {
        group: "Read results",
        entry: Entry::Command(CommandId::Export),
        label: "export",
        desc: "Save findings as JSON or markdown files",
        about: "Saves findings as one JSON file or as a folder with one markdown file per finding.",
    },
    Row {
        group: "Read results",
        entry: Entry::Command(CommandId::Status),
        label: "status",
        desc: "Show file and finding counts",
        about: "Prints the state of the project: files, findings by severity and recent runs.",
    },
    Row {
        group: "Read results",
        entry: Entry::Command(CommandId::Metrics),
        label: "metrics",
        desc: "Totals and cost across all projects",
        about: "Prints finding totals, cost and tokens for every project, by agent and model.",
    },
];

/// The Home description of a command (DESIGN.md §9 Home commands), used
/// by the Review's Command row.
pub fn description(command: CommandId) -> Option<&'static str> {
    ROWS.iter()
        .find(|r| r.entry == Entry::Command(command))
        .map(|r| r.desc)
}

/// Result of the background load of projects and runs.
struct Loaded {
    projects: Result<Vec<ProjectSummary>, String>,
    project: Option<String>,
    last_run: Option<RunRecord>,
}

struct RunsLoaded {
    project: String,
    last_run: Option<RunRecord>,
}

pub struct HomeScreen {
    cursor: usize,
    loading: bool,
    load_error: Option<String>,
    last_run: Option<RunRecord>,
    page: usize,
}

impl Default for HomeScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl HomeScreen {
    pub fn new() -> Self {
        let cursor = ROWS
            .iter()
            .position(|r| r.entry == Entry::Command(CommandId::Process))
            .unwrap_or(0);
        HomeScreen {
            cursor,
            loading: false,
            load_error: None,
            last_run: None,
            page: 10,
        }
    }

    /// The entry under the cursor.
    pub fn selected(&self) -> Entry {
        ROWS[self.cursor].entry
    }

    fn open(&self, ctx: &Ctx) -> Action {
        match self.selected() {
            Entry::Command(c) => start_command(c, ctx),
            Entry::Findings | Entry::PastRuns if ctx.workspace.is_none() => Action::Push(Box::new(
                super::error::ErrorScreen::no_workspace(ctx, false),
            )),
            Entry::Findings => Action::Push(Box::new(FindingsScreen::new(ctx))),
            Entry::PastRuns => Action::Push(Box::new(RunsScreen::new(ctx))),
        }
    }

    /// The cost sentence of an entry: an optional marker and the words.
    fn cost(
        entry: Entry,
        theme: &crate::ui::theme::Theme,
    ) -> (Option<Span<'static>>, &'static str) {
        let Entry::Command(c) = entry else {
            return (None, "Free. Reads the workspace; nothing runs.");
        };
        let spec = c.spec();
        let cost = Some(Span::styled(theme.g.cost, theme.cost()));
        if spec.takes_over_terminal {
            (
                cost,
                "Costs money. deepsec takes over the terminal until it ends.",
            )
        } else if spec.warning.is_some() {
            (
                Some(Span::styled(theme.g.warn, theme.warn())),
                "Free, but ends with a git commit and push of the data folder.",
            )
        } else if spec.costs_money {
            (cost, "Uses AI and costs money on your provider account.")
        } else {
            (None, "Free. No AI.")
        }
    }

    fn cost_sentence(entry: Entry, theme: &crate::ui::theme::Theme) -> Line<'static> {
        match Self::cost(entry, theme) {
            (Some(m), text) => Line::from(vec![m, Span::raw(format!(" {text}"))]),
            (None, text) => Line::raw(text),
        }
    }

    /// Visual lines of the command list for the row area (b+1): (row index
    /// or None for a heading/blank, line). Headings start at b+2, rows at b+4.
    fn list_lines(
        &self,
        ctx: &Ctx,
        cells: usize,
        focused: bool,
    ) -> Vec<(Option<usize>, Line<'static>)> {
        let t = &ctx.theme;
        let mut out = Vec::new();
        let mut group = "";
        // b+1..b+3, name 13, description and a space, tag 13, and the
        // last cell blank (right padding, DESIGN.md §6).
        let desc_w = cells.saturating_sub(3 + 13 + 1 + 13 + 1);
        for (i, r) in ROWS.iter().enumerate() {
            if r.group != group {
                if !group.is_empty() && ctx.wide() {
                    out.push((None, Line::default()));
                }
                group = r.group;
                out.push((
                    None,
                    Line::from(vec![
                        Span::raw(" "),
                        Span::styled(r.group.to_string(), t.head()),
                    ]),
                ));
            }
            let tag: Vec<Span<'static>> = match r.entry {
                Entry::Command(c) if c.spec().costs_money => vec![
                    Span::styled(t.g.cost.to_string(), t.cost()),
                    Span::raw(" costs money"),
                ],
                Entry::Command(_) => vec![Span::raw(pad("free", 13, t))],
                _ => vec![Span::raw(" ".repeat(13))],
            };
            let mut spans = vec![
                Span::styled(pad(r.label, 13, t), t.strong()),
                Span::raw(pad(r.desc, desc_w, t)),
                Span::raw(" "),
            ];
            spans.extend(tag);
            out.push((
                Some(i),
                list_row_cols(t, i == self.cursor, focused, None, spans, cells),
            ));
        }
        out
    }

    /// The unfinished process or revalidate run of the project, as the
    /// sentence of DESIGN.md §8.1.
    fn resumable(&self) -> Option<String> {
        let r = self.last_run.as_ref().filter(|r| r.resumable())?;
        let kind = r.kind.as_ref().map(|k| k.as_str().to_string())?;
        Some(format!(
            "Last {kind} run is unfinished. Past runs, then r, resumes it."
        ))
    }

    fn about_lines(&self, ctx: &Ctx, cells: usize) -> Vec<Line<'static>> {
        let t = &ctx.theme;
        let r = &ROWS[self.cursor];
        let mut lines: Vec<Line<'static>> = wrap(r.about, ctx.prose(cells), 0)
            .into_iter()
            .map(Line::raw)
            .collect();
        lines.push(Line::default());
        let label_w = 10;
        // Values wrap under the value column, a leading marker included
        // (docs/design/screens/01-home).
        let mut field = |label: &str, marker: Option<Span<'static>>, text: &str| {
            let full = match &marker {
                Some(m) => format!("{} {text}", m.content),
                None => text.to_string(),
            };
            let wrapped = wrap(&full, cells.saturating_sub(label_w), 0);
            for (i, l) in wrapped.into_iter().enumerate() {
                let lab = if i == 0 {
                    pad(label, label_w, t)
                } else {
                    " ".repeat(label_w)
                };
                let mut spans = vec![Span::raw(lab)];
                match (&marker, i) {
                    (Some(m), 0) => {
                        spans.push(m.clone());
                        spans.push(Span::raw(l[m.content.len()..].to_string()));
                    }
                    _ => spans.push(Span::raw(l)),
                }
                lines.push(Line::from(spans));
            }
        };
        let (m, text) = Self::cost(r.entry, t);
        field("Cost", m, text);
        if let Entry::Command(c) = r.entry {
            let spec = c.spec();
            if spec.warning.is_some() {
                field(
                    "Git",
                    None,
                    "Commits the workspace data folder and pushes it when it ends.",
                );
            }
            let runs = if spec.takes_over_terminal {
                "deepsec takes over the terminal until it ends, then Home comes back with the result."
            } else {
                run_view::RUNS_TEXT
            };
            field("Runs", None, runs);
            let mut needs = Vec::new();
            if spec.model == ModelUse::Pi {
                needs.push("A model and a thinking level.");
            } else if c == CommandId::Triage {
                needs.push("A Claude model name, set in the settings.");
            }
            if spec.needs_workspace {
                needs.push("A deepsec workspace.");
            }
            if needs.is_empty() {
                needs.push("Nothing else.");
            }
            field("Needs", None, &needs.join(" "));
            field("Command", None, &format!("deepsec {}", spec.name));
        } else {
            field("Needs", None, "A deepsec workspace.");
        }
        lines
    }

    /// The Workspace box (DESIGN.md §8.1): label column 18, values wrap,
    /// so the workspace path and the project id are whole here.
    fn workspace_lines(&self, ctx: &Ctx, cells: usize) -> Vec<Line<'static>> {
        let t = &ctx.theme;
        let a = t.ascii;
        let label_w = 18;
        let mut out = Vec::new();
        let mut row = |label: &str, value: &str, path: bool| {
            let room = cells.saturating_sub(label_w).max(8);
            // A path breaks after a '/' (as in the finding detail).
            let pieces = if path {
                crate::ui::text::wrap_path(value, room)
            } else {
                wrap(value, room, 0)
            };
            for (i, l) in pieces.into_iter().enumerate() {
                let lab = if i == 0 {
                    pad(label, label_w, t)
                } else {
                    " ".repeat(label_w)
                };
                out.push(Line::from(vec![Span::raw(lab), Span::raw(l)]));
            }
        };
        let Some(ws) = &ctx.workspace else {
            row("Workspace folder", "no workspace found", false);
            row("Project", "none", false);
            out.push(Line::default());
            out.push(Line::raw("init sets one up here."));
            return out;
        };
        let summary = ctx.project_summary();
        let project = match (&ctx.project, self.loading) {
            (Some(p), _) => clean_line(p, a).into_string(),
            (None, true) => format!("loading{}", t.g.ellipsis),
            (None, false) => clean_line(
                &self.load_error.clone().unwrap_or_else(|| "none yet".into()),
                a,
            )
            .into_string(),
        };
        let root = summary
            .and_then(|s| s.root_path.as_deref())
            .map(|r| clean_line(&tilde(r), a).into_string())
            .unwrap_or_else(|| "unknown".into());
        let last = match &self.last_run {
            Some(r) => clean_line(&describe_run(r), a).into_string(),
            None if self.loading => format!("loading{}", t.g.ellipsis),
            None => "none yet".into(),
        };
        let n = ctx.projects.len();
        row("Workspace folder", &clean_line(&tilde(&ws.dir), a), true);
        row("Project", &project, false);
        row("Code folder", &root, true);
        row("Last run", &last, false);
        row("Projects", &format!("{n} here; p picks another"), false);
        if let Some(sentence) = self.resumable() {
            out.push(Line::default());
            for (i, l) in wrap(&sentence, cells.saturating_sub(2).max(8), 0)
                .into_iter()
                .enumerate()
            {
                let lead = if i == 0 {
                    Span::styled(t.g.warn, t.warn())
                } else {
                    Span::raw(" ")
                };
                out.push(Line::from(vec![lead, Span::raw(" "), Span::raw(l)]));
            }
        }
        out
    }
}

/// '<kind>, <date time, local>, <state>' for the Workspace box.
fn describe_run(r: &RunRecord) -> String {
    let kind = r
        .kind
        .as_ref()
        .map(|k| k.as_str().to_string())
        .unwrap_or_else(|| "run".into());
    // The same short form as the Project picker ('Nov 24 13:15').
    let when = r
        .created_at
        .as_deref()
        .map(crate::ui::time::iso_short_local)
        .unwrap_or_else(|| "unknown time".into());
    let state = match r.phase {
        Some(RunPhase::Done) => "done",
        Some(RunPhase::Error) => "failed",
        Some(RunPhase::Running) => "unfinished",
        _ => "unknown state",
    };
    format!("{kind}, {when}, {state}")
}

fn load_runs(ws: &workspace::Workspace, project: &str) -> Option<RunRecord> {
    workspace::list_runs(ws, project)
        .ok()
        .and_then(|l| l.runs.into_iter().next())
}

impl Screen for HomeScreen {
    fn title(&self) -> String {
        "Home".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::Move, KeyId::Open, KeyId::Project, KeyId::Quit]
    }

    fn key_help(&self, key: KeyId) -> Option<&'static str> {
        (key == KeyId::Open).then_some(
            "Open the selected row. A command opens its steps (model, thinking, settings, review); nothing runs before you confirm on the review screen. findings and past runs open their lists.",
        )
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        let Some(ws) = ctx.workspace.clone() else {
            return Action::None;
        };
        self.loading = true;
        let current = ctx.project.clone();
        Action::spawn(move |r| {
            let projects = workspace::list_projects(&ws)
                .map(|l| l.projects)
                .map_err(|e| e.to_string());
            let project = current.or_else(|| {
                projects
                    .as_ref()
                    .ok()
                    .and_then(|p| p.first())
                    .map(|p| p.id.clone())
            });
            let last_run = project.as_deref().and_then(|p| load_runs(&ws, p));
            r.send(Loaded {
                projects,
                project,
                last_run,
            });
        })
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let msg = match msg.downcast::<Loaded>() {
            Ok(l) => {
                self.loading = false;
                // The last run belongs to the project the load chose; a
                // project picked meanwhile loads its own (RunsLoaded).
                if ctx.project.is_none() || ctx.project == l.project {
                    self.last_run = l.last_run;
                }
                let mut actions = Vec::new();
                match l.projects {
                    Ok(p) => actions.push(Action::SetProjects(p)),
                    Err(e) => self.load_error = Some(format!("cannot read projects: {e}")),
                }
                // A project made current meanwhile (the picker, or the app
                // reading the list for an early launch) stays current.
                if let Some(p) = l.project
                    && ctx.project.is_none()
                {
                    actions.push(Action::SetProject(p));
                }
                return Action::Batch(actions);
            }
            Err(m) => m,
        };
        if let Ok(r) = msg.downcast::<RunsLoaded>()
            && ctx.project.as_deref() == Some(r.project.as_str())
        {
            self.last_run = r.last_run;
        }
        Action::None
    }

    fn on_return(&mut self, value: Box<dyn Any>, ctx: &Ctx) -> Action {
        let Ok(p) = value.downcast::<ProjectChosen>() else {
            return Action::None;
        };
        let id = p.0;
        self.last_run = None;
        let mut actions = vec![
            Action::SetProject(id.clone()),
            Action::ok(format!(
                "Project is now {}.",
                clean_line(&id, ctx.theme.ascii)
            )),
        ];
        if let Some(ws) = ctx.workspace.clone() {
            actions.push(Action::spawn(move |r| {
                let last_run = load_runs(&ws, &id);
                r.send(RunsLoaded {
                    project: id,
                    last_run,
                });
            }));
        }
        Action::Batch(actions)
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        match key {
            KeyId::Move => {
                if let Some(n) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, ROWS.len(), self.page, n);
                }
                Action::None
            }
            KeyId::Open => self.open(ctx),
            KeyId::Project => match &ctx.workspace {
                Some(_) => Action::Push(Box::new(ProjectsScreen::new(ctx))),
                None => Action::err("There is no workspace here, so there is no project to pick."),
            },
            KeyId::Back => Action::note("This is the first screen. q quits."),
            _ => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let wide = ctx.wide();
        let list_area = if wide {
            Rect {
                width: 72.min(area.width),
                ..area
            }
        } else {
            area
        };
        let right = if wide {
            None
        } else {
            ctx.project
                .as_ref()
                .map(|p| format!("project {}", fit(&clean_line(p, t.ascii), 24, Fit::Mid, t)))
        };
        let block = pane(t, "Commands", None, true);
        let inner = block.inner(list_area);
        let rows = row_area(inner);
        let lines = self.list_lines(ctx, rows.width as usize, true);
        let h = inner.height as usize;
        self.page = h.max(1);
        let cur_line = lines
            .iter()
            .position(|(i, _)| *i == Some(self.cursor))
            .unwrap_or(0);
        let off = scroll_offset(cur_line, lines.len(), h);
        let below = lines.len().saturating_sub(off + h);
        // A scroll marker wins over the title right (DESIGN.md §6).
        let block = if off == 0 {
            pane(
                t,
                "Commands",
                right.as_deref().map(|r| clean_line(r, t.ascii)),
                true,
            )
        } else {
            block
        };
        f.render_widget(pane_marks(block, t, true, off, below), list_area);
        let visible: Vec<Line> = lines
            .into_iter()
            .skip(off)
            .take(h)
            .map(|(_, l)| l)
            .collect();
        draw_lines(f, rows, visible);
        if !wide {
            return;
        }
        let rx = list_area.right();
        let rw = area.right().saturating_sub(rx);
        let inner_w = rw.saturating_sub(4) as usize;
        let ws_lines = self.workspace_lines(ctx, inner_w);
        let about = self.about_lines(ctx, inner_w);
        let ws_h = (ws_lines.len() as u16 + 2).min(area.height);
        let ws_area = Rect::new(rx, area.y, rw, ws_h);
        let ws_block = pane(t, "Workspace", None, false);
        let ws_inner = ws_block.inner(ws_area);
        f.render_widget(ws_block, ws_area);
        draw_lines(
            f,
            ws_inner,
            ws_lines
                .into_iter()
                .take(ws_inner.height as usize)
                .collect(),
        );
        let about_area = Rect::new(
            rx,
            area.y + ws_area.height,
            rw,
            area.height.saturating_sub(ws_area.height),
        );
        if about_area.height < 3 {
            return;
        }
        let about_block = pane(t, ROWS[self.cursor].label, None, false);
        let about_inner = about_block.inner(about_area);
        let below = about.len().saturating_sub(about_inner.height as usize);
        f.render_widget(pane_marks(about_block, t, false, 0, below), about_area);
        draw_lines(
            f,
            about_inner,
            about
                .into_iter()
                .take(about_inner.height as usize)
                .collect(),
        );
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        // Esc from the 'no workspace' error lands here (screen review #6):
        // say why every command but init fails.
        if ctx.workspace.is_none() {
            return Line::from(vec![
                Span::styled(ctx.theme.g.warn, ctx.theme.warn()),
                Span::raw(" No deepsec workspace here. Only init works."),
            ]);
        }
        if ctx.wide() {
            return Line::default();
        }
        // Narrow: the resumable-run sentence replaces the cost sentence on
        // past runs and on the command of that run (DESIGN.md §8.1).
        if let Some(sentence) = self.resumable() {
            let kind = self
                .last_run
                .as_ref()
                .and_then(|r| r.kind.as_ref())
                .map(|k| k.as_str().to_string());
            let on_it = match self.selected() {
                Entry::PastRuns => true,
                Entry::Command(c) => kind.as_deref() == Some(c.name()),
                Entry::Findings => false,
            };
            if on_it {
                return Line::from(vec![
                    Span::styled(ctx.theme.g.warn, ctx.theme.warn()),
                    Span::raw(format!(" {sentence}")),
                ]);
            }
        }
        Self::cost_sentence(self.selected(), &ctx.theme)
    }
}
