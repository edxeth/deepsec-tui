//! Past runs (DESIGN.md §8.9): the run records of the current project,
//! newest first, and one true action per kind of run ([Offer]).
//!
//! Records are read off the UI thread. The process is the authority, not
//! the phase: a run is called running while its pid is alive and belongs to
//! a deepsec process on this host, also when its record says `error`
//! (deepsec 2.3.16 writes `error` on SIGINT or SIGTERM and goes on with its
//! batches, flushActiveRuns cli.mjs 48130-48152, then writes `done`). A
//! record that still says running with its process gone was killed (deepsec
//! marks every orderly end). Nothing here starts a run: r opens the Review
//! (or the model step, or the settings) of a new run.
//!
//! Why a new run and not a resume by run id (deepsec 2.3.16 cli.mjs): a
//! process resumed with `--run-id` skips the files its own run still holds
//! (`r.lockedByRunId !== runId`, 72756), while a new run takes them back
//! once their run has ended (isReclaimableLock 72703-72717); and `process
//! --run-id` without a file option selects every pending and error file
//! (72748-72757), so a resumed change check loses its file list. A resumed
//! revalidate selects its findings exactly as a new one does (73123-73133;
//! the id only names the record, 73099-73110). No case was found where the
//! resume is the better action, so Past runs offers none; a run id typed in
//! the settings still resumes, under the run lock (launch::check_resume).

use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;

use super::models::smart_match;
use crate::advice::{Life, Rerun, RunState, rerun_of};
use crate::app::ctx::Ctx;
use crate::app::draft::RecipeRef;
use crate::app::draft::{Draft, ModelChoice};
use crate::app::guidance;
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::launch::{RunLife, run_life};
use crate::app::screen::{Action, Msg, Screen};
use crate::deepsec::recipe_ids;
use crate::deepsec::{CommandId, ThinkingLevel};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, width};
use crate::ui::theme::Theme;
use crate::ui::time::{parse_iso, short_local};
use crate::ui::widgets::{
    Piece, context_clean, draw_empty, draw_lines, filter_context, list_row_clean, pane, pane_marks,
    scroll_offset,
};
use crate::workspace::{self, LoadWarning, RunKind, RunRecord};

/// The state shown in the State column: the one rule of [RunState] that
/// Home's advice and the project picker use too.
type State = RunState;

/// One run, with every text from the record already cleaned.
#[derive(Clone, Debug)]
struct RunRow {
    /// The record file it was read from.
    path: std::path::PathBuf,
    id: String,
    kind: Option<RunKind>,
    kind_text: String,
    /// What the run covered (a direct run's source label).
    scope: workspace::RunScope,
    /// A triage run (recorded as revalidate, agentType triage).
    triage: bool,
    state: State,
    /// The phase as recorded: the re-check before a re-run asks
    /// [RunState::of] again with it.
    phase: Option<workspace::RunPhase>,
    pid: Option<u64>,
    hostname: Option<String>,
    /// The recorded host name, cleaned (for a run on another machine).
    host: String,
    started: Option<i64>,
    ended: Option<i64>,
    files: Option<f64>,
    /// Missing in the record: the theme's dash is drawn.
    outcome: Option<String>,
    cost: Option<f64>,
    /// files, outcome and cost are what the file records hold so far (the
    /// run ended before deepsec wrote its totals): drawn with '+'.
    so_far: bool,
    /// processorConfig.model as recorded (only compared with the catalog).
    raw_model: Option<String>,
    model: Option<String>,
    /// processorConfig.modelConfig.thinkingLevel, cleaned.
    thinking: Option<String>,
    /// The pass of a stopped full process run, from its own history
    /// entries (read only for such a run).
    pass: workspace::RunPass,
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
    /// Opens the new run that r asks for.
    rerun: Rerunner,
    error: Option<String>,
    cursor: usize,
    filter: String,
    typing: bool,
    page: usize,
}

impl RunsScreen {
    /// Opened from Home (past runs row) for ctx.workspace and ctx.project.
    pub fn new(ctx: &Ctx) -> Self {
        RunsScreen {
            project: ctx.project.clone(),
            rows: Vec::new(),
            unreadable: Vec::new(),
            loading: false,
            rerun: Rerunner::default(),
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
                r.state.word(),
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
    fn act(&mut self, ctx: &Ctx) -> Action {
        let Some(row) = self.selected().cloned() else {
            return Action::None;
        };
        let offer = offer(&row);
        match &offer {
            Offer::Nothing => {
                return Action::note("This run finished; there is nothing to run again.");
            }
            Offer::Other => {
                return Action::note(format!(
                    "deepsec-tui cannot run this {} run again.",
                    row.kind_text
                ));
            }
            Offer::Scan => return super::start_command(CommandId::Scan, ctx),
            _ => {}
        }
        // The process may have started or ended since the list was read; a
        // run whose record says error may still be going (see the module).
        // The same rule as the State column, asked again now.
        let now = RunState::of(row.phase.as_ref(), || {
            match run_life(row.pid, row.hostname.as_deref()) {
                RunLife::Alive => Life::Alive,
                RunLife::Dead => Life::Dead,
                // deepsec's hour does not run backwards: a run already
                // past it stays past it.
                RunLife::Elsewhere(_) if row.state == State::ElsewhereOld => Life::ElsewhereOld,
                RunLife::Elsewhere(_) => Life::Elsewhere,
            }
        });
        match now {
            State::Running => {
                return Action::warn(
                    "This run is still going in another terminal. Run it again once it stops.",
                );
            }
            State::Elsewhere => {
                return Action::warn(format!(
                    "This run is recorded as running on {}; deepsec-tui cannot check that machine. Look at it there.",
                    row.host
                ));
            }
            _ => {}
        }
        let Some(project) = self.project.clone() else {
            return Action::None;
        };
        let prev = Previous {
            raw_model: row.raw_model.clone(),
            model: row.model.clone(),
            thinking: row.thinking.clone(),
            // deepsec records neither the severity, the force setting nor
            // the filter of a re-check, nor any setting of a process run.
            settings: None,
            pass: row.pass,
        };
        self.rerun.open(offer, &project, &prev, ctx)
    }
}

/// What made a stopped re-check that run: its
/// severity floor, whether it re-checked findings that have a verdict
/// (`--force`; without it deepsec skips them, cli.mjs 73127) and its path
/// filter. A re-run keeps them when the stopped run's settings are known.
const RECHECK_KEEPS: [&str; 3] = ["min-severity", "force", "filter"];

/// What the note says when a re-check whose settings deepsec did not
/// record is run again.
const RECHECK_NOT_KEPT: &str = "deepsec does not record the severity, the force setting or the path filter of a re-check, so this one re-checks HIGH and up that have no verdict yet. Change the settings if the stopped one checked more.";

/// What made a stopped full process run that run and is kept by its re-run
/// when the run's settings are known (the run view): the pass
/// (`--reinvestigate`: without it the held files are reviewed outside the
/// pass and the next pass run pays for them again),
/// which files it takes (path filter, types, code folder) and its file
/// limit. The recipe's limit stays when the stopped run had none.
const PROCESS_KEEPS: [&str; 5] = [
    "reinvestigate",
    "filter",
    "only-slugs",
    "skip-slugs",
    "root",
];

/// What the note says when a stopped process run is run again and no file
/// of it finished, so its entries cannot tell whether it was a new pass.
pub(crate) const PASS_NOT_KNOWN: &str = "No file of the stopped AI review finished, so deepsec-tui cannot tell whether it was a new pass (--reinvestigate): deepsec does not record that in its run record. This runs it as a plain review. If it was a pass, go back and open 'Look at everything again with a new pass' instead: files reviewed outside the pass are read again, at a new cost, when the pass reaches them.";

/// Makes a re-run draft of a full process run (rerun-process) the run that
/// stopped: with its settings when they are known, else with the pass its
/// history entries name. Returns the note to show when the pass cannot be
/// told. Home (recipes::open) and Past runs and the run view use it.
pub(crate) fn rerun_process(
    d: &mut Draft,
    settings: Option<&crate::deepsec::Values>,
    pass: workspace::RunPass,
) -> Option<&'static str> {
    if let Some(stopped) = settings {
        for k in PROCESS_KEEPS {
            match stopped.get(k) {
                Some(v) => d.values.insert(k.to_string(), v.clone()),
                None => d.values.remove(k),
            };
        }
        if let Some(l) = stopped.get("limit") {
            d.values.insert("limit".to_string(), l.clone());
        }
        return None;
    }
    match pass {
        workspace::RunPass::Pass(n) => {
            d.values.insert("reinvestigate".to_string(), n.to_string());
            None
        }
        workspace::RunPass::Plain => None,
        workspace::RunPass::Unknown => Some(PASS_NOT_KNOWN),
    }
}

/// What a recorded cost of 0 means.
/// Said after the glossary's sentence for a recorded cost of 0.
const MAX_COST_NOTE: &str = "--max-cost-usd cannot stop such a model.";

/// The glossary term of a run state word that needs one.
fn state_term(s: &State) -> Option<&'static crate::glossary::Term> {
    match s {
        State::EndedEarly => Some(&crate::glossary::ENDED_EARLY),
        State::Killed => Some(&crate::glossary::KILLED),
        State::ElsewhereOld => Some(&crate::glossary::NOT_KNOWN),
        _ => None,
    }
}

