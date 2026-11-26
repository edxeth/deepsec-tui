//! Opening a recipe: the checks that say whether it can run now, the
//! settings it opens with, and the small screen that reads the workspace
//! facts first when a recipe needs them.

use std::path::{Path, PathBuf};

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::facts::{self, DiskFacts};
use crate::advice::{Rerun, rerun_of};
use crate::app::ctx::{Ctx, PiState};
use crate::app::draft::{Draft, RecipeFiles, RecipeRef};
use crate::app::guidance::{GitHints, Guidance, Request, SetList};
use crate::app::keys::KeyId;
use crate::app::screen::{Action, Msg, Screen};
use crate::app::screens::{error::ErrorScreen, first_step, form::FormScreen};
use crate::deepsec::{
    self, CommandId, FileSet, Input, ModelUse, Recipe, RecipeContext, list_line_unfit,
    recipe_ids as ids,
};
use crate::presets::Settings;
use crate::ui::widgets::draw_empty;

/// Why a recipe cannot run now: a few words for the list, and the whole
/// sentence with what to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    pub short: String,
    pub long: String,
}

fn blocked(short: &str, long: impl Into<String>) -> Blocked {
    Blocked {
        short: short.to_string(),
        long: long.into(),
    }
}

/// Whether the recipe reads workspace facts beyond the guidance.
pub fn needs_disk(r: &Recipe) -> bool {
    r.id == ids::RERUN_DIRECT
        || r.id == ids::RERUN_PROCESS
        || r.inputs.contains(&Input::Wave)
        || r.file_list.is_some_and(|l| l.set == FileSet::Failed)
}

/// Whether the recipe works on the current project.
fn needs_project(r: &Recipe) -> bool {
    r.file_list.is_some()
        || r.inputs
            .iter()
            .any(|i| matches!(i, Input::Project | Input::Wave | Input::ExportFolder))
}

/// The checks every recipe passes before its facts: a workspace and a
/// project where it needs them.
pub fn check_base(r: &Recipe, ctx: &Ctx) -> Result<(), Blocked> {
    if r.command.spec().needs_workspace && ctx.workspace.is_none() {
        return Err(blocked(
            "no workspace",
            "There is no deepsec workspace here. Start with the recipe First audit of this repository.",
        ));
    }
    if needs_project(r) && ctx.project.is_none() {
        return Err(blocked(
            "no project",
            "No project is chosen. Choose one with p on Home.",
        ));
    }
    Ok(())
}

/// The project and code folder the current guidance must be about.
fn current_scope(ctx: &Ctx) -> (Option<String>, Option<PathBuf>) {
    let r = Request::new(ctx, 0);
    (r.project, r.root)
}

/// The guidance when git hints have been read for the current project, or
/// why a recipe that needs git cannot run now; `unlisted` says what is not
/// listed without git ("has not listed these files").
pub fn check_git<'a>(
    g: Option<&'a Guidance>,
    unlisted: &str,
    ctx: &Ctx,
) -> Result<&'a Guidance, Blocked> {
    let Some(g) = g else {
        return Err(blocked(
            "reading git",
            "Git is still being read. Try again in a moment.",
        ));
    };
    let (project, root) = current_scope(ctx);
    if g.project != project || g.root != root {
        return Err(blocked(
            "reading git",
            "The git facts are for another project. Wait until they are read for this one, then try again.",
        ));
    }
    match &g.git {
        GitHints::Off | GitHints::Changed => Err(blocked(
            "git hints off",
            format!("Git hints are off, so deepsec-tui {unlisted}. Turn them on with t on Home."),
        )),
        GitHints::NoFolder => Err(blocked(
            "no code folder",
            "This project has no code folder that git can read.",
        )),
        GitHints::Loading => Err(blocked(
            "reading git",
            "Git is still being read. Try again in a moment.",
        )),
        GitHints::Failed(e) => Err(blocked(
            "git hints off",
            format!("Git hints are off: the list of trusted folders cannot be used ({e})."),
        )),
        GitHints::Read => Ok(g),
    }
}

