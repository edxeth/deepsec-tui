//! Home (DESIGN.md §8.1): the top block ('what now': the next step, the
//! reminders, the code folder), the commands grouped with cost marks from
//! the command table, and the summary of the selected one on the context
//! line.
//!
//! The top block comes from `app::guidance` (a background job: workspace
//! facts first, git facts only for a trusted code folder). It is gathered
//! when Home is entered, when Home is on top again (a screen above it left,
//! a hand-over ended) and when the project changes; an update of an older
//! request is dropped. The requests come from one counter
//! ([guidance::Gather]); a superseded gathering stops early.
//!
//! While Home is the top screen it also reads the facts again by itself
//! ([guidance::watch]): every [guidance::watch::CHECK_EVERY] and when the
//! terminal regains focus it looks for a change without reading a record
//! or running git, and gathers only on a change (with git hints on, also
//! at least every [guidance::watch::GIT_EVERY]). Such a gathering is quiet:
//! the old lines stay until the new ones are ready. One look or gathering
//! at a time; nothing while another screen (a run view) is on top.
//!
//! # The top block at small sizes (decision)
//!
//! The block takes up to four rows, in this order: the next step, the
//! reminders in their order (the git-hints offer and the "reading git" line
//! are reminders here), the code folder. When the lines do not fit, the
//! last row says how many more there are and m opens the full list; so the
//! code folder goes first, then the last reminders, and the next step stays.
//! The command list keeps at least `MIN_LIST_ROWS` rows; when the body is
//! too short for that and four top rows, the block gives up rows (never the
//! next step). The list scrolls by its own rule (`scroll_offset`), which
//! keeps the selected row in view. At 80 x 24 the block keeps its four
//! rows and the list scrolls.

use std::any::Any;
use std::path::PathBuf;

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::hints::{HintsScreen, TrustChoice, TrustDialog};
use super::{
    ProjectChosen, findings::FindingsScreen, guide::GuideScreen, projects::ProjectsScreen,
    recipes::RecipesScreen, run_view, runs::RunsScreen, start_command,
};
use crate::advice;
use crate::app::ctx::Ctx;
use crate::app::guidance::{self, GitHints, Guidance, Request, Update, watch};
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::screen::{Action, Msg, Screen};
use crate::deepsec::{CommandId, ModelUse};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, pad};
use crate::ui::topblock::{self, Mark, TopLine};
use crate::ui::widgets::{
    draw_lines, list_row_cols, pane, pane_marks, row_area, scroll_offset, tilde,
};
use crate::workspace::{self, ProjectSummary};

/// Rows the command list keeps (inside its box) before the top block
/// gives up a row.
pub const MIN_LIST_ROWS: u16 = 6;

/// What a Home row opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Command(CommandId),
    Findings,
    PastRuns,
    Recipes,
    Guide,
}

struct Row {
    group: &'static str,
    entry: Entry,
    label: &'static str,
    desc: &'static str,
    /// One line for the context line (DESIGN.md §8.1), at most 78 cells
    /// (paid commands add the cost sentence after it).
    summary: &'static str,
}