/// What the note says when a change check is run again.
const LIST_NOT_KEPT: &str =
    "deepsec did not keep the list of files of that check, so it is made again now.";

/// The model and level of the run that is run again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Previous {
    /// `provider/id` as deepsec got it (compared with the Pi config).
    pub raw_model: Option<String>,
    /// The same, cleaned for display.
    pub model: Option<String>,
    /// The thinking level, as deepsec names it.
    pub thinking: Option<String>,
    /// The stopped run's settings, when they are known (the run view);
    /// `None` from a run record, which does not hold them.
    pub settings: Option<crate::deepsec::Values>,
    /// The pass of a stopped full process run by its history entries
    /// (used when `settings` is None).
    pub pass: workspace::RunPass,
}

/// Opens the new run of an [Offer]: Past runs and the run view use it, so
/// both offer the same run for the same kind of run. A change check whose
/// list is made again waits for git to be read; the screen hands its
/// messages to [Rerunner::on_message].
#[derive(Debug, Default)]
pub(crate) struct Rerunner {
    /// A change check asked for while git is read again: the recipe id,
    /// and the generation of the guidance request.
    pending: Option<(&'static str, u64)>,
    gather: guidance::Gather,
}

impl Rerunner {
    /// The action for an offer that runs something again (Rerun or
    /// Check); Action::None for the others. Never sets a run id.
    pub(crate) fn open(
        &mut self,
        offer: Offer,
        project: &str,
        prev: &Previous,
        ctx: &Ctx,
    ) -> Action {
        let project = project.to_string();
        match offer {
            Offer::Rerun(id) => match rerun_draft(id, &project) {
                Ok(mut d) if d.command == CommandId::Revalidate => match &prev.settings {
                    Some(stopped) => {
                        for k in RECHECK_KEEPS {
                            match stopped.get(k) {
                                Some(v) => d.values.insert(k.to_string(), v.clone()),
                                None => d.values.remove(k),
                            };
                        }
                        open_draft(d, prev, ctx, true)
                    }
                    None => Action::Batch(vec![
                        open_draft(d, prev, ctx, true),
                        Action::note(RECHECK_NOT_KEPT),
                    ]),
                },
                Ok(mut d) if d.command == CommandId::Process => {
                    match rerun_process(&mut d, prev.settings.as_ref(), prev.pass) {
                        None => open_draft(d, prev, ctx, true),
                        Some(note) => {
                            Action::Batch(vec![open_draft(d, prev, ctx, true), Action::warn(note)])
                        }
                    }
                }
                Ok(d) => open_draft(d, prev, ctx, true),
                Err(e) => Action::err(clean_line(&e, ctx.theme.ascii).into_string()),
            },
            Offer::Check(Rerun::Recipe(id)) => {
                // The list is made again now: read the facts (and git, for
                // a trusted code folder) first; on_message opens the check.
                let req = self.gather.next(ctx);
                self.pending = Some((id, self.gather.generation()));
                Action::Batch(vec![
                    Action::note(format!(
                        "{LIST_NOT_KEPT} Reading the changed files{}",
                        ctx.theme.g.ellipsis
                    )),
                    guidance::job(req),
                ])
            }
            Offer::Check(Rerun::Diff(r)) => {
                let d = match super::recipes::rerun_check_draft(Some(r.clone()), &project, ctx) {
                    Ok(d) => d,
                    Err(e) => return Action::err(clean_line(&e, ctx.theme.ascii).into_string()),
                };
                Action::Batch(vec![
                    open_draft(d, prev, ctx, true),
                    Action::note(format!(
                        "A new check: deepsec lists the files changed against {} again itself.",
                        clean_line(&r, ctx.theme.ascii)
                    )),
                ])
            }
            Offer::Check(Rerun::Lost) => {
                let d = match super::recipes::rerun_check_draft(None, &project, ctx) {
                    Ok(d) => d,
                    Err(e) => return Action::err(clean_line(&e, ctx.theme.ascii).into_string()),
                };
                Action::Batch(vec![
                    open_draft(d, prev, ctx, false),
                    Action::warn(
                        "deepsec kept no list of the files of this run; choose the files again in the settings.",
                    ),
                ])
            }
            _ => Action::None,
        }
    }