/// The file set of a recipe with a file list, or why it cannot run now.
/// `disk` is needed for the failed files; `None` there means not read yet.
pub fn check_files(
    r: &Recipe,
    g: Option<&Guidance>,
    disk: Option<&DiskFacts>,
    ctx: &Ctx,
) -> Result<Option<SetList>, Blocked> {
    let Some(list) = r.file_list else {
        return Ok(None);
    };
    let set = if list.set == FileSet::Failed {
        let Some(d) = disk else {
            return Err(blocked(
                "reading",
                "The files that failed are still being read.",
            ));
        };
        match &d.failed {
            Ok(s) => s.clone(),
            Err(e) => {
                return Err(blocked(
                    "cannot read",
                    format!("The file records cannot be read: {e}"),
                ));
            }
        }
    } else {
        let g = check_git(g, "has not listed these files", ctx)?;
        match (g.files.get(list.set), g.files.why_unlisted(list.set)) {
            (Some(s), _) => s.clone(),
            (None, Some(why)) => {
                return Err(blocked(
                    "git cannot list",
                    format!("Git cannot list these files here: {why}."),
                ));
            }
            (None, None) => {
                return Err(blocked(
                    "git cannot list",
                    "Git did not list these files here, and gave no reason.",
                ));
            }
        }
    };
    if !set.complete() {
        return Err(blocked(
            "list incomplete",
            format!(
                "Git listed only part of these files ({} more), so this check cannot know them all. Narrow it, for example with a process run and a path filter on one folder.",
                set.more
            ),
        ));
    }
    let fit = set
        .to_check
        .iter()
        .filter(|p| list_line_unfit(p.as_os_str().as_encoded_bytes()).is_none())
        .count();
    if set.to_check.is_empty() {
        // Worded by its cause: never a false "reviewed".
        let long = if set.files.is_empty() && list.set == FileSet::Failed {
            "Nothing to check: no file failed.".to_string()
        } else if set.files.is_empty() {
            "Nothing to check: there are no files in this set.".to_string()
        } else if !set.left_out.is_empty() {
            format!(
                "Nothing to check: nothing in this set is left to review that deepsec-tui can pass ({} left out).",
                set.left_out.len()
            )
        } else {
            "Nothing to check: nothing in this set is left to review.".to_string()
        };
        return Err(blocked("nothing to check", long));
    }
    if fit == 0 {
        return Err(blocked(
            "nothing to check",
            "Nothing to check: deepsec cannot read any of these file names from a list.",
        ));
    }
    Ok(Some(set))
}

/// Opens a recipe (see the module docs of the recipes screen).
pub fn open_with(id: &str, g: Option<&Guidance>, disk: Option<&DiskFacts>, ctx: &Ctx) -> Action {
    match prepare(id, g, disk, ctx) {
        Ok(draft) => {
            let open = Action::Push(first_step(draft, ctx));
            // A stopped AI review whose pass cannot be told: the review is
            // plain, and the note says so (runs::rerun_process).
            match disk.map(|d| &d.stopped_pass) {
                Some(Ok(Some(crate::workspace::RunPass::Unknown))) if id == ids::RERUN_PROCESS => {
                    Action::Batch(vec![
                        open,
                        Action::warn(crate::app::screens::runs::PASS_NOT_KNOWN),
                    ])
                }
                _ => open,
            }
        }
        Err(a) => a,
    }
}