/// DESIGN.md §9 "Home commands" and the one-line summaries.
const ROWS: &[Row] = &[
    Row {
        group: "Start here",
        entry: Entry::Recipes,
        label: "recipes",
        desc: "Ready-made checks for everyday cases",
        summary: "Pick a situation, such as checking what you are about to push; its settings are filled in.",
    },
    Row {
        group: "Start here",
        entry: Entry::Guide,
        label: "guide",
        desc: "How deepsec works, step by step",
        summary: "What each step does, what it costs and when to repeat it.",
    },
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
        summary: "Picks up an init that stopped and goes on from the step where it stopped, in deepsec's own screen.",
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
        desc: "See past runs, run stopped ones again",
        summary: "Every run of this project with its cost; one that ended early or was killed can be run again as a new run that takes what is left.",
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

/// Result of the background load of projects.
struct Loaded {
    projects: Result<Vec<ProjectSummary>, String>,
    project: Option<String>,
}

/// The result of Home's own trust job: hints turned on (the dialog's yes)
/// or off (t while they are on).
struct TrustSet(bool, Result<(), String>);

pub struct HomeScreen {
    cursor: usize,
    loading: bool,
    load_error: Option<String>,
    page: usize,
    /// The guidance requests: an update of an older one is dropped, and a
    /// superseded gathering stops early.
    gather: guidance::Gather,
    /// The refresh while Home is on top (module docs).
    watch: watch::Watch,
    guidance: Option<Guidance>,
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
            page: 10,
            gather: guidance::Gather::default(),
            watch: watch::Watch::default(),
            guidance: None,
        }
    }

    /// A new guidance request for project and its code folder (the
    /// current project of ctx when None); every older one is superseded.
    pub(crate) fn request(
        &mut self,
        ctx: &Ctx,
        project: Option<(String, Option<PathBuf>)>,
    ) -> Request {
        match project {
            None => self.gather.next(ctx),
            Some((id, root)) => self.gather.next_for(ctx, Some(id), root),
        }
    }

    /// The entry under the cursor.
    pub fn selected(&self) -> Entry {
        ROWS[self.cursor].entry
    }

    /// The guidance shown now, if any arrived.
    pub fn guidance(&self) -> Option<&Guidance> {
        self.guidance.as_ref()
    }

    /// A new guidance request for the current project of ctx.
    fn refresh(&mut self, ctx: &Ctx) -> Action {
        self.watch.read_now();
        guidance::job(self.request(ctx, None))
    }

    /// Takes a guidance update unless a newer request was made since.
    /// Returns whether it was taken.
    pub fn take_update(&mut self, u: Update) -> bool {
        if !self.gather.takes(&u) {
            return false;
        }
        self.guidance = Some(u.guidance);
        true
    }

    /// The look of the refresh (module docs), on a tick, on focus or on a
    /// key (which looks only after an idle spell).
    fn look(&mut self, ctx: &Ctx, how: watch::Cause) -> Action {
        if self.loading {
            // The first load gathers the guidance itself.
            return Action::None;
        }
        let gather = &mut self.gather;
        // A look reads only what the shown facts were read from; a
        // gathering is a new request for the current project.
        let make = |full: bool| match (full, self.guidance.as_ref()) {
            (false, Some(g)) => {
                Request::for_project(ctx, gather.generation(), g.project.clone(), g.root.clone())
            }
            _ => gather.next(ctx),
        };
        self.watch
            .on(how, self.guidance.as_ref(), make)
            .unwrap_or(Action::None)
    }

    /// What a key does on Home.
    fn key_action(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        match key {
            KeyId::Move => {
                if let Some(n) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, ROWS.len(), self.page, n);
                }
                Action::None
            }
            KeyId::Open => self.open(ctx),
            KeyId::NextStep => match &self.guidance {
                Some(g) => match &g.advice.next {
                    Some(s) => guidance::activate(s.answer, g, ctx),
                    None => Action::None,
                },
                None => Action::None,
            },
            KeyId::AllHints => match &self.guidance {
                Some(g) => Action::Push(Box::new(HintsScreen::new(g.clone(), ctx))),
                None => Action::None,
            },
            KeyId::GitHints => {
                let on = self
                    .guidance
                    .as_ref()
                    .is_some_and(|g| matches!(g.git, GitHints::Read | GitHints::Loading));
                match self.guidance.as_ref().and_then(|g| g.root.clone()) {
                    // On: t turns them off (as the key's help says), then
                    // Home reads its hints again.
                    Some(root) if on => {
                        let req = self.request(ctx, None);
                        let dir = guidance::trust_dir(ctx);
                        Action::spawn(move |r| {
                            let set = dir.and_then(|d| guidance::set_trust(&d, &root, false));
                            let ok = set.is_ok();
                            if !r.send(TrustSet(false, set)) || !ok {
                                return;
                            }
                            guidance::gather(&req, |u| r.send(u));
                        })
                    }
                    _ => match self.guidance.as_ref().and_then(TrustDialog::for_guidance) {
                        Some(d) => Action::Push(Box::new(d)),
                        None => Action::None,
                    },
                }
            }
            KeyId::Project => match &ctx.workspace {
                Some(_) => Action::Push(Box::new(ProjectsScreen::new(ctx))),
                None => Action::err("There is no workspace here, so there is no project to pick."),
            },
            KeyId::Back => Action::note("This is the first screen. q quits."),
            _ => Action::None,
        }
    }

    fn open(&self, ctx: &Ctx) -> Action {
        match self.selected() {
            Entry::Command(c) => start_command(c, ctx),
            Entry::Recipes => Action::Push(Box::new(RecipesScreen::new(ctx))),
            Entry::Guide => Action::Push(Box::new(GuideScreen::new(ctx))),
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
            return "No AI cost. Nothing runs.";
        };
        let spec = c.spec();
        if spec.takes_over_terminal {
            "Uses AI and costs money. deepsec takes over the terminal until it ends."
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
            // Only a paid command carries a mark (the bare cost glyph,
            // explained in help and on the context line), and enrich its
            // git warning; a row without a mark has no AI cost.
            let tag: Vec<Span<'static>> = match r.entry {
                Entry::Command(c) if c.spec().costs_money => vec![
                    Span::styled(t.g.cost.to_string(), t.cost()),
                    Span::raw(" ".repeat(12)),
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

    /// Every line the top block could show, in order (module docs): the
    /// next step, the reminders, the code folder.
    pub fn all_top_lines(&self, ctx: &Ctx) -> Vec<TopLine> {
        let t = &ctx.theme;
        let a = t.ascii;
        let mut out = Vec::new();
        if let Some(e) = &self.load_error {
            out.push(TopLine::new(Mark::Err, clean_line(e, a)));
        }
        match &self.guidance {
            None => out.push(TopLine::new(
                Mark::None,
                clean_line(&format!("Looking at this project{}", t.g.ellipsis), a),
            )),
            Some(g) => {
                if let Some(s) = &g.advice.next {
                    let mark = if s.costs_money {
                        Mark::Cost
                    } else {
                        Mark::None
                    };
                    out.push(
                        TopLine::new(mark, clean_line(&format!("Next: {}", s.words), a))
                            .hint(KeyId::NextStep, "open"),
                    );
                }
                for r in &g.advice.reminders {
                    let mark = if r.count.is_some() {
                        Mark::Warn
                    } else {
                        Mark::None
                    };
                    let mut line = TopLine::new(mark, clean_line(&r.words, a));
                    if r.id == advice::REMINDER_GIT_HINTS_OFF {
                        line = line.hint(KeyId::GitHints, "turn on");
                    }
                    out.push(line);
                }
                if g.git == GitHints::Loading {
                    out.push(TopLine::new(
                        Mark::None,
                        clean_line(
                            &format!(
                                "Reading git for changes deepsec has not reviewed{}",
                                t.g.ellipsis
                            ),
                            a,
                        ),
                    ));
                }
            }
        }
        if ctx.workspace.is_some() {
            // The folder the guidance was read for (guidance::request_root:
            // the one deepsec reads), else the one the project summary names.
            let shown = self
                .guidance
                .as_ref()
                .filter(|g| g.project == ctx.project)
                .and_then(|g| g.root.as_deref());
            let root = match shown
                .or_else(|| ctx.project_summary().and_then(|s| s.root_path.as_deref()))
            {
                Some(r) => clean_line(&tilde(r), a).into_string(),
                None if self.loading => format!("loading{}", t.g.ellipsis),
                None => "unknown".into(),
            };
            out.push(
                TopLine::new(
                    Mark::None,
                    clean_line(&format!("{}{root}", pad("Code folder", 13, t)), a),
                )
                .cut(Fit::Mid),
            );
        }
        out
    }

    /// The lines of the top block within rows (at most
    /// topblock::MAX_LINES): when they do not all fit, the last row says how
    /// many more there are, with the key of the full list.
    pub fn top_lines(&self, ctx: &Ctx, rows: usize) -> Vec<TopLine> {
        let rows = rows.clamp(1, topblock::MAX_LINES);
        let mut all = self.all_top_lines(ctx);
        if all.len() <= rows {
            return all;
        }
        if rows == 1 {
            all.truncate(1);
            return all;
        }
        let more = all.len() - (rows - 1);
        all.truncate(rows - 1);
        all.push(
            TopLine::new(
                Mark::None,
                clean_line(
                    &format!("{more} more line{}", if more == 1 { "" } else { "s" }),
                    ctx.theme.ascii,
                ),
            )
            .hint(KeyId::AllHints, "all hints"),
        );
        all
    }

    /// Rows the top block may take in a body this high.
    fn top_rows(height: u16) -> usize {
        (height.saturating_sub(MIN_LIST_ROWS + 2) as usize).clamp(1, topblock::MAX_LINES)
    }

    /// Whether t can turn git hints on or off: a code folder whose hints
    /// are off (Home offers them) or on (t turns them off).
    fn hints_offered(&self) -> bool {
        self.guidance
            .as_ref()
            .is_some_and(|g| g.git != GitHints::NoFolder && g.root.is_some())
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

/// The code folder of a project in a list.
fn root_of(projects: &[ProjectSummary], id: &str) -> Option<PathBuf> {
    projects
        .iter()
        .find(|p| p.id == id)
        .and_then(|p| p.root_path.clone())
}

impl Screen for HomeScreen {
    fn title(&self) -> String {
        "Home".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        let mut k = vec![KeyId::Move, KeyId::Open];
        if self
            .guidance
            .as_ref()
            .is_some_and(|g| g.advice.next.is_some())
        {
            k.push(KeyId::NextStep);
        }
        if self.guidance.is_some() {
            k.push(KeyId::AllHints);
        }
        if self.hints_offered() {
            k.push(KeyId::GitHints);
        }
        k.extend([KeyId::Project, KeyId::Quit]);
        k
    }

    fn key_help(&self, key: KeyId) -> Option<&'static str> {
        (key == KeyId::Open).then_some(
            "Open the selected row. A command opens its steps (model, thinking, settings, review); nothing runs before you confirm on the review screen. findings and past runs open their lists.",
        )
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        self.watch.read_now();
        let req = self.request(ctx, None);
        let Some(ws) = ctx.workspace.clone() else {
            return guidance::job(req);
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
            // The one root function (guidance::request_root), as every
            // other request of Home.
            let root = match (&projects, &project) {
                (Ok(list), Some(id)) => guidance::request_root(&ws, id, root_of(list, id)),
                _ => None,
            };
            if !r.send(Loaded {
                projects,
                project: project.clone(),
            }) {
                return;
            }
            let req = req.with_project(project, root);
            guidance::gather(&req, |u| r.send(u));
        })
    }

    fn on_resume(&mut self, ctx: &Ctx) -> Action {
        if self.loading {
            // The first load is still going; it gathers the guidance itself.
            return Action::None;
        }
        self.refresh(ctx)
    }

    fn on_tick(&mut self, ctx: &Ctx) -> Action {
        self.look(ctx, watch::Cause::Tick)
    }

    fn on_focus(&mut self, ctx: &Ctx) -> Action {
        self.look(ctx, watch::Cause::Focus)
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let msg = match msg.downcast::<Update>() {
            Ok(u) => {
                self.take_update(*u);
                return Action::None;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<watch::Looked>() {
            Ok(l) if self.watch.looked(&l) => {
                let req = self.gather.next(ctx);
                return self.watch.gather_with(req);
            }
            Ok(_) => return Action::None,
            Err(m) => m,
        };
        let msg = match msg.downcast::<watch::Gathered>() {
            Ok(g) => {
                if let Some(u) = self.watch.gathered(*g) {
                    self.take_update(u);
                }
                return Action::None;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<TrustSet>() {
            Ok(t) => return super::hints::trust_result_note(t.0, &t.1, ctx.theme.ascii),
            Err(m) => m,
        };
        if let Ok(l) = msg.downcast::<Loaded>() {
            let l = *l;
            self.loading = false;
            let mut actions = Vec::new();
            match l.projects {
                Ok(p) => actions.push(Action::SetProjects(p)),
                Err(e) => self.load_error = Some(format!("cannot read projects: {e}")),
            }
            // A project made current meanwhile (the picker, or the app
            // reading the list for an early launch) stays current; its
            // guidance is its own request.
            match l.project {
                Some(p) if ctx.project.is_none() => actions.push(Action::SetProject(p)),
                p if ctx.project.is_some() && ctx.project != p => {
                    actions.push(self.refresh(ctx));
                }
                _ => {}
            }
            return Action::Batch(actions);
        }
        Action::None
    }

    fn on_return(&mut self, value: Box<dyn Any>, ctx: &Ctx) -> Action {
        let value = match value.downcast::<TrustChoice>() {
            Ok(c) => {
                let req = self.request(ctx, None);
                let dir = guidance::trust_dir(ctx);
                return Action::spawn(move |r| {
                    let set = dir.and_then(|d| super::hints::save_trust(&d, &c));
                    let ok = set.is_ok();
                    if !r.send(TrustSet(true, set)) || !ok {
                        return;
                    }
                    guidance::gather(&req, |u| r.send(u));
                });
            }
            Err(v) => v,
        };
        let Ok(p) = value.downcast::<ProjectChosen>() else {
            return Action::None;
        };
        let id = p.0;
        self.guidance = None;
        self.watch.read_now();
        let root = match &ctx.workspace {
            Some(ws) => guidance::request_root(ws, &id, root_of(&ctx.projects, &id)),
            None => root_of(&ctx.projects, &id),
        };
        let req = self.request(ctx, Some((id.clone(), root)));
        Action::Batch(vec![
            Action::SetProject(id.clone()),
            Action::ok(format!(
                "Project is now {}.",
                clean_line(&id, ctx.theme.ascii)
            )),
            guidance::job(req),
        ])
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        // A key after an idle spell catches the refresh up first.
        let caught = self.look(ctx, watch::Cause::Key);
        let a = self.key_action(key, ev, ctx);
        match caught {
            Action::None => a,
            c => Action::Batch(vec![c, a]),
        }
    }

    /// DESIGN.md §8.1: the top block, then the Commands box under it; at
    /// 120 columns and more the box keeps its 72 cells and nothing explains
    /// beside it (the summary is on the context line, the rest under ?).
    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let top = self.top_lines(ctx, Self::top_rows(area.height));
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

    /// The one-line summary of the selected row (DESIGN.md §8.1); a paid
    /// command adds what its mark means.
    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let r = &ROWS[self.cursor];
        match r.entry {
            Entry::Command(c) if c.spec().costs_money => Line::from(vec![
                Span::raw(format!("{} ", r.summary)),
                Span::styled(ctx.theme.g.cost.to_string(), ctx.theme.cost()),
                Span::raw(" Uses AI and costs money."),
            ]),
            _ => Line::raw(r.summary),
        }
    }

    fn help_extra(&self, ctx: &Ctx) -> Vec<crate::ui::help::Section> {
        let mut out = vec![self.selected_help()];
        out.extend(self.workspace_help(ctx));
        out.push(crate::glossary::section(crate::glossary::ADVICE));
        out
    }
}

#[cfg(test)]
mod tests;