    /// Takes the guidance update of a pending check and opens the check
    /// once git was read (or not read at all: hints off, no folder).
    /// Hands back every other message.
    pub(crate) fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Result<Action, Msg> {
        let u = msg.downcast::<guidance::Update>()?;
        let Some((id, generation)) = self.pending else {
            return Ok(Action::None);
        };
        if u.generation != generation || u.guidance.git == guidance::GitHints::Loading {
            return Ok(Action::None);
        }
        self.pending = None;
        Ok(super::recipes::open_recipe(id, &u.guidance, ctx))
    }
}

/// The true action for a run (DESIGN.md §8.9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// It finished: nothing.
    Nothing,
    /// Its process is alive here, or it is recorded on another host.
    Live,
    /// A full process, revalidate or triage run that stopped: a new run
    /// through this re-run recipe (its careful values), never a resume.
    Rerun(&'static str),
    /// A change check (direct mode) that stopped: the matching check, with
    /// its list made again now.
    Check(Rerun),
    /// A scan that failed: the scan again.
    Scan,
    /// Nothing deepsec-tui can repeat (an unknown kind or phase).
    Other,
}

fn offers_run(o: &Offer) -> bool {
    matches!(o, Offer::Rerun(_) | Offer::Check(_) | Offer::Scan)
}

fn offer(r: &RunRow) -> Offer {
    match &r.state {
        State::Running | State::Elsewhere => return Offer::Live,
        State::Done => return Offer::Nothing,
        State::EndedEarly | State::Killed | State::ElsewhereOld => {}
        State::Other(_) | State::Unknown => return Offer::Other,
    }
    stopped_offer(
        r.kind.as_ref(),
        &r.scope,
        r.triage,
        matches!(r.state, State::EndedEarly | State::Killed),
    )
}

/// The new run for a run of this kind that stopped before it finished
/// (failed, stopped, or out of credits), shared by Past runs and the run
/// view. `triage`: a triage run, which deepsec records as revalidate.
/// `failed`: the run ended without finishing for sure (a scan is run
/// again only then, not when it is only recorded elsewhere).
pub(crate) fn stopped_offer(
    kind: Option<&RunKind>,
    scope: &workspace::RunScope,
    triage: bool,
    failed: bool,
) -> Offer {
    match (kind, scope) {
        (Some(RunKind::Scan), _) if failed => Offer::Scan,
        (Some(RunKind::Process), workspace::RunScope::Full) => {
            Offer::Rerun(recipe_ids::RERUN_PROCESS)
        }
        (Some(RunKind::Process), workspace::RunScope::Direct { source }) => {
            Offer::Check(rerun_of(source.as_deref()))
        }
        (Some(RunKind::Revalidate), _) if triage => Offer::Rerun(recipe_ids::RERUN_TRIAGE),
        (Some(RunKind::Revalidate), _) => Offer::Rerun(recipe_ids::RERUN_REVALIDATE),
        _ => Offer::Other,
    }
}

/// The draft of a re-run recipe: its careful values, the project, and the
/// recipe (so it is not saved as last-used settings). No run id.
fn rerun_draft(id: &'static str, project: &str) -> Result<Draft, String> {
    use crate::deepsec::{RecipeContext, recipe, settings_for};
    let r = recipe(id).ok_or_else(|| format!("recipe {id} is not in the table"))?;
    let ctx = RecipeContext {
        project: Some(project.to_string()),
        ..Default::default()
    };
    let s = settings_for(r, &ctx).map_err(|e| e.to_string())?;
    let mut d = Draft::new(r.command);
    d.values = s.settings.values;
    d.values.extend(s.context_values);
    if r.command.spec().field("project-id").is_some() {
        d.values.insert("project-id".into(), project.to_string());
    }
    d.recipe = Some(RecipeRef {
        id: id.to_string(),
        file_set: None,
    });
    Ok(d)
}

/// The model and thinking level of the stopped run, set on the draft of
/// its re-run (Past runs, the run view, and Home's re-run recipes): the
/// level as recorded, or a note on the Review that the record holds none
/// (D9). Returns the model when the Pi config has it.
pub(crate) fn with_previous_model(
    draft: &mut Draft,
    row: &Previous,
    cfg: &crate::config::Config,
) -> Option<ModelChoice> {
    draft.thinking = row.thinking.as_deref().and_then(ThinkingLevel::parse);
    // The run view knows the stopped run's settings: no level there was
    // deepsec's default, not a gap in a record.
    draft.thinking_unrecorded = draft.thinking.is_none() && row.settings.is_none();
    row.raw_model.as_deref().and_then(|m| {
        let (prov, id) = m.split_once('/')?;
        let p = cfg.providers.iter().find(|p| p.name == prov)?;
        let e = p.models.iter().find(|x| x.entry.id == id)?;
        Some(ModelChoice {
            provider: p.name.clone(),
            id: e.entry.id.clone(),
            name: e.entry.name.clone(),
        })
    })
}

/// Open a draft for a run again: with the run's model and level when the
/// Pi config has the model (the Review when review, else the settings),
/// else the model step.
fn open_draft(mut draft: Draft, row: &Previous, ctx: &Ctx, review: bool) -> Action {
    if !draft.uses_model() {
        return if review {
            Action::Push(Box::new(super::review::ReviewScreen::new(draft, ctx)))
        } else {
            Action::Push(Box::new(super::form::FormScreen::new(draft, ctx)))
        };
    }
    let Some(cfg) = ctx.config() else {
        return Action::Push(Box::new(super::error::ErrorScreen::pi(ctx, true)));
    };
    {
        let model = with_previous_model(&mut draft, row, cfg);
        match model {
            Some(m) => {
                draft.model = Some(m);
                // The run pins its provider like any new one.
                draft.sync_provider_pin(crate::app::launch::config_sets_ai_route(ctx));
                if review {
                    Action::Push(Box::new(super::review::ReviewScreen::new(draft, ctx)))
                } else {
                    Action::Push(Box::new(super::form::FormScreen::new(draft, ctx)))
                }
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
}

impl RunsScreen {
    fn header_spans(&self, t: &Theme, wide: bool, run_w: usize) -> Vec<Piece> {
        let h = |s: String| Piece::new(clean_line(&s, t.ascii), t.dim());
        let mut s = vec![
            h(left("Started", 14, t)),
            h(left("Command", 12, t)),
            h(left("State", 15, t)),
        ];
        if wide {
            s.push(h(right("Files", 9, t)));
        }
        s.push(h(right("Outcome", 12, t)));
        s.push(h(right("Cost", COST_W, t)));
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
        let word = r.state.word();
        let mut s = vec![
            cl(left(&started, 14, t)),
            cl(left(&r.kind_text, 12, t)),
            Piece::new(glyph, style),
            Piece::raw(" "),
            cl(left(word, 13, t)),
        ];
        // '+': recorded so far, the real figure can be higher.
        let more = |s: String| if r.so_far { format!("{s}+") } else { s };
        if wide {
            s.push(cl(right(&more(count(r.files, dash)), 9, t)));
        }
        let outcome = r.outcome.clone().map_or_else(|| dash.to_string(), &more);
        s.push(cl(right(&outcome, 12, t)));
        let cost = match r.cost {
            Some(_) => more(cost_text(r, dash)),
            None => cost_text(r, dash),
        };
        s.push(cl(right(&cost, COST_W, t)));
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
/// Fits "unreported+" (ui::money::NONE_REPORTED_SHORT of a stopped run,
/// recorded so far) and "$1234.56+", with the gap before it.
const COST_W: usize = 12;
/// Started + Command + State + Files + Outcome + Cost + 2 gaps + Model + gap.
const WIDE_FIXED: usize = 14 + 12 + 15 + 9 + 12 + COST_W + 2 + MODEL_W + 2;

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

fn state_look(s: &State, t: &Theme) -> (&'static str, Style) {
    match s {
        State::Done => (t.g.ok, t.ok()),
        State::EndedEarly => (t.g.err, t.err()),
        State::Running | State::Elsewhere => (t.g.running, t.fill()),
        State::Killed | State::ElsewhereOld => (t.g.unfinished, t.warn()),
        State::Other(_) | State::Unknown => ("?", t.text()),
    }
}

/// A count from the record, or the dash when it is missing.
fn count(n: Option<f64>, dash: &str) -> String {
    match n {
        Some(v) if v.is_finite() && v >= 0.0 => format!("{}", v.round() as u64),
        _ => dash.to_string(),
    }
}

/// DESIGN.md §8.9: a scan has no AI cost (the dash, as for a count that
/// does not apply); a missing cost is unknown, never $0 (ui::money).
fn cost_text(r: &RunRow, dash: &str) -> String {
    match r.cost {
        None if r.kind == Some(RunKind::Scan) => dash.to_string(),
        Some(0.0) => crate::ui::money::NONE_REPORTED_SHORT.to_string(),
        c => crate::ui::money::usd(c),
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
pub(crate) fn thinking_of(data_root: &Path, path: &Path) -> Option<String> {
    let v: serde_json::Value =
        serde_json::from_slice(&workspace::read_record(data_root, path).ok()?).ok()?;
    v.pointer("/processorConfig/modelConfig/thinkingLevel")?
        .as_str()
        .map(String::from)
}

fn to_row(
    r: RunRecord,
    data_root: &Path,
    files: Option<&workspace::FileSummary>,
    ascii: bool,
) -> RunRow {
    let c = |s: &str| clean_line(s, ascii).into_string();
    // The same rule as the advice on Home and the project picker.
    let state = match RunState::of(r.phase.as_ref(), || {
        guidance::life_of(&r, files, guidance::now_secs())
    }) {
        State::Other(p) => State::Other(c(&p)),
        s => s,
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
        scope: r.scope(),
        triage: r.is_triage(),
        state,
        phase: r.phase.clone(),
        pid: r.pid,
        hostname: r.hostname.clone(),
        host: c(r.hostname.as_deref().unwrap_or_default()),
        started,
        ended: r.completed_at.as_deref().and_then(parse_iso),
        files,
        outcome,
        cost: r.cost_usd(),
        so_far: false,
        pass: workspace::RunPass::Unknown,
        model: r.model.as_deref().map(c),
        raw_model: r.model.clone(),
        thinking: thinking_of(data_root, &r.record_path).map(|t| c(&t)),
        path: r.record_path.clone(),
    }
}

fn load(
    ws: &workspace::Workspace,
    project: &str,
    ascii: bool,
) -> Result<(Vec<RunRow>, Vec<LoadWarning>), String> {
    let list = workspace::list_runs(ws, project).map_err(|e| e.to_string())?;
    // The file locks decide whether a run on another machine is past
    // deepsec's hour (guidance::life_of).
    let files = workspace::summarize_files(ws, project).ok();
    let mut rows: Vec<(String, RunRow)> = list
        .runs
        .into_iter()
        .map(|r| {
            (
                r.run_id.clone(),
                to_row(r, &ws.data_root, files.as_ref(), ascii),
            )
        })
        .collect();
    // A run that ended before deepsec wrote its totals: what its file
    // records hold (one more pass over them, only when such a run exists).
    // A stopped full process run is run again as the pass it was, which
    // only its history entries tell.
    let want: std::collections::BTreeSet<String> = rows
        .iter()
        .filter(|(_, r)| lacks_totals(r) || stopped_full_process(r))
        .map(|(id, _)| id.clone())
        .collect();
    if !want.is_empty() {
        // Not readable: the rows stay as the run records say (unknown).
        let recorded = workspace::recorded_so_far(ws, project, &want).unwrap_or_default();
        for (id, row) in &mut rows {
            let Some(s) = recorded.get(id) else { continue };
            row.pass = s.pass();
            if lacks_totals(row) && !s.is_empty() {
                row.files = Some(s.files_analyzed as f64);
                row.outcome = Some(format!("{} new", s.findings));
                row.cost = s.cost_usd;
                row.so_far = true;
            }
        }
    }
    Ok((rows.into_iter().map(|(_, r)| r).collect(), list.warnings))
}

/// A process run that ended early or was killed with no totals in its
/// record (deepsec writes them only at an orderly end).
fn lacks_totals(r: &RunRow) -> bool {
    r.kind == Some(RunKind::Process)
        && matches!(r.state, State::EndedEarly | State::Killed)
        && r.files.is_none()
        && r.outcome.is_none()
        && r.cost.is_none()
}

/// A full process run that Past runs offers to run again.
fn stopped_full_process(r: &RunRow) -> bool {
    r.kind == Some(RunKind::Process)
        && r.scope == workspace::RunScope::Full
        && matches!(
            r.state,
            State::EndedEarly | State::Killed | State::ElsewhereOld
        )
}

/// The context part of a run with figures recorded so far.
fn so_far_text(r: &RunRow) -> Option<String> {
    if !r.so_far {
        return None;
    }
    let files = count(r.files, "?");
    let files = if files == "1" {
        "1 file".to_string()
    } else {
        format!("{files} files")
    };
    let findings = r.outcome.as_deref().unwrap_or("0 new");
    let cost = match r.cost {
        Some(c) => crate::ui::money::usd(Some(c)),
        None => "cost unknown".to_string(),
    };
    Some(format!(
        "so far recorded: {files}, {findings} findings, {cost}"
    ))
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
        // DESIGN.md §5 hint priority: help, move, run again, back, filter,
        // quit. enter does what r does (quiet_keys); r is hinted only where
        // it runs something again, and elsewhere says why not.
        if self.selected().is_some_and(|r| offers_run(&offer(r))) {
            vec![
                KeyId::Move,
                KeyId::Run,
                KeyId::Back,
                KeyId::Filter,
                KeyId::Quit,
            ]
        } else {
            vec![KeyId::Move, KeyId::Back, KeyId::Filter, KeyId::Quit]
        }
    }

    fn quiet_keys(&self) -> Vec<KeyId> {
        if self.typing {
            Vec::new()
        } else if self.selected().is_some_and(|r| offers_run(&offer(r))) {
            vec![KeyId::Open]
        } else {
            // r still answers: why nothing runs again.
            vec![KeyId::Open, KeyId::Run]
        }
    }

    fn key_help(&self, key: KeyId) -> Option<&'static str> {
        match key {
            KeyId::Run => Some(
                "Run the selected run again as a new run: its review screen (or the settings) opens first, with careful values; a stopped change check lists its files again now. Nothing runs before you confirm. enter does the same.",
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
        let msg = match self.rerun.on_message(msg, ctx) {
            Ok(a) => return a,
            Err(m) => m,
        };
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
            KeyId::Run | KeyId::Open => self.act(ctx),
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
        let total = self.rows.len();
        let vis = self.visible();
        let right_text = if self.loading || self.error.is_some() || project.is_none() {
            String::new()
        } else if self.filter.is_empty() {
            format!("{total} run{}", if total == 1 { "" } else { "s" })
        } else {
            format!("{} of {total} match", vis.len())
        };
        // The header names the screen and the project.
        let block = pane(t, "", Some(clean_line(&right_text, t.ascii)), true);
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
            State::Elsewhere => Some(format!("running on {}", r.host)),
            State::ElsewhereOld => Some(format!(
                "recorded as running on {}, which deepsec-tui cannot see; check it first, r runs it again here",
                r.host
            )),
            _ if offers_run(&offer(r)) => Some("r runs it again".to_string()),
            _ => None,
        };
        parts.extend(action);
        if let Some(s) = so_far_text(r) {
            parts.push(s);
            parts.push(
                "deepsec wrote no totals for this run; a batch lost at its end is not included"
                    .to_string(),
            );
        } else if !wide && let Some(n) = r.files {
            parts.push(format!("{} files", count(Some(n), "?")));
        }
        if r.cost == Some(0.0) {
            parts.push(format!(
                "{}: {} {MAX_COST_NOTE}",
                crate::ui::money::NONE_REPORTED,
                crate::glossary::UNREPORTED.sentence
            ));
        }
        if let (Some(a), Some(b)) = (r.started, r.ended) {
            parts.push(format!("took {}", duration_text(b - a)));
        }
        // DESIGN.md §6 Glossary: the state word, when there is room.
        if let Some(term) = state_term(&r.state) {
            parts.push(term.line());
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
                    (
                        g.ok.to_string(),
                        "done: the run finished, also one that finished after a stop request.".to_string(),
                    ),
                    (g.err.to_string(), crate::glossary::ENDED_EARLY.line()),
                    (g.unfinished.to_string(), crate::glossary::KILLED.line()),
                    (g.unfinished.to_string(), crate::glossary::NOT_KNOWN.line()),
                    (
                        String::new(),
                        "r runs a run that ended early, was killed or is not known again as a new run; deepsec lets it take the files of a run that is not known back."
                            .to_string(),
                    ),
                    (
                        g.running.to_string(),
                        "running: its deepsec process is still alive, also when its record says error after a stop request (deepsec goes on until it ends).".to_string(),
                    ),
                ],
            ),
            (
                "Cost".to_string(),
                vec![(
                    "$".to_string(),
                    "The total deepsec recorded for the run. unknown: deepsec recorded none."
                        .to_string(),
                ), (
                    String::new(),
                    format!("{} {MAX_COST_NOTE}", crate::glossary::UNREPORTED.line()),
                ), (
                    "+".to_string(),
                    "The run ended before deepsec wrote its totals: files, new findings and cost are what its file records hold so far. A batch lost at the stop is not in them; deepsec records no cost for it."
                        .to_string(),
                )],
            ),
        ];
        out.push(crate::glossary::section(&[&crate::glossary::PASS]));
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

    // A finished run offers nothing: r is not hinted, stays on the list and
    // says so.
    #[test]
    fn done_run_offers_nothing() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        let rows = render(&mut app, 120, 36);
        assert!(!rows[35].contains("r review"), "{}", rows[35]);
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs"]);
        assert!(app.note().unwrap().text.contains("nothing to run again"));
        assert!(!context(&mut app, 120, 36).contains("runs it again"));
    }

    // An interrupted full process run is run again as a new run through the
    // re-run recipe (limit 50), with the run's model, level and project, and
    // no run id: a resume would skip the files the old run still holds
    // (cli.mjs 72756). Nothing runs.
    #[test]
    fn unfinished_process_run_opens_a_new_careful_run() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Down);
        assert!(context(&mut app, 120, 36).contains("r runs it again"));
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
        let screen = render(&mut app, 200, 50).join("\n");
        assert!(!screen.contains("--run-id"), "{screen}");
        assert!(screen.contains("--limit 50"), "{screen}");
        assert!(screen.contains("--project-id web-store"), "{screen}");
        assert!(screen.contains("--model alpha/a1"), "{screen}");
        assert!(screen.contains("--thinking-level high"), "{screen}");
        assert!(
            screen.contains("Finish an AI review that stopped"),
            "{screen}"
        );
    }

    // D9 (final gate): a run record without a thinking level (an older
    // deepsec, or a record written by another tool) re-runs at deepsec's
    // default level, and the Review says why.
    #[test]
    fn a_rerun_without_a_recorded_level_says_it_falls_back() {
        let (fx, ctx) = fixture();
        let mut v = record(
            PROC_ID,
            "process",
            "error",
            "2026-11-24T13:15:02.000Z",
            Some(1),
        );
        v["processorConfig"]["modelConfig"] = json!({});
        write(&fx, &v);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
        let s = render(&mut app, 200, 50).join("\n");
        assert!(!s.contains("--thinking-level"), "{s}");
        assert!(s.contains("the stopped run recorded no level"), "{s}");
    }

    /// A record of a stopped run of kind, with processorConfig extras.
    fn stopped(fx: &Fx, id: &str, kind: &str, extra: Value) {
        let mut v = record(id, kind, "error", "2026-11-24T13:15:02.000Z", Some(1));
        for (k, x) in extra.as_object().unwrap() {
            v["processorConfig"][k] = x.clone();
        }
        write(fx, &v);
    }

    /// The screen r opens on the only run, and its text.
    fn opened(fx: &Fx, ctx: Ctx, id: &str, kind: &str, extra: Value) -> (App, String) {
        stopped(fx, id, kind, extra);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Char('r'));
        let s = render(&mut app, 200, 50).join("\n");
        (app, s)
    }

    // A stopped revalidate run is re-checked as a new run with min-severity
    // HIGH, never resumed; a triage run (recorded as revalidate, agentType
    // triage) opens triage, never revalidate.
    #[test]
    fn revalidate_and_triage_runs_open_new_runs_of_their_own_command() {
        let (fx, ctx) = fixture();
        let (app, s) = opened(&fx, ctx, PROC_ID, "revalidate", json!({}));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
        assert!(s.contains("deepsec revalidate"), "{s}");
        assert!(s.contains("--min-severity HIGH"), "{s}");
        assert!(!s.contains("--run-id"), "{s}");
        // deepsec records neither the severity, the
        // force setting nor the filter of a re-check, so the narrower
        // re-run is said, not silent.
        let note = app.note().expect("a note on the re-run").text.clone();
        assert!(note.contains("does not record"), "{note}");
        let (fx, ctx) = fixture();
        let (app, s) = opened(
            &fx,
            ctx,
            PROC_ID,
            "revalidate",
            json!({"agentType": "triage"}),
        );
        assert_eq!(app.titles().last().unwrap(), "Review", "{s}");
        assert!(s.contains("deepsec triage"), "{s}");
        assert!(!s.contains("deepsec revalidate"), "{s}");
        assert!(!s.contains("--run-id"), "{s}");
        assert!(s.contains("Finish a triage that stopped"), "{s}");
    }

    // A stopped change check (direct mode) offers the matching check with
    // its list made again now, and says the old list was not kept; a run
    // against a git ref runs again against that ref; a list nobody kept
    // opens the settings to choose the files. Never a run id.
    #[test]
    fn a_stopped_change_check_offers_the_matching_check() {
        let direct = |src: &str| json!({"invocationMode": "direct", "source": src});
        let (fx, ctx) = fixture();
        stopped(&fx, PROC_ID, "process", direct("git-diff:working"));
        let mut app = open(ctx);
        let rows = app_rows(&mut app);
        assert_eq!(
            offer(&rows[0]),
            Offer::Check(Rerun::Recipe(recipe_ids::CHECK_UNCOMMITTED))
        );
        key(&mut app, KeyCode::Char('r'));
        let note = app.note().unwrap().text.clone();
        assert!(note.contains("did not keep the list"), "{note}");
        app.wait_jobs();
        assert_ne!(app.titles().last().unwrap(), "Review");

        // The new check carries the re-run recipe's link (so it is
        // never saved as the last-used settings) and, as --root, the folder
        // deepsec reads the project in (the config's declared root here,
        // not project.json's rootPath "/x").
        let (fx, ctx) = fixture();
        let repo = fx.runs.ancestors().nth(4).unwrap().to_path_buf();
        let (app, s) = opened(&fx, ctx, PROC_ID, "process", direct("git-diff:main"));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
        assert!(s.contains("--diff main"), "{s}");
        assert!(s.contains(&format!("--root {}", repo.display())), "{s}");
        assert!(s.contains("Run a stopped change check again"), "{s}");
        assert!(!s.contains("--run-id"), "{s}");

        let (fx, ctx) = fixture();
        let (mut app, _) = opened(&fx, ctx, PROC_ID, "process", direct("files:cli"));
        assert_eq!(app.titles(), vec!["Past runs", "Settings"]);
        assert!(app.note().unwrap().text.contains("kept no list"));
        let s = render(&mut app, 200, 50).join(
            "
",
        );
        assert!(s.contains("Run a stopped change check again"), "{s}");
    }

    /// The rows of the project, as the screen loads them.
    fn app_rows(app: &mut App) -> Vec<RunRow> {
        let ws = app.ctx.workspace.clone().unwrap();
        load(&ws, "web-store", false).unwrap().0
    }

    // DESIGN.md §8.11: on the Review of a run-again the [ Back to settings ] opens the
    // settings of the run, and its context line says so without claiming the user came from there;
    // esc goes back one screen, to Past runs (DESIGN.md §5).
    #[test]
    fn rerun_review_back_tells_where_it_leads() {
        let (fx, ctx) = fixture();
        standard(&fx);
        // The killed run reviewed a file without a pass marker: a plain
        // review, so no note about its pass covers the context line.
        file_record(&fx, "src/a.ts", json!([history_entry(PROC_ID, None)]), None);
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

    // A record that says running but whose pid is gone was killed
    // (deepsec marks every orderly end, so 'unfinished' said too little) and
    // can be run again.
    #[test]
    fn running_record_with_dead_pid_is_killed_and_can_run_again() {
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
        assert!(screen.contains("killed"), "{screen}");
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
    }

    // DESIGN.md §6 Glossary: the selected row's state word is explained
    // on the context line when there is room, and help lists the words
    // Past runs can show, each in the glossary's words.
    #[test]
    fn a_killed_row_explains_its_word() {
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
        let line = context(&mut app, 200, 50);
        assert!(line.contains(&crate::glossary::KILLED.line()), "{line}");
        key(&mut app, KeyCode::Char('?'));
        // One column (below 120), tall enough for the whole help.
        let help = render(&mut app, 100, 200).join(" ").replace('┃', " ");
        let help: String = help.split_whitespace().collect::<Vec<_>>().join(" ");
        use crate::glossary::{ENDED_EARLY, KILLED, NOT_KNOWN, PASS, UNREPORTED};
        for term in [&ENDED_EARLY, &KILLED, &NOT_KNOWN, &UNREPORTED, &PASS] {
            assert!(help.contains(&term.line()), "{} not in help", term.words);
        }
    }

    // A running record whose pid is alive and is a deepsec process (this test binary, deepsec_tui-*) is not run again.
    #[test]
    fn running_record_with_live_deepsec_pid_is_not_run_again() {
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
    fn running_record_whose_pid_is_another_program_is_killed() {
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
        assert!(screen.contains("killed"), "{screen}");
    }

    // A run recorded on another host cannot be checked here: it is not run again from here
    // while it may still be running there.
    #[test]
    fn running_record_from_another_host_is_not_run_again_while_it_may_run() {
        // While the run holds a file lock younger than an hour
        // (here one not yet passed) it counts as running there; once its
        // locks are an hour old, deepsec takes its files back
        // (isReclaimableLock, cli.mjs 72702-72718) and whether it runs is not known,
        // as Home says.
        for (locked_at, running) in [
            ("2999-01-01T00:00:00.000Z", true),
            ("2026-11-24T13:20:00.000Z", false),
        ] {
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
            let files = fx.runs.parent().unwrap().join("files");
            std::fs::create_dir_all(&files).unwrap();
            std::fs::write(
                files.join("a.ts.json"),
                json!({"filePath": "a.ts", "projectId": "web-store", "status": "processing",
                    "lockedByRunId": PROC_ID, "lockedAt": locked_at, "findings": []})
                .to_string(),
            )
            .unwrap();
            let mut app = open(ctx);
            let s = context(&mut app, 120, 36);
            key(&mut app, KeyCode::Char('r'));
            if running {
                assert!(s.contains("running on other-host.invalid"), "{s}");
                assert_eq!(app.titles(), vec!["Past runs"]);
            } else {
                assert!(
                    s.contains(
                        "recorded as running on other-host.invalid, which deepsec-tui cannot see"
                    ),
                    "{s}"
                );
                assert!(!s.contains("quiet"), "{s}");
                assert_eq!(app.titles(), vec!["Past runs", "Review"]);
            }
        }
    }

    // With deepsec's phase flips (real run 4: running -> error on
    // SIGINT -> done at the end; run 6: SIGINT then SIGKILL left error):
    // the process decides. A record that says error while its deepsec
    // process lives is running; one whose process is gone ended early; a
    // record still saying running with its process gone was killed. Both
    // ended states offer a new run; the running one offers none.
    #[test]
    fn states_follow_the_process_not_only_the_phase() {
        for (phase, pid, word, offers) in [
            ("error", std::process::id(), "running", false),
            ("error", dead_pid(), "ended early", true),
            ("running", dead_pid(), "killed", true),
            ("done", dead_pid(), "done", false),
        ] {
            let (fx, ctx) = fixture();
            let v = record(
                PROC_ID,
                "process",
                phase,
                "2026-11-25T16:29:31.957Z",
                Some(pid),
            );
            write(&fx, &v);
            let mut app = open(ctx);
            let screen = render(&mut app, 120, 36).join("\n");
            let row = screen.lines().find(|l| l.contains("process")).unwrap();
            assert!(row.contains(word), "{phase}: {row}");
            assert_eq!(
                context(&mut app, 120, 36).contains("r runs it again"),
                offers,
                "{phase}"
            );
        }
    }

    // One rule for the state of a run (advice::RunState): a record that says
    // error from another machine is running there while its file locks are
    // younger than deepsec's hour, as Home's advice counts it, not ended early;
    // once they are older, whether it runs is not known.
    #[test]
    fn an_error_record_from_another_host_follows_the_advice() {
        for (locked_at, word) in [
            ("2999-01-01T00:00:00.000Z", "running"),
            ("2026-11-24T13:20:00.000Z", "not known"),
        ] {
            let (fx, ctx) = fixture();
            let mut v = record(
                PROC_ID,
                "process",
                "error",
                "2026-11-24T13:15:02.000Z",
                Some(dead_pid()),
            );
            v["hostname"] = json!("other-host.invalid");
            write(&fx, &v);
            let files = fx.runs.parent().unwrap().join("files");
            std::fs::create_dir_all(&files).unwrap();
            std::fs::write(
                files.join("a.ts.json"),
                json!({"filePath": "a.ts", "projectId": "web-store", "status": "processing",
                    "lockedByRunId": PROC_ID, "lockedAt": locked_at, "findings": []})
                .to_string(),
            )
            .unwrap();
            let mut app = open(ctx);
            let screen = render(&mut app, 120, 36).join("\n");
            let row = screen.lines().find(|l| l.contains("process")).unwrap();
            assert!(row.contains(word), "{locked_at}: {row}");
            assert!(!row.contains("ended early"), "{locked_at}: {row}");
        }
    }

    // The real runs' costs ($0.0017 to $0.0035, run records of
    // 2026-11-25) are drawn with their digits, not as $0.00.
    #[test]
    fn small_costs_keep_their_digits() {
        let (fx, ctx) = fixture();
        let mut v = record(
            PROC_ID,
            "process",
            "done",
            "2026-11-25T16:29:31.957Z",
            Some(1),
        );
        v["stats"] = json!({"filesProcessed": 3, "totalCostUsd": 0.0035469100000000003});
        write(&fx, &v);
        let mut v = record(
            DONE_ID,
            "process",
            "done",
            "2026-11-25T16:31:21.904Z",
            Some(1),
        );
        v["stats"] = json!({"filesProcessed": 1, "totalCostUsd": 0.0017243249999999999});
        write(&fx, &v);
        let mut app = open(ctx);
        let screen = render(&mut app, 120, 36).join("\n");
        assert!(screen.contains("$0.0035"), "{screen}");
        assert!(screen.contains("$0.0017"), "{screen}");
        assert!(!screen.contains("$0.00 "), "{screen}");
    }

    // A recorded total of 0 (what deepsec writes for
    // a model that reports no price) is not drawn as $0.00; the row says
    // it was not reported and the context line says what that means.
    #[test]
    fn a_recorded_zero_cost_is_not_drawn_as_free() {
        let (fx, ctx) = fixture();
        let mut v = record(
            PROC_ID,
            "process",
            "done",
            "2026-11-25T16:29:31.957Z",
            Some(1),
        );
        v["stats"] = json!({"filesProcessed": 3, "totalCostUsd": 0});
        write(&fx, &v);
        let mut app = open(ctx);
        let screen = render(&mut app, 120, 36).join("\n");
        assert!(!screen.contains("$0.00"), "{screen}");
        let row = screen
            .lines()
            .find(|l| l.contains("process"))
            .unwrap_or_else(|| panic!("{screen}"));
        assert!(row.contains("unreported"), "{row}");
        let line = context(&mut app, 120, 36);
        assert!(line.contains("no cost reported"), "{line}");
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

    // DESIGN.md §5 hint priority, Past runs: help, move, runs again, back, filter, quit.
    #[test]
    fn hints_follow_the_priority_table() {
        let (fx, ctx) = fixture();
        standard(&fx);
        let mut app = open(ctx);
        key(&mut app, KeyCode::Down);
        let hints = render(&mut app, 120, 36)[35].clone();
        assert!(
            hints.contains("? help   ↑↓ move   r review and run   esc back   / filter   q quit"),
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
    // read: a FIFO never blocks it and a link to a file outside the data folder is not followed.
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

    // D2 (final gate): a stopped run whose kept batch recorded a cost of 0
    // shows the whole word with its '+' in the cost column at 80 columns,
    // not "unreporte...".
    #[test]
    fn a_stopped_zero_cost_fits_the_cost_column() {
        const STOPPED: &str = "20261125180318-e86429d5e87464c4";
        let (fx, ctx) = fixture();
        let mut v = record(
            STOPPED,
            "process",
            "error",
            "2026-11-25T18:03:18.960Z",
            Some(dead_pid()),
        );
        v["completedAt"] = json!("2026-11-25T18:03:33.322Z");
        write(&fx, &v);
        let files = fx.runs.parent().unwrap().join("files/src");
        std::fs::create_dir_all(&files).unwrap();
        let backup = json!({
            "filePath": "src/backup.ts", "projectId": "web-store", "status": "analyzed",
            "analysisHistory": [{"runId": STOPPED, "costUsd": 0}],
            "findings": [],
        });
        std::fs::write(files.join("backup.ts.json"), backup.to_string()).unwrap();
        let mut app = open(ctx);
        let screen = render(&mut app, 80, 24).join("\n");
        let row = screen
            .lines()
            .find(|l| l.contains("ended early"))
            .unwrap_or_else(|| panic!("{screen}"));
        assert!(row.contains("unreported+"), "{row}");
    }

    // Real stop run 20261125180318-e86429d5e87464c4 (evidence2 snaps
    // 01-after-stop, shortened): deepsec wrote no totals (stats {}), but
    // the one batch it kept is in the file records: 1 file, 5 new findings,
    // costUsd 0.002252125. Past runs sums them for that run id, marked as
    // recorded so far; a run with nothing recorded stays unknown.
    #[test]
    fn a_stopped_run_shows_what_its_file_records_hold_so_far() {
        const STOPPED: &str = "20261125180318-e86429d5e87464c4";
        const OLDER: &str = "20261125162527-225b843abe8d0229";
        let (fx, ctx) = fixture();
        let mut v = record(
            STOPPED,
            "process",
            "error",
            "2026-11-25T18:03:18.960Z",
            Some(dead_pid()),
        );
        v["completedAt"] = json!("2026-11-25T18:03:33.322Z");
        write(&fx, &v);
        // Killed, nothing recorded: stays unknown.
        write(
            &fx,
            &record(
                PROC_ID,
                "process",
                "running",
                "2026-11-24T13:15:02.000Z",
                Some(dead_pid()),
            ),
        );
        let files = fx.runs.parent().unwrap().join("files/src");
        std::fs::create_dir_all(&files).unwrap();
        let f = |sev: &str, run: &str| json!({"severity": sev, "vulnSlug": "x", "title": sev, "producedByRunId": run});
        let backup = json!({
            "filePath": "src/backup.ts", "projectId": "web-store", "status": "analyzed",
            "analysisHistory": [
                {"runId": OLDER, "costUsd": 0.00186513},
                {"runId": STOPPED, "costUsd": 0.002252125},
            ],
            "findings": [
                f("CRITICAL", OLDER), f("MEDIUM", OLDER), f("BUG", OLDER),
                f("CRITICAL", STOPPED), f("MEDIUM", STOPPED), f("MEDIUM", STOPPED),
                f("BUG", STOPPED), f("BUG", STOPPED),
            ],
        });
        std::fs::write(files.join("backup.ts.json"), backup.to_string()).unwrap();
        let users = json!({
            "filePath": "src/users.ts", "projectId": "web-store", "status": "processing",
            "lockedByRunId": STOPPED, "lockedAt": "2026-11-25T18:03:18.966Z",
            "analysisHistory": [], "findings": [],
        });
        std::fs::write(files.join("users.ts.json"), users.to_string()).unwrap();
        let mut app = open(ctx);
        let screen = render(&mut app, 120, 36).join("\n");
        let row = |id_part: &str| {
            screen
                .lines()
                .find(|l| l.contains("process") && l.contains(id_part))
                .unwrap_or_else(|| panic!("{screen}"))
                .to_string()
        };
        // The run id column shows the last 8 characters at this width
        // (the cost column fits "unreported+").
        let stopped = row("e87464c4");
        assert!(stopped.contains("ended early"), "{stopped}");
        assert!(stopped.contains(" 1+ "), "{stopped}");
        assert!(stopped.contains("5 new+"), "{stopped}");
        assert!(stopped.contains("$0.0023+"), "{stopped}");
        assert!(!stopped.contains("unknown"), "{stopped}");
        let line = context(&mut app, 120, 36);
        assert!(
            line.contains("so far recorded: 1 file, 5 new findings, $0.0023"),
            "{line}"
        );
        let killed = row("e5f60718");
        assert!(killed.contains("killed"), "{killed}");
        assert!(killed.contains("unknown"), "{killed}");
        assert!(!killed.contains('+'), "{killed}");
    }

    /// A file record of project web-store with these history entries and
    /// optionally held by a run.
    fn file_record(fx: &Fx, rel: &str, entries: Value, held_by: Option<&str>) {
        let files = fx.runs.parent().unwrap().join("files");
        let path = files.join(format!("{rel}.json"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut v = json!({
            "filePath": rel, "projectId": "web-store", "status": "analyzed",
            "analysisHistory": entries, "findings": [],
        });
        if let Some(run) = held_by {
            v["status"] = json!("processing");
            v["lockedByRunId"] = json!(run);
            v["lockedAt"] = json!("2026-11-25T18:03:18.966Z");
        }
        std::fs::write(path, v.to_string()).unwrap();
    }

    /// One history entry of a run, shaped as deepsec 2.3.16 writes it
    /// (cli.mjs 72921-72940; real stop run of 2026-11-25).
    fn history_entry(run: &str, marker: Option<u64>) -> Value {
        let mut e = json!({
            "runId": run, "agentType": "pi", "phase": "process", "costUsd": 0.002252125,
            "usage": {"inputTokens": 6, "outputTokens": 2216},
        });
        if let Some(m) = marker {
            e["reinvestigateMarker"] = json!(m);
        }
        e
    }

    // The real stop of a new-pass run
    // (`process --reinvestigate 7 --limit 3`, run e86429d5e87464c4) kept
    // one file with marker 7 and held two more. deepsec's run record does
    // not say it was a pass (it holds no setting of the run), but the run's
    // own history entries do. Past runs runs it again as pass 7, so the held
    // files are reviewed in the pass and not paid for again by the next one.
    // A run whose entries carry no marker is a plain review; a run with no
    // entry cannot be told, and the Review says so.
    #[test]
    fn a_stopped_pass_runs_again_as_the_same_pass() {
        const STOPPED: &str = "20261125180318-e86429d5e87464c4";
        let stop = |fx: &Fx| {
            let mut v = record(
                STOPPED,
                "process",
                "error",
                "2026-11-25T18:03:18.960Z",
                Some(dead_pid()),
            );
            v["completedAt"] = json!("2026-11-25T18:03:33.322Z");
            write(fx, &v);
        };
        // The pass: one entry with marker 7, two held files.
        let (fx, ctx) = fixture();
        stop(&fx);
        file_record(
            &fx,
            "src/backup.ts",
            json!([
                history_entry("older", None),
                history_entry(STOPPED, Some(7))
            ]),
            None,
        );
        file_record(
            &fx,
            "src/users.ts",
            json!([history_entry("older", None)]),
            Some(STOPPED),
        );
        file_record(&fx, "src/config.ts", json!([]), Some(STOPPED));
        let mut app = open(ctx);
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
        let s = render(&mut app, 200, 50).join("\n");
        assert!(s.contains("--reinvestigate 7"), "{s}");
        assert!(!s.contains("--run-id"), "{s}");
        // A plain review: its entries carry no marker.
        let (fx, ctx) = fixture();
        stop(&fx);
        file_record(
            &fx,
            "src/backup.ts",
            json!([history_entry(STOPPED, None)]),
            None,
        );
        file_record(&fx, "src/users.ts", json!([]), Some(STOPPED));
        let mut app = open(ctx);
        key(&mut app, KeyCode::Char('r'));
        let s = render(&mut app, 200, 50).join("\n");
        assert!(s.contains("Finish an AI review that stopped"), "{s}");
        assert!(!s.contains("--reinvestigate"), "{s}");
        assert!(
            app.note().is_none_or(|n| !n.text.contains("pass")),
            "{:?}",
            app.note()
        );
        // Nothing of the run finished: it cannot be told; the Review says so.
        let (fx, ctx) = fixture();
        stop(&fx);
        file_record(&fx, "src/users.ts", json!([]), Some(STOPPED));
        let mut app = open(ctx);
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.titles(), vec!["Past runs", "Review"]);
        let s = render(&mut app, 200, 50).join("\n");
        let line = s
            .lines()
            .find(|l| l.contains("deepsec process"))
            .unwrap_or_else(|| panic!("{s}"));
        assert!(!line.contains("--reinvestigate"), "{line}");
        let note = app.note().expect("a note on the re-run").text.clone();
        assert!(note.contains("cannot tell whether"), "{note}");
        assert!(
            note.contains("Look at everything again with a new pass"),
            "{note}"
        );
    }
}