/// The draft a recipe opens with, or the action that comes instead (a
/// note that says why it cannot run, the screen that reads facts first, the
/// Pi error screen).
pub fn prepare(
    id: &str,
    g: Option<&Guidance>,
    disk: Option<&DiskFacts>,
    ctx: &Ctx,
) -> Result<Draft, Action> {
    let Some(recipe) = deepsec::recipe(id) else {
        return Err(Action::err(format!(
            "deepsec-tui has no recipe named {id:?}."
        )));
    };
    check_base(recipe, ctx).map_err(|b| Action::warn(b.long))?;
    if recipe.id == ids::WORKTREE_FINDINGS {
        // The user picks the worktree first; its screen lists them with git.
        if g.is_some() {
            check_git(g, WORKTREES_UNLISTED, ctx).map_err(|b| Action::warn(b.long))?;
        }
        return Err(Action::Push(Box::new(
            super::worktrees::WorktreesScreen::new(),
        )));
    }
    if needs_disk(recipe) {
        let Some(disk) = disk else {
            return Err(Action::Push(Box::new(Opening::new(recipe.id, g.cloned()))));
        };
        if Some(&disk.project) != ctx.project.as_ref() {
            return Err(Action::warn(
                "The project changed while the recipe was opening. Open it again.",
            ));
        }
    }
    if recipe.id == ids::RERUN_DIRECT {
        return rerun_direct(g, disk, ctx).map(|d| with_stopped_model(d, disk, ctx));
    }
    if recipe.command.spec().model == ModelUse::Pi && !matches!(ctx.pi, PiState::Loaded(_)) {
        return Err(Action::Push(Box::new(ErrorScreen::pi(ctx, true))));
    }
    let set = check_files(recipe, g, disk, ctx).map_err(|b| Action::warn(b.long))?;
    let rc = context(recipe, disk, ctx).map_err(Action::warn)?;
    let built = deepsec::settings_for(recipe, &rc)
        .map_err(|e| Action::warn(format!("This recipe cannot be filled in: {e}")))?;
    let mut settings = built.settings;
    let mut context_values = built.context_values;
    // The launch writes the list file and fills files-from itself.
    settings.values.remove(Input::FileList.field());
    context_values.remove(Input::FileList.field());
    let link = RecipeRef {
        id: recipe.id.to_string(),
        file_set: recipe.file_list.map(|l| l.set),
    };
    let files = set.as_ref().map(RecipeFiles::of);
    let mut draft = load(&settings, context_values, link, files, ctx).map_err(Action::err)?;
    if recipe.id == ids::RERUN_PROCESS {
        // The run that stopped, as its history entries tell:
        // a new-pass run is run again as that pass.
        match disk.map(|d| &d.stopped_pass) {
            Some(Ok(Some(pass))) => {
                crate::app::screens::runs::rerun_process(&mut draft, None, *pass);
            }
            Some(Ok(None)) => {}
            Some(Err(e)) => {
                return Err(Action::warn(format!("The run records cannot be read: {e}")));
            }
            None => return Err(Action::err("The stopped review was not read.")),
        }
    }
    if [ids::RERUN_PROCESS, ids::RERUN_REVALIDATE, ids::RERUN_TRIAGE].contains(&recipe.id) {
        draft = with_stopped_model(draft, disk, ctx);
    }
    Ok(draft)
}

/// What the worktree recipe cannot list without git hints ([check_git]).
pub const WORKTREES_UNLISTED: &str = "cannot list the worktrees of this repository";

/// The draft of the recipe Send findings to a worktree for the worktree
/// the user picked (`launch::worktree`): the export into
/// `<worktree>/.deepsec-findings`, loaded the way a preset is.
pub fn worktree_draft(worktree: &Path, ctx: &Ctx) -> Result<Draft, String> {
    let Some(recipe) = deepsec::recipe(ids::WORKTREE_FINDINGS) else {
        return Err(format!(
            "deepsec-tui has no recipe named {:?}.",
            ids::WORKTREE_FINDINGS
        ));
    };
    let out = worktree.join(crate::app::launch::worktree::FOLDER);
    let rc = RecipeContext {
        project: ctx.project.clone(),
        export_folder: Some(
            out.to_str()
                .ok_or_else(|| format!("The folder {} is not UTF-8 text.", out.to_string_lossy()))?
                .to_string(),
        ),
        ..RecipeContext::default()
    };
    let built = deepsec::settings_for(recipe, &rc)
        .map_err(|e| format!("This recipe cannot be filled in: {e}"))?;
    let link = RecipeRef {
        id: recipe.id.to_string(),
        file_set: None,
    };
    load(&built.settings, built.context_values, link, None, ctx)
}

