//! Home (DESIGN.md §8.1): the top block (code folder, last or unfinished
//! run), the commands grouped with cost marks from the command table, and
//! the summary of the selected one on the context line.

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
use crate::ui::text::{Fit, pad};
use crate::ui::topblock::{self, Mark, TopLine};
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
    /// One line for the context line (DESIGN.md §8.1), at most 78 cells.
    summary: &'static str,
}

/// DESIGN.md §9 "Home commands" and the one-line summaries.
const ROWS: &[Row] = &[
    Row {
        group: "Set up",
        entry: Entry::Command(CommandId::Init),
        label: "init",
        desc: "Create a workspace, run the first audit",
        summary: "Sets up a workspace and runs the whole first audit in deepsec's own screen.",
    },
    Row {
        group: "Set up",
        entry: Entry::Command(CommandId::Setup),
        label: "setup",
        desc: "Continue an interrupted init",
        summary: "Resumes a stopped init at its first unfinished step, in deepsec's own screen.",
    },
    Row {
        group: "Set up",
        entry: Entry::Command(CommandId::InitProject),
        label: "init-project",
        desc: "Add another project to this workspace",
        summary: "Registers one more codebase in this workspace; run setup for it afterwards.",
    },
    Row {
        group: "Find",
        entry: Entry::Command(CommandId::Scan),
        label: "scan",
        desc: "Find candidate spots with pattern rules",
        summary: "Records candidate spots with pattern rules. Run it before process.",
    },
    Row {
        group: "Find",
        entry: Entry::Command(CommandId::Process),
        label: "process",
        desc: "Investigate candidates with AI",
        summary: "An AI agent reads each candidate file and writes findings with a fix.",
    },
    Row {
        group: "Check",
        entry: Entry::Command(CommandId::Revalidate),
        label: "revalidate",
        desc: "Re-check findings for false positives",
        summary: "An AI agent reads each finding again and judges whether it is real.",
    },
    Row {
        group: "Check",
        entry: Entry::Command(CommandId::Triage),
        label: "triage",
        desc: "Sort findings into P0, P1 and P2",
        summary: "A light AI pass that ranks findings by priority without reading code.",
    },
    Row {
        group: "Share",
        entry: Entry::Command(CommandId::Enrich),
        label: "enrich",
        desc: "Add git history and owners, then push",
        summary: "Adds committers and owners, then commits and pushes the data folder with git.",
    },
    Row {
        group: "Read results",
        entry: Entry::Findings,
        label: "findings",
        desc: "Browse findings in this project",
        summary: "Filter, search and read the findings of this project.",
    },
    Row {
        group: "Read results",
        entry: Entry::PastRuns,
        label: "past runs",
        desc: "See past runs, resume unfinished ones",
        summary: "Every run of this project with its cost; an unfinished run can be resumed.",
    },
    Row {
        group: "Read results",
        entry: Entry::Command(CommandId::Report),
        label: "report",
        desc: "Write a markdown and JSON report",
        summary: "Writes report.md and report.json for the project from the current findings.",
    },
    Row {
        group: "Read results",
        entry: Entry::Command(CommandId::Export),
        label: "export",
        desc: "Save findings as JSON or markdown files",
        summary: "Saves findings as one JSON file or as a folder of markdown files.",
    },
    Row {
        group: "Read results",
        entry: Entry::Command(CommandId::Status),
        label: "status",
        desc: "Show file and finding counts",
        summary: "Prints the project's files, findings by severity and recent runs.",
    },
    Row {
        group: "Read results",
        entry: Entry::Command(CommandId::Metrics),
        label: "metrics",
        desc: "Totals and cost across all projects",
        summary: "Prints finding totals, cost and tokens for every project, by agent and model.",
    },
];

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

    /// The cost sentence of an entry for help (DESIGN.md §8.1): what a
    /// paid command bills, what enrich does with git; no sentence for a
    /// command without AI cost (no mark means none).
    fn cost(entry: Entry) -> &'static str {
        let Entry::Command(c) = entry else {
            return "No AI cost. Reads the workspace; nothing runs.";
        };
        let spec = c.spec();
        if spec.takes_over_terminal {
            "Costs money. deepsec takes over the terminal until it ends."
        } else if spec.warning.is_some() {
            "No AI cost, but it ends with a git commit and push of the data folder."
        } else if spec.costs_money {
            "Uses AI and costs money on your provider account."
        } else {
            "No AI cost."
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
            // Only a paid command carries a mark, and enrich its git
            // warning; a row without a mark has no AI cost.
            let tag: Vec<Span<'static>> = match r.entry {
                Entry::Command(c) if c.spec().costs_money => vec![
                    Span::styled(t.g.cost.to_string(), t.cost()),
                    Span::raw(" costs money"),
                ],
                Entry::Command(c) if c.spec().warning.is_some() => vec![
                    Span::styled(t.g.warn.to_string(), t.warn()),
                    Span::raw(pad(" git push", 12, t)),
                ],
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

    /// The lines of the top block (DESIGN.md §8.1): the code folder of the
    /// project, then the unfinished run or the last run. Without a
    /// workspace, why only init works.
    pub fn top_lines(&self, ctx: &Ctx) -> Vec<TopLine> {
        let t = &ctx.theme;
        let a = t.ascii;
        if ctx.workspace.is_none() {
            return vec![TopLine::new(
                Mark::Warn,
                "No deepsec workspace here. Only init works.",
            )];
        }
        let label = |l: &str| pad(l, 13, t);
        let mut out = Vec::new();
        if let Some(e) = &self.load_error {
            out.push(TopLine::new(Mark::Err, clean_line(e, a)));
        }
        let root = match ctx.project_summary().and_then(|s| s.root_path.as_deref()) {
            Some(r) => clean_line(&tilde(r), a).into_string(),
            None if self.loading => format!("loading{}", t.g.ellipsis),
            None => "unknown".into(),
        };
        out.push(
            TopLine::new(
                Mark::None,
                clean_line(&format!("{}{root}", label("Code folder")), a),
            )
            .cut(Fit::Mid),
        );
        match (self.resumable(), &self.last_run) {
            (Some(sentence), _) => out.push(TopLine::new(Mark::Warn, clean_line(&sentence, a))),
            (None, Some(r)) => out.push(TopLine::new(
                Mark::None,
                clean_line(&format!("{}{}", label("Last run"), describe_run(r)), a),
            )),
            (None, None) => {
                let none = if self.loading {
                    format!("loading{}", t.g.ellipsis)
                } else {
                    "none yet".into()
                };
                out.push(TopLine::new(
                    Mark::None,
                    clean_line(&format!("{}{none}", label("Last run")), a),
                ));
            }
        }
        out
    }

    /// Help about the selected row (DESIGN.md §8.1): its cost, where it
    /// runs, what it needs and the deepsec command; the explaining text
    /// that the about box held before.
    fn selected_help(&self) -> crate::ui::help::Section {
        let r = &ROWS[self.cursor];
        let mut rows = vec![(String::new(), r.summary.to_string())];
        rows.push(("Cost".into(), Self::cost(r.entry).into()));
        if let Entry::Command(c) = r.entry {
            let spec = c.spec();
            let runs = if spec.takes_over_terminal {
                "deepsec takes over the terminal until it ends, then Home comes back with the result."
            } else {
                run_view::RUNS_TEXT
            };
            rows.push(("Runs".into(), runs.into()));
            let mut needs = Vec::new();
            if spec.model == ModelUse::Pi {
                needs.push("A model and a thinking level.");
            } else if c == CommandId::Triage {
                needs.push("A Claude model name, set in the settings.");
            }
            if spec.needs_workspace {
                needs.push("A deepsec workspace.");
            }
            if !needs.is_empty() {
                rows.push(("Needs".into(), needs.join(" ")));
            }
            rows.push(("Command".into(), format!("deepsec {}", spec.name)));
        }
        (r.label.to_string(), rows)
    }

    /// The workspace in full (DESIGN.md §6 full values): the header cuts
    /// the folder and the project id.
    fn workspace_help(&self, ctx: &Ctx) -> Option<crate::ui::help::Section> {
        let a = ctx.theme.ascii;
        let ws = ctx.workspace.as_ref()?;
        let mut rows = vec![(
            "Folder".to_string(),
            clean_line(&tilde(&ws.dir), a).into_string(),
        )];
        if let Some(p) = &ctx.project {
            rows.push(("Project".into(), clean_line(p, a).into_string()));
        }
        let n = ctx.projects.len();
        rows.push((
            "Projects".into(),
            format!("{n} in this workspace; p picks another."),
        ));
        Some(("This workspace".to_string(), rows))
    }
}

/// '<kind>, <date time, local>, <state>' for the top block.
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

    /// DESIGN.md §8.1: the top block, then the Commands box under it; at
    /// 120 columns and more the box keeps its 72 cells and nothing explains
    /// beside it (the summary is on the context line, the rest under ?).
    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let top = self.top_lines(ctx);
        let top_h = topblock::draw(f, area, t, &top);
        let below_top = Rect {
            y: area.y + top_h,
            height: area.height.saturating_sub(top_h),
            ..area
        };
        let list_area = if ctx.wide() {
            Rect {
                width: 72.min(area.width),
                ..below_top
            }
        } else {
            below_top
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
        f.render_widget(pane_marks(block, t, true, off, below), list_area);
        let visible: Vec<Line> = lines
            .into_iter()
            .skip(off)
            .take(h)
            .map(|(_, l)| l)
            .collect();
        draw_lines(f, rows, visible);
    }

    /// The one-line summary of the selected row (DESIGN.md §8.1).
    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        Line::raw(ROWS[self.cursor].summary)
    }

    fn help_extra(&self, ctx: &Ctx) -> Vec<crate::ui::help::Section> {
        let mut out = vec![self.selected_help()];
        out.extend(self.workspace_help(ctx));
        out
    }
}