/// The re-run of a stopped run starts on that run's model and thinking
/// level, as its record holds them (D9): the model and thinking steps
/// start there, and a record without a level is named on the Review.
fn with_stopped_model(mut draft: Draft, disk: Option<&DiskFacts>, ctx: &Ctx) -> Draft {
    let (Some(prev), Some(cfg)) = (disk.and_then(|d| d.stopped_model.as_ref()), ctx.config())
    else {
        return draft;
    };
    if draft.uses_model() {
        let model = crate::app::screens::runs::with_previous_model(&mut draft, prev, cfg);
        if model.is_some() {
            draft.model = model;
        }
    }
    draft
}

/// Loads the settings the same way a preset is loaded
/// (FormScreen::apply_settings), then sets the recipe's context values
/// and its link.
fn load(
    settings: &Settings,
    context_values: deepsec::Values,
    link: RecipeRef,
    files: Option<RecipeFiles>,
    ctx: &Ctx,
) -> Result<Draft, String> {
    let command = CommandId::from_name(&settings.command)
        .ok_or_else(|| format!("unknown command {:?}", settings.command))?;
    let mut form = FormScreen::new(Draft::new(command), ctx);
    let report = form.apply_settings(settings, ctx)?;
    if !report.dropped.is_empty() {
        return Err(format!(
            "The recipe names settings {} does not have: {}.",
            settings.command,
            report.dropped.join(", ")
        ));
    }
    let mut draft = form.draft().clone();
    draft.values.extend(context_values);
    draft.recipe = Some(link);
    draft.recipe_files = files;
    Ok(draft)
}

/// The absolute form of a path given relative to base.
fn absolute(p: &Path, base: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

/// What only the app knows, for settings_for.
fn context(recipe: &Recipe, disk: Option<&DiskFacts>, ctx: &Ctx) -> Result<RecipeContext, String> {
    let mut rc = RecipeContext {
        project: ctx.project.clone(),
        ..RecipeContext::default()
    };
    let text = |p: PathBuf| -> Result<String, String> {
        p.to_str()
            .map(str::to_string)
            .ok_or_else(|| format!("The folder {} is not UTF-8 text.", p.to_string_lossy()))
    };
    let ws = ctx.workspace.as_ref();
    for input in recipe.inputs {
        match input {
            Input::FileList => {
                // A stand-in for validation only; the launch writes the
                // real list file and fills the field.
                let dir = ctx.cache_dir().map_err(|e| {
                    format!("This recipe needs a cache folder for its list of files: {e}.")
                })?;
                rc.file_list = Some(text(dir.join("lists").join(format!("{}.list", recipe.id)))?);
            }
            Input::Wave => {
                let pass = disk
                    .map(|d| d.pass.clone())
                    .unwrap_or_else(|| Err("not read".into()));
                rc.wave = Some(
                    pass.map_err(|e| format!("The wave number of a new pass cannot be read: {e}"))?
                        .wave,
                );
            }
            Input::ExportFolder => {
                let (Some(ws), Some(p)) = (ws, &ctx.project) else {
                    continue;
                };
                let dir = ws.project_data_dir(p).map_err(|e| e.to_string())?;
                let dir = absolute(&dir, &ctx.start_dir)
                    .join("reports")
                    .join("findings-md");
                rc.export_folder = Some(text(dir)?);
            }
            Input::CodeFolder => {
                // The folder the list is made against, passed as --root
                // for every project (guidance::list_root).
                let (Some(ws), Some(p)) = (ws, &ctx.project) else {
                    continue;
                };
                let root = crate::app::guidance::list_root(ws, p).map_err(|e| {
                    format!("deepsec-tui cannot tell which folder deepsec reads this list in: {e}.")
                })?;
                rc.code_folder = Some(text(absolute(&root, &ctx.start_dir))?);
            }
            Input::Project | Input::CommentFile => {}
        }
    }
    Ok(rc)
}

/// The stopped change check: the recipe that lists its files again, or
/// the same check against a git ref.
fn rerun_direct(
    g: Option<&Guidance>,
    disk: Option<&DiskFacts>,
    ctx: &Ctx,
) -> Result<Draft, Action> {
    let source = match disk.map(|d| &d.stopped_check) {
        Some(Ok(Some(source))) => source.clone(),
        Some(Ok(None)) => {
            return Err(Action::warn(
                "No stopped change check was found, so there is nothing to run again.",
            ));
        }
        Some(Err(e)) => return Err(Action::warn(format!("The run records cannot be read: {e}"))),
        None => return Err(Action::err("The stopped check was not read.")),
    };
    match rerun_of(source.as_deref()) {
        Rerun::Recipe(id) => prepare(id, g, disk, ctx),
        Rerun::Diff(git_ref) => {
            if !matches!(ctx.pi, PiState::Loaded(_)) {
                return Err(Action::Push(Box::new(ErrorScreen::pi(ctx, true))));
            }
            let project = ctx.project.as_deref().unwrap_or_default();
            rerun_check_draft(Some(git_ref), project, ctx).map_err(Action::err)
        }
        Rerun::Lost => Err(Action::warn(
            "deepsec kept no list of the files the stopped check read. Choose them again: open process on Home and pick the files.",
        )),
    }
}

/// The draft of a stopped change check run again (the recipes screen,
/// Past runs and the run view): process against `git_ref` (deepsec lists
/// the ref's files again itself), or with no files chosen yet when no
/// list was kept. It carries the re-run recipe's link, so it is never
/// saved as the last-used settings, and the code folder from
/// [crate::app::launch::list::list_root] as `--root` (review P2: without
/// it an undeclared project reads the workspace folder, cli.mjs
/// 74076-74077).
pub(crate) fn rerun_check_draft(
    git_ref: Option<String>,
    project: &str,
    ctx: &Ctx,
) -> Result<Draft, String> {
    let mut values = deepsec::Values::new();
    if let Some(r) = git_ref {
        values.insert("diff".into(), r);
    }
    let settings = Settings {
        command: CommandId::Process.name().to_string(),
        model: None,
        thinking: None,
        values,
    };
    let mut context_values = deepsec::Values::new();
    if !project.is_empty() {
        context_values.insert("project-id".into(), project.to_string());
    }
    let link = RecipeRef {
        id: ids::RERUN_DIRECT.to_string(),
        file_set: None,
    };
    let mut d = load(&settings, context_values, link, None, ctx)?;
    if let Ok(root) = crate::app::launch::list::list_root(&d, ctx) {
        d.values.insert("root".into(), root.display().to_string());
    }
    Ok(d)
}

/// Reads the workspace facts a recipe needs, then puts its flow in its own
/// place (or goes back with the note that says why it cannot run).
pub struct Opening {
    id: &'static str,
    g: Option<Guidance>,
}

impl Opening {
    fn new(id: &'static str, g: Option<Guidance>) -> Opening {
        Opening { id, g }
    }
}

/// This screen's own result: the next screen in its place, else back.
fn in_place(a: Action) -> Action {
    match a {
        Action::Push(s) => Action::Replace(s),
        other => Action::Batch(vec![Action::Pop, other]),
    }
}

impl Screen for Opening {
    fn title(&self) -> String {
        "Recipe".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::Back]
    }

    fn on_key(&mut self, key: KeyId, _ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        let (Some(ws), Some(p)) = (ctx.workspace.clone(), ctx.project.clone()) else {
            return in_place(Action::warn("There is no project to read."));
        };
        Action::spawn(move |r| {
            r.send(facts::read(&ws, &p));
        })
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        match msg.downcast::<DiskFacts>() {
            Ok(d) => in_place(open_with(self.id, self.g.as_ref(), Some(&d), ctx)),
            Err(_) => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, _ctx: &Ctx) {
        draw_empty(
            f,
            area,
            vec![
                Line::raw("Reading the workspace."),
                Line::raw("esc goes back."),
            ],
        );
    }
}
