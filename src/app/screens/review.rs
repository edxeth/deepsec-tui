//! Review and launch (DESIGN.md §8.6). One box in three bands:
//! 1. pinned top: the exact shell-quoted command line, then exactly one
//!    block (paid, hand-over, git, free or invalid) and, for enrich, the
//!    'Type push to confirm' input;
//! 2. Details, which scroll with ↑↓ whatever has focus;
//! 3. pinned bottom: the button row on the last inner row.
//!
//! Focusable controls live only in the pinned bands, so focus is never off
//! screen. When the pinned top alone does not fit, it scrolls together with
//! the details and Run stays disabled until its last row was on screen once.

mod files;

use std::ffi::OsString;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};

use super::FlowBack;
use super::form::FormScreen;
use crate::app::ctx::Ctx;
use crate::app::draft::Draft;
use crate::app::input::{InputEvent, LineInput};
use crate::app::keys::{KeyId, Nav, horizontal, nav};
use crate::app::launch;
use crate::app::screen::{Action, Msg, Screen};
use crate::deepsec::{self, Kind, ModelUse};
use crate::ui::clean::{CleanText, clean_line};
use crate::ui::text::{Fit, fit, pad, width, wrap, wrap_path};
use crate::ui::widgets::{button, draw_lines, pane, pane_marks, row_area, tilde};
use crate::workspace;

/// Label column of the Details band (DESIGN.md §8.6).
const LABEL_W: usize = 12;
/// Label column of the git block, indented 2.
const GIT_LABEL_W: usize = 10;
/// The confirmation word for enrich.
const PUSH: &str = "push";

/// What has focus on the review screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Confirm,
    Back,
    Run,
}

/// What git will do from the workspace data folder, as established when
/// the Review opens (DESIGN.md §7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remote {
    Checking,
    /// The data folder is the top of its own git work tree, and
    /// `git push origin` sends to these URLs (`git remote get-url --push
    /// --all origin`), without credentials, cleaned.
    Url(Vec<CleanText>),
    /// No remote named origin (or no git repository).
    Missing,
    /// enrich must not run here: why, naming the fix (cleaned), and the
    /// short reason after the disabled button.
    Refused {
        why: String,
        button: String,
    },
}

/// Handed to the Review when the launch found that the file set of its
/// recipe changed: the set now, raw names (LaunchError::FilesChanged).
pub struct NewFiles(pub crate::app::draft::RecipeFiles);

/// What the context line says on the Review of a file-set recipe.
pub const LIST_WRITTEN: &str = "The list of files is written when you start.";

struct RemoteRead(Remote, Option<GitFacts>);
/// The newest run of the command that recorded a cost above zero: the
/// cost and when it started (local time, raw; cleaned when drawn).
struct LastCost(Option<(f64, Option<String>)>);

pub struct ReviewScreen {
    draft: Draft,
    focus: Focus,
    /// The user moved focus; a late remote result does not move it.
    moved: bool,
    confirm: LineInput,
    /// First row shown of the scrolling band.
    scroll: usize,
    /// Rows the scrolling band had at the last draw, and its height.
    last_rows: usize,
    last_height: usize,
    /// The pinned top did not fit and had to scroll; its end was seen.
    top_scrolls: bool,
    top_seen: bool,
    remote: Remote,
    /// The git facts behind Remote::Url, which the launch checks again.
    git: Option<GitFacts>,
    /// The branch deepsec pushes, or why deepsec refuses DEEPSEC_DATA_BRANCH.
    branch: Result<String, String>,
    /// The AI route of a Pi model run, read when the Review opens.
    route: Option<Route>,
    /// The deepsec program a launch starts (absolute path, shortened with
    /// ~), or why there is none; cleaned.
    program: Result<String, String>,
    last_cost: Option<(f64, Option<String>)>,
    /// Opened from the settings form: Back pops to it. Otherwise (Past
    /// runs) Back replaces the Review with the form.
    from_form: bool,
    /// A file-set recipe whose Run was pressed: its files are being
    /// listed again in the background (launch::list::check_job); the draft
    /// launches when that ends. Run is blocked meanwhile.
    checking: Option<Draft>,
    /// Checks of the pressed draft that came back too old and were asked
    /// again ([STALE_CHECKS] at most).
    stale_checks: u8,
}

/// How many times a background file check that came back too old to pass
/// on (launch::list::CHECK_FRESH) is asked again before the Review stops
/// and says so (a reading that always takes longer
/// would otherwise say "checking the files" for ever).
const STALE_CHECKS: u8 = 2;

use crate::app::git_scope::{self, GitFacts, GitRead, env_file_additions};
pub use crate::app::git_scope::{data_branch, env_file_keys, strip_credentials};

/// The visible part of an input, cleaned for the screen, and
/// the cursor column in it: the text before and after the cursor are
/// cleaned apart, so the cursor stays between the same characters; a mark
/// that cleaning adds may push the tail out of the cells.
fn clean_view(input: &LineInput, cells: usize, t: &crate::ui::theme::Theme) -> (String, usize) {
    let (raw, x) = input.view(cells);
    let mut at = raw.len();
    let mut used = 0;
    for (i, c) in raw.char_indices() {
        if used >= x {
            at = i;
            break;
        }
        used += width(c.encode_utf8(&mut [0u8; 4]));
    }
    let before = clean_line(&raw[..at], t.ascii).into_string();
    let after = clean_line(&raw[at..], t.ascii).into_string();
    let x = width(&before).min(cells);
    let mut shown = fit(&before, cells, Fit::Mid, t);
    let mut room = cells.saturating_sub(width(&shown));
    for c in after.chars() {
        let w = width(c.encode_utf8(&mut [0u8; 4]));
        if w > room {
            break;
        }
        room -= w;
        shown.push(c);
    }
    (shown, x)
}

/// What the Review shows from [git_scope::read], and the facts the user
/// confirms.
fn read_remote(data: &Path, ws_dir: &Path, ascii: bool) -> (Remote, Option<GitFacts>) {
    match git_scope::read(data, ws_dir, ascii) {
        GitRead::Facts(f) => (
            Remote::Url(
                f.push_urls
                    .iter()
                    .map(|u| clean_line(&strip_credentials(u), ascii))
                    .collect(),
            ),
            Some(f),
        ),
        GitRead::Missing => (Remote::Missing, None),
        GitRead::Refused { why, button } => (Remote::Refused { why, button }, None),
    }
}

/// Where deepsec sends a Pi model run, from installed deepsec
/// 2.3.16 cli.mjs `resolvePiModel` (lines 70261-70289),
/// `resolvePiModelWithDynamicGateway` (70290-70301), `isUsingAiGateway`
/// (67718-67725) and `buildAgentConfig` (73828-73855).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The model's own provider, as chosen.
    Direct,
    /// Vercel AI Gateway, although a direct provider was chosen: the
    /// catalog has the same `<provider>/<id>` on the gateway, and deepsec
    /// checks that entry first.
    Gateway,
    /// Cannot be told from here; the text says why (cleaned).
    Unknown(String),
}

/// What decides the route besides the draft, read when the Review opens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteFacts {
    /// Whether deepsec's model catalog has `vercel-ai-gateway` with the id
    /// `<provider>/<id>` (also when enabledModels hides it); None when no
    /// Pi catalog could be read.
    pub twin: Option<bool>,
    /// Why the gateway may be active in the child (isUsingAiGateway), or
    /// None when nothing makes it active.
    pub gateway_env: Option<String>,
    /// The workspace config file (shown, cleaned) when it may set an AI
    /// route (`ai`), which deepsec applies when neither --ai-api-key-env
    /// nor --ai-base-url is set (launch::config_route_file).
    pub config_route: Option<String>,
}

pub use crate::app::draft::GATEWAY;

/// The route of a process or revalidate run with the model provider/id and
/// the form values (resolvePiModel, step by step):
/// - cfg.aiProvider is --ai-provider, else the model's provider when
///   --ai-base-url, --ai-api-key-env or --ai-header is set;
/// - when it names the model's provider, the direct model wins;
/// - otherwise a gateway entry with the id `<provider>/<id>` wins, whatever
///   the environment;
/// - otherwise the direct model, except that with the gateway active and
///   no override the direct model is used only when Pi has a key for its
///   provider (hasConfiguredAuth), else a pass-through gateway model.
pub fn pi_route(provider: &str, values: &deepsec::Values, facts: &RouteFacts) -> Route {
    let set = |k: &str| values.get(k).is_some_and(|v| !v.is_empty());
    let override_provider = values
        .get("ai-provider")
        .filter(|v| !v.is_empty())
        .cloned()
        .or_else(|| {
            (set("ai-base-url") || set("ai-api-key-env") || set("ai-header"))
                .then(|| provider.to_string())
        });
    if let Some(file) = &facts.config_route
        && !set("ai-api-key-env")
        && !set("ai-base-url")
    {
        return Route::Unknown(format!(
            "The workspace config {file} has an ai setting, or may have one that deepsec-tui cannot read, and deepsec sends this run where that setting says, so deepsec-tui cannot tell who bills it. Look at the ai setting in {file} to see which account pays."
        ));
    }
    if provider == GATEWAY || override_provider.as_deref() == Some(provider) {
        return Route::Direct;
    }
    match facts.twin {
        Some(true) => return Route::Gateway,
        None => {
            return Route::Unknown(format!(
                "deepsec-tui could not read your Pi catalog, so it cannot tell whether deepsec finds this model on Vercel AI Gateway, which it would prefer to {provider}."
            ));
        }
        Some(false) => {}
    }
    if override_provider.is_some() {
        return Route::Direct;
    }
    match &facts.gateway_env {
        None => Route::Direct,
        Some(why) => Route::Unknown(format!(
            "{why}, so deepsec sends this run through Vercel AI Gateway unless your Pi config has a key for {provider}."
        )),
    }
}

/// Reads [RouteFacts] for a model (cheap: the environment and two small
/// files in the workspace folder).
fn route_facts(ctx: &Ctx, provider: &str, id: &str) -> RouteFacts {
    let twin_id = format!("{provider}/{id}");
    // deepsec's registry is Pi's whole catalog, not the enabledModels scope.
    let twin = ctx
        .config()
        .map(|cfg| cfg.in_full_catalog(GATEWAY, &twin_id));
    const GATEWAY_KEYS: [&str; 4] = [
        "AI_GATEWAY_API_KEY",
        "VERCEL_OIDC_TOKEN",
        "ANTHROPIC_BASE_URL",
        "OPENAI_BASE_URL",
    ];
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let trimmed = |v: String| v.strip_suffix('/').map(str::to_string).unwrap_or(v);
    let mut gateway_env = if env("AI_GATEWAY_API_KEY").is_some() {
        Some("AI_GATEWAY_API_KEY is set".to_string())
    } else if env("VERCEL_OIDC_TOKEN").is_some() {
        Some("VERCEL_OIDC_TOKEN is set (deepsec turns it into a gateway key)".to_string())
    } else if env("ANTHROPIC_BASE_URL").map(trimmed).as_deref()
        == Some("https://ai-gateway.vercel.sh")
        || env("OPENAI_BASE_URL").map(trimmed).as_deref() == Some("https://ai-gateway.vercel.sh/v1")
    {
        Some("A base URL in your environment points at Vercel AI Gateway".to_string())
    } else {
        None
    };
    let mut config_route = None;
    if let Some(ws) = &ctx.workspace {
        if gateway_env.is_none()
            && let Some((file, key)) = env_file_additions(&ws.dir)
                .into_iter()
                .find(|(_, k)| GATEWAY_KEYS.contains(&k.as_str()))
        {
            gateway_env = Some(format!("The workspace file {file} sets {key}"));
        }
        config_route = launch::config_route_file(ctx)
            .map(|f| clean_line(&tilde(&f), ctx.theme.ascii).into_string());
    }
    RouteFacts {
        twin,
        gateway_env,
        config_route,
    }
}

/// Who pays for a Pi model run: the one source for the Review's paid block
/// and the model detail box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payer {
    /// The provider's own account in the Pi config (cleaned id).
    Own(String),
    /// A model of Vercel AI Gateway itself: the gateway account.
    GatewayModel,
    /// The service at the Provider base URL the user set.
    BaseUrl,
    /// Vercel AI Gateway's copy of a model of this provider (cleaned id).
    GatewayCopy(String),
    /// Decided by deepsec (and the workspace config); why, cleaned, when
    /// it is known.
    Decided(Option<String>),
    /// A run without a Pi model (triage).
    Unnamed,
}

/// The route of a draft's Pi model run, read now (cheap: the environment,
/// the catalog and two small workspace files): None in script mode or
/// without a model.
pub fn route_for(draft: &Draft, ctx: &Ctx) -> Option<Route> {
    let spec = draft.command.spec();
    let m = draft.model.as_ref()?;
    if ctx.script.is_some() || !draft.uses_model() {
        return None;
    }
    Some(if spec.takes_over_terminal {
        Route::Unknown(format!(
            "deepsec {} chooses how it reaches the model itself (its credential route, --model-auth), and the workspace config can set that route; it can be Vercel AI Gateway.",
            spec.name
        ))
    } else {
        pi_route(
            &m.provider,
            &draft.values,
            &route_facts(ctx, &m.provider, &m.id),
        )
    })
}

/// Who pays, from the draft and its route ([route_for]).
pub fn payer(draft: &Draft, route: Option<&Route>, ascii: bool) -> Payer {
    let Some(m) = draft.model.as_ref() else {
        return if draft.uses_model() {
            Payer::Decided(None)
        } else {
            Payer::Unnamed
        };
    };
    let p = clean_line(&m.provider, ascii).into_string();
    let set = |k: &str| draft.values.get(k).is_some_and(|v| !v.is_empty());
    match route {
        Some(Route::Gateway) => Payer::GatewayCopy(p),
        Some(Route::Unknown(why)) => Payer::Decided(Some(clean_line(why, ascii).into_string())),
        None if draft.uses_model() => Payer::Decided(None),
        _ if m.provider == GATEWAY => Payer::GatewayModel,
        // --ai-base-url applies to the model's provider when no other
        // provider is named (buildAgentConfig, configureProviderOverrides).
        _ if set("ai-base-url")
            && draft
                .values
                .get("ai-provider")
                .is_none_or(|v| v.is_empty() || *v == m.provider) =>
        {
            Payer::BaseUrl
        }
        _ => Payer::Own(p),
    }
}

/// When Provider for the key and URL names a provider other than
/// the model's (typed or from a preset), the line that says which provider
/// receives the run: deepsec registers the overrides (base URL, key,
/// headers) for that provider only (configureProviderOverrides, cli.mjs
/// 70181-70204) and still resolves the model's own provider or its Vercel
/// AI Gateway copy (resolvePiModel, 70261-70289).
pub fn other_provider_line(draft: &Draft, route: Option<&Route>, ascii: bool) -> Option<String> {
    let m = draft.model.as_ref()?;
    let o = draft.values.get("ai-provider").filter(|v| !v.is_empty())?;
    if *o == m.provider || draft.is_pinned("ai-provider") || m.provider == GATEWAY {
        return None;
    }
    let p = clean_line(&m.provider, ascii);
    let o = clean_line(o, ascii);
    let to = match route? {
        Route::Direct => format!("your {p} account"),
        Route::Gateway => "Vercel AI Gateway".to_string(),
        Route::Unknown(_) => return None,
    };
    Some(format!(
        "Provider for the key and URL (--ai-provider) is {o}, not {p}: the run goes to {to}, not to {o}, and the base URL, key and header settings apply to {o} only."
    ))
}

/// The command line of a draft that does not validate, for display only:
/// the same order as deepsec::argv, without its checks.
fn unchecked_argv(draft: &Draft) -> Vec<OsString> {
    let spec = draft.command.spec();
    let mut out: Vec<OsString> = vec![spec.name.into()];
    if spec.model == ModelUse::Pi {
        out.extend(["--agent".into(), "pi".into()]);
        if let Some(m) = draft.model_slug() {
            out.extend(["--model".into(), m.into()]);
        }
        if let Some(t) = draft.thinking {
            out.extend(["--thinking-level".into(), t.as_str().into()]);
        }
    }
    for f in spec.flags() {
        let Some(raw) = draft.values.get(f.id) else {
            continue;
        };
        let flag = format!("--{}", f.id);
        match f.kind {
            Kind::Toggle => out.push(flag.into()),
            Kind::OptionalInteger { .. } if raw == "true" => out.push(flag.into()),
            Kind::Repeatable(_) => {
                for l in raw.split('\n') {
                    out.extend([flag.clone().into(), l.into()]);
                }
            }
            _ => out.extend([flag.into(), raw.into()]),
        }
    }
    let pos: Vec<_> = spec
        .positionals()
        .filter_map(|f| draft.values.get(f.id))
        .collect();
    if !pos.is_empty() {
        out.push("--".into());
        out.extend(pos.into_iter().map(OsString::from));
    }
    out
}

/// A file-set recipe's pull-request comment under a generated name
/// ([launch::list::generated_comment]) that a run already wrote (or that
/// cannot be checked) is asked for again without a path, so
/// [launch::with_recipe_list] makes a fresh name for the next run. The
/// written file is left where it is (the launch never removes one,
/// [launch::list::clear_old_comment]); a path the user chose is kept.
fn fresh_comment(mut draft: Draft, ctx: &Ctx) -> Draft {
    let file_set = draft.recipe.as_ref().is_some_and(|r| r.file_set.is_some());
    let written = launch::list::generated_comment(&draft, ctx).is_some_and(|p| {
        !matches!(std::fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    });
    if file_set && written {
        draft.values.insert("comment-out".into(), String::new());
    }
    draft
}

impl ReviewScreen {
    pub fn new(draft: Draft, ctx: &Ctx) -> Self {
        // A file-set recipe names the list file it will write; the command
        // line shows that path (the launch writes it there).
        let draft = launch::with_recipe_list(&fresh_comment(draft, ctx), ctx);
        let spec = draft.command.spec();
        let invalid = !draft.errors().is_empty();
        let focus = if ctx.script.is_some() {
            Focus::Run
        } else if invalid || spec.costs_money || spec.warning.is_some() {
            // A paid run starts with the safe button; enrich moves into the
            // box once the remote is known.
            Focus::Back
        } else {
            Focus::Run
        };
        let a = ctx.theme.ascii;
        let branch = data_branch(std::env::var_os("DEEPSEC_DATA_BRANCH").as_deref(), a);
        let program = match ctx.program_lookup() {
            crate::app::ctx::ProgramLookup::Found(p) => Ok(clean_line(&tilde(&p), a).into_string()),
            other => Err(clean_line(&other.problem().unwrap_or_default(), a).into_string()),
        };
        ReviewScreen {
            draft,
            focus,
            moved: false,
            confirm: LineInput::default(),
            scroll: 0,
            last_rows: 0,
            last_height: 0,
            top_scrolls: false,
            top_seen: false,
            remote: Remote::Checking,
            git: None,
            branch,
            route: None,
            program,
            last_cost: None,
            from_form: false,
            checking: None,
            stale_checks: 0,
        }
    }

    /// The Review opened from the settings form: Back pops to it.
    pub fn opened_from_form(mut self) -> Self {
        self.from_form = true;
        self
    }

    pub fn focus(&self) -> Focus {
        self.focus
    }

    pub fn remote(&self) -> &Remote {
        &self.remote
    }

    /// The first scrolled row of the details band.
    pub fn scroll(&self) -> usize {
        self.scroll
    }

    /// A recipe that passes a file list: the names the user is shown.
    fn recipe_files(&self) -> Option<&crate::app::draft::RecipeFiles> {
        launch::list::file_set(&self.draft)?;
        self.draft.recipe_files.as_ref()
    }

    fn is_enrich(&self, ctx: &Ctx) -> bool {
        ctx.script.is_none() && self.draft.command.spec().warning.is_some()
    }

    /// The input row is drawn only for enrich with a remote.
    fn has_input(&self, ctx: &Ctx) -> bool {
        self.is_enrich(ctx) && matches!(self.remote, Remote::Url(_))
    }

    /// Why Run cannot be pressed now (the text after the disabled button).
    pub fn blocked(&self, ctx: &Ctx) -> Option<String> {
        if !self.draft.errors().is_empty() {
            return Some("fix the settings first".into());
        }
        if self.is_enrich(ctx) {
            match self.remote {
                Remote::Checking => {
                    return Some(format!("checking the git remote{}", ctx.theme.g.ellipsis));
                }
                Remote::Missing => return Some("add a git remote first".into()),
                Remote::Refused { ref button, .. } => return Some(button.clone()),
                Remote::Url(_) if self.branch.is_err() => {
                    return Some("fix DEEPSEC_DATA_BRANCH first".into());
                }
                Remote::Url(_) if self.confirm.text() != PUSH => {
                    return Some("type push first".into());
                }
                Remote::Url(_) => {}
            }
        }
        if self.top_scrolls && !self.top_seen {
            return Some("scroll to the end of the command first".into());
        }
        if self.checking.is_some() {
            return Some(format!("checking the files{}", ctx.theme.g.ellipsis));
        }
        None
    }

    fn focus_order(&self, ctx: &Ctx) -> Vec<Focus> {
        if self.has_input(ctx) {
            vec![Focus::Confirm, Focus::Back, Focus::Run]
        } else {
            vec![Focus::Back, Focus::Run]
        }
    }

    fn move_focus(&mut self, dir: i32, ctx: &Ctx) {
        let order = self.focus_order(ctx);
        let i = order.iter().position(|f| *f == self.focus).unwrap_or(0) as i32;
        self.focus = order[(i + dir).clamp(0, order.len() as i32 - 1) as usize];
        self.moved = true;
    }

    fn back(&self, ctx: &Ctx) -> Action {
        let mut draft = self.draft.clone();
        // The list file is the Review's own: the settings never hold it
        // (a new name is chosen when the Review opens again).
        if launch::list::file_set(&draft).is_some() {
            draft.values.remove("files-from");
        }
        if self.from_form {
            Action::PopWith(Box::new(FlowBack(draft)))
        } else {
            // From Past runs: open the form on the same draft (the cursor
            // goes to the first error, if any).
            Action::Replace(Box::new(FormScreen::new(draft, ctx).at_first_error()))
        }
    }

    /// DESIGN.md §6 Confirmation after a refusal: the launch was refused
    /// (the files or the git facts changed, a stale check, a failed start).
    /// The focus goes back to the safe button, so the user moves to Run
    /// again and confirms what the Review shows now; enrich is typed again
    /// and its remote read again.
    fn refused(&mut self, ctx: &Ctx) -> Action {
        self.checking = None;
        self.stale_checks = 0;
        self.focus = Focus::Back;
        self.moved = true;
        if self.is_enrich(ctx) {
            self.confirm = LineInput::default();
            if let Some(ws) = ctx.workspace.as_ref() {
                self.remote = Remote::Checking;
                self.git = None;
                let data = ws.data_root.clone();
                let dir = ws.dir.clone();
                let ascii = ctx.theme.ascii;
                return Action::spawn(move |r| {
                    let (remote, facts) = read_remote(&data, &dir, ascii);
                    r.send(RemoteRead(remote, facts));
                });
            }
        }
        Action::None
    }

    fn press(&mut self, ctx: &Ctx) -> Action {
        match self.focus {
            Focus::Back => self.back(ctx),
            Focus::Confirm => Action::None,
            Focus::Run => match self.blocked(ctx) {
                Some(why) => Action::err(format!("{}{}.", why[..1].to_uppercase(), &why[1..])),
                None => {
                    // enrich: the launch reads the confirmed git facts
                    // again and refuses a difference.
                    let mut d = self.draft.clone();
                    if self.is_enrich(ctx)
                        && let (Some(facts), Ok(branch)) = (&self.git, &self.branch)
                    {
                        d.git = Some(git_scope::Confirmed {
                            facts: facts.clone(),
                            branch: branch.clone(),
                        });
                    }
                    // A file-set recipe: its files are listed again off
                    // the interface thread (trust, git, hashing); the
                    // launch follows when that ends.
                    if let Some(job) = launch::list::check_job(&d, ctx) {
                        self.checking = Some(d);
                        return Action::spawn(move |r| {
                            r.send(job());
                        });
                    }
                    Action::Launch(Box::new(d))
                }
            },
        }
    }

    /// The argv the command line shows (launch::resolve; in script mode
    /// the one the selection prints).
    fn command_argv(&self, ctx: &Ctx) -> Result<Vec<OsString>, String> {
        match launch::resolve(&self.draft, ctx) {
            Ok((argv, _)) => Ok(argv),
            Err(launch::LaunchError::Invalid(_)) => {
                let d = launch::with_current_project(&self.draft, ctx);
                Ok(unchecked_argv(&d))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    fn label(&self, ctx: &Ctx, s: &str, w: usize) -> Span<'static> {
        Span::styled(pad(s, w, &ctx.theme), ctx.theme.text())
    }

    /// The pinned top: command line, one block, the input row. Returns the
    /// lines and the index of the input row, if drawn.
    fn top_lines(&self, ctx: &Ctx, w: usize) -> (Vec<Line<'static>>, Option<usize>) {
        let t = &ctx.theme;
        let a = t.ascii;
        let spec = self.draft.command.spec();
        let mut lines = vec![Line::styled("Command line", t.strong())];
        match self.command_argv(ctx) {
            // Every argument byte for byte (launch::shown_arg escapes what a
            // terminal cannot show); breaks only between arguments or with
            // the glyph.
            Ok(argv) => lines.extend(
                launch::command_rows(&argv, w, 2, t.g.broken, a)
                    .into_iter()
                    .map(Line::raw),
            ),
            Err(e) => lines.extend(wrap(&clean_line(&e, a), w, 0).into_iter().map(Line::raw)),
        }
        lines.push(Line::default());
        let push_wrapped = |lines: &mut Vec<Line<'static>>, text: &str, indent: usize| {
            for l in wrap(text, w.saturating_sub(indent), 0) {
                lines.push(Line::raw(format!("{}{l}", " ".repeat(indent))));
            }
        };
        let marked = |lines: &mut Vec<Line<'static>>, m: Span<'static>, text: &str, bold: bool| {
            let rows = wrap(text, w.saturating_sub(2), 0);
            for (i, l) in rows.into_iter().enumerate() {
                let lead = if i == 0 { m.clone() } else { Span::raw(" ") };
                let style = if bold { t.strong() } else { t.text() };
                lines.push(Line::from(vec![
                    lead,
                    Span::raw(" "),
                    Span::styled(l, style),
                ]));
            }
        };
        let errs = self.draft.errors();
        let mut input_row = None;
        let provider = self
            .draft
            .model
            .as_ref()
            .map(|m| clean_line(&m.provider, a).into_string());
        // Who bills the run (the same source as the model detail box):
        // the head names it, and a line says why and
        // what the user can do.
        let fix = |p: &str| {
            spec.field("ai-provider").map(|f| {
                format!(
                    " To use your {p} account, set {} (--ai-provider) to {p} under Advanced.",
                    f.label
                )
            })
        };
        let decided = "This run uses AI and costs money. Which account pays is decided by deepsec.";
        let (paid_head, mut route_line): (String, Option<String>) =
            match payer(&self.draft, self.route.as_ref(), a) {
                Payer::GatewayCopy(p) => (
                    "This run uses AI and costs money: deepsec sends it through Vercel AI Gateway, which bills it.".into(),
                    Some(format!(
                        "deepsec's model list has {} on Vercel AI Gateway too, and deepsec picks that copy, not your {p} account.{}",
                        clean_line(&self.draft.model_slug().unwrap_or_default(), a),
                        fix(&p).unwrap_or_default()
                    )),
                ),
                Payer::Decided(Some(why)) => {
                    let fix = match &provider {
                        Some(p)
                            if !why.starts_with("The workspace config")
                                && !spec.takes_over_terminal =>
                        {
                            fix(p).unwrap_or_default()
                        }
                        _ => String::new(),
                    };
                    (decided.into(), Some(format!("{why}{fix}")))
                }
                Payer::Decided(None) => (decided.into(), None),
                Payer::GatewayModel => (
                    "This run uses AI and costs money on your Vercel AI Gateway account.".into(),
                    None,
                ),
                Payer::BaseUrl => (
                    "This run uses AI and costs money: deepsec sends it to the Provider base URL you set, and the service there bills it.".into(),
                    None,
                ),
                // The provider pin (user decision 2026-11-25) says why it is
                // the user's own account and how to undo it.
                Payer::Own(p) if self.draft.is_pinned("ai-provider") => (
                    format!("This run uses AI and costs money on your {p} account."),
                    spec.field("ai-provider").map(|f| {
                        format!(
                            "deepsec-tui set {} (--ai-provider) to {p}, so deepsec uses your {p} account and not a copy of the model on Vercel AI Gateway. Clear it under Advanced in the settings to let deepsec choose.",
                            f.label
                        )
                    }),
                ),
                Payer::Own(p) => (
                    format!("This run uses AI and costs money on your {p} account."),
                    None,
                ),
                Payer::Unnamed => (
                    "This run uses AI and costs money on your provider account.".into(),
                    None,
                ),
            };
        // A provider for the overrides (typed or from a preset)
        // other than the model's own does not move the run there.
        if let Some(line) = other_provider_line(&self.draft, self.route.as_ref(), a) {
            route_line = Some(match route_line {
                Some(l) => format!("{line} {l}"),
                None => line,
            });
        }
        if ctx.script.is_some() {
            marked(
                &mut lines,
                Span::styled(t.g.ok, t.ok()),
                "Nothing runs: deepsec-tui prints the selection for your script.",
                false,
            );
        } else if !errs.is_empty() {
            let labels = self.error_labels();
            let n = labels.len();
            marked(
                &mut lines,
                Span::styled(t.g.err, t.err()),
                &format!(
                    "Fix {n} setting{} first: {}.",
                    if n == 1 { "" } else { "s" },
                    labels.join(", ")
                ),
                true,
            );
        } else if spec.takes_over_terminal {
            marked(
                &mut lines,
                Span::styled(t.g.cost, t.cost()),
                &paid_head,
                true,
            );
            if let Some(l) = &route_line {
                push_wrapped(&mut lines, l, 2);
            }
            push_wrapped(
                &mut lines,
                &format!(
                    "deepsec has no spending cap for {}. It takes over the screen until it ends; ctrl+c inside it stops the run, and setup continues it.",
                    spec.name
                ),
                2,
            );
        } else if spec.warning.is_some() {
            marked(
                &mut lines,
                Span::styled(t.g.warn, t.danger()),
                &format!("{} commits and pushes with git when it ends", spec.name),
                true,
            );
            let data = ctx
                .workspace
                .as_ref()
                .map(|w| clean_line(&tilde(&w.data_root), a).into_string())
                .unwrap_or_else(|| "the data folder".into());
            // This review reads git (validation info d): say so, and that
            // it is not the git hints of the code folder.
            let note = format!(
                "This review runs git in {data} with that repository's own settings, to check what the push would do (not the git hints of the code folder)."
            );
            for l in wrap(&note, w.saturating_sub(2).max(10), 0) {
                lines.push(Line::raw(format!("  {l}")));
            }
            let git_row =
                |lines: &mut Vec<Line<'static>>, label: &str, value: Vec<Span<'static>>| {
                    let mut spans = vec![Span::raw("  "), self.label(ctx, label, GIT_LABEL_W)];
                    spans.extend(value);
                    lines.push(Line::from(spans));
                };
            match &self.remote {
                Remote::Checking => {
                    git_row(
                        &mut lines,
                        "Remote",
                        vec![Span::raw(format!("checking{}", t.g.ellipsis))],
                    );
                }
                Remote::Missing | Remote::Refused { .. } => {
                    let text = match &self.remote {
                        Remote::Refused { why, .. } => why.clone(),
                        _ => format!(
                            "No git remote in {data}. {} would fail at the push.",
                            spec.name
                        ),
                    };
                    let room = w.saturating_sub(2 + GIT_LABEL_W + 2);
                    for (i, l) in wrap(&text, room.max(10), 0).into_iter().enumerate() {
                        if i == 0 {
                            git_row(
                                &mut lines,
                                "Remote",
                                vec![Span::styled(t.g.err, t.err()), Span::raw(" "), Span::raw(l)],
                            );
                        } else {
                            lines
                                .push(Line::raw(format!("{}{l}", " ".repeat(2 + GIT_LABEL_W + 2))));
                        }
                    }
                }
                Remote::Url(urls) => {
                    // Where git push origin really sends (its push URLs),
                    // one row or more each.
                    let room = w.saturating_sub(2 + GIT_LABEL_W);
                    for (k, url) in urls.iter().enumerate() {
                        let text = format!("origin {url}");
                        for (i, l) in wrap(&text, room.max(10), 0).into_iter().enumerate() {
                            if i == 0 && k == 0 {
                                git_row(&mut lines, "Remote", vec![Span::raw(l)]);
                            } else {
                                lines
                                    .push(Line::raw(format!("{}{l}", " ".repeat(2 + GIT_LABEL_W))));
                            }
                        }
                    }
                    let branch = match &self.branch {
                        Ok(b) => vec![Span::raw(b.clone())],
                        Err(e) => vec![
                            Span::styled(t.g.err, t.err()),
                            Span::raw(" "),
                            Span::raw(e.clone()),
                        ],
                    };
                    let branch_text: String = branch.iter().map(|s| s.content.as_ref()).collect();
                    for (i, l) in wrap(&branch_text, room.max(10), 0).into_iter().enumerate() {
                        if i == 0 {
                            git_row(&mut lines, "Branch", vec![Span::raw(l)]);
                        } else {
                            lines.push(Line::raw(format!("{}{l}", " ".repeat(2 + GIT_LABEL_W))));
                        }
                    }
                    let to = if urls.len() == 1 {
                        "to that remote. Anyone with access to it can read them."
                    } else {
                        "to each of these URLs. Anyone with access to one of them can read them."
                    };
                    push_wrapped(
                        &mut lines,
                        &format!(
                            "This publishes your findings (file paths, code snippets, owner names) {to}"
                        ),
                        2,
                    );
                    push_wrapped(
                        &mut lines,
                        &format!("In {data}, its own git repository, deepsec then runs:"),
                        2,
                    );
                    let project = launch::project_of(&self.draft, ctx)
                        .map(|p| clean_line(&p, a).into_string())
                        .unwrap_or_else(|| "<project>".into());
                    let b = self.branch.as_deref().unwrap_or("<branch>");
                    for cmd in [
                        "git add -A".to_string(),
                        format!("git commit -m \"enrich: {project} (<n> files)\""),
                        format!("git pull --rebase origin {b}"),
                        format!("git push origin HEAD:{b}"),
                    ] {
                        push_wrapped(&mut lines, &cmd, 4);
                    }
                    push_wrapped(
                        &mut lines,
                        "Set DEEPSEC_DATA_BRANCH to push another branch.",
                        2,
                    );
                    // Git settings that are set but do not change this
                    // push; the others refuse enrich.
                    for n in self.git.iter().flat_map(|g| &g.notes) {
                        push_wrapped(&mut lines, &clean_line(n, a), 2);
                    }
                    input_row = Some(lines.len());
                    lines.push(Line::default());
                }
            }
        } else if spec.costs_money {
            marked(
                &mut lines,
                Span::styled(t.g.cost, t.cost()),
                &paid_head,
                true,
            );
            if let Some(l) = &route_line {
                push_wrapped(&mut lines, l, 2);
            }
            let cap = if let Some(v) = self.draft.values.get("max-cost-usd") {
                format!(
                    "deepsec stops at about ${} (spending cap).",
                    clean_line(v, a)
                )
            } else if self.draft.files_chosen()
                && crate::deepsec::ignored_with_chosen_files(spec.id, "limit")
            {
                // deepsec passes no file limit to a check of chosen files
                // (process2 call, cli.mjs 79318-79329).
                format!(
                    "deepsec has no spending cap for {}. A check of chosen files reads exactly those files; the file limit does not apply to it.",
                    spec.name
                )
            } else if let (Some(f), Some(v)) = (spec.field("limit"), self.draft.values.get("limit"))
            {
                format!(
                    "deepsec has no spending cap for {}. {} ({}) limits the work.",
                    spec.name,
                    f.label,
                    clean_line(v, a)
                )
            } else if let Some(f) = spec.field("limit") {
                format!(
                    "Nothing here limits the cost. {} is the simplest cap.",
                    f.label
                )
            } else {
                format!("deepsec has no spending cap for {}.", spec.name)
            };
            push_wrapped(&mut lines, &cap, 2);
            if let Some((cost, started)) = &self.last_cost {
                let when = started
                    .as_deref()
                    .map(|w| format!(" (started {})", clean_line(w, a)))
                    .unwrap_or_default();
                push_wrapped(
                    &mut lines,
                    &format!(
                        "Your last {} run here that recorded a cost: {}{when}.",
                        spec.name,
                        crate::ui::money::usd(Some(*cost))
                    ),
                    2,
                );
            }
        } else {
            // A command without AI cost has no block (DESIGN.md §8.6): no
            // mark means no AI cost, as on Home. Drop the blank row that
            // would separate it.
            lines.pop();
        }
        (lines, input_row)
    }

    fn error_labels(&self) -> Vec<String> {
        let errs = self.draft.errors();
        let spec = self.draft.command.spec();
        let mut labels: Vec<String> = Vec::new();
        for e in &errs {
            let label = spec
                .field(&e.field)
                .map(|f| f.label.to_string())
                .unwrap_or_else(|| match e.field.as_str() {
                    deepsec::MODEL_ID => "Model".into(),
                    _ => "Thinking level".into(),
                });
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
        labels
    }

    fn details(&self, ctx: &Ctx, w: usize) -> Vec<Line<'static>> {
        let t = &ctx.theme;
        let a = t.ascii;
        let spec = self.draft.command.spec();
        let mut lines = Vec::new();
        let value_w = w.saturating_sub(LABEL_W).max(10);
        let rows = |label: &str, pieces: Vec<String>, lines: &mut Vec<Line<'static>>| {
            for (i, l) in pieces.into_iter().enumerate() {
                let lab = if i == 0 { label } else { "" };
                lines.push(Line::from(vec![
                    self.label(ctx, lab, LABEL_W),
                    Span::raw(l),
                ]));
            }
        };
        let row = |label: &str, text: &str, lines: &mut Vec<Line<'static>>| {
            rows(label, wrap(text, value_w, 0), lines)
        };
        // Paths break after a '/' (DESIGN.md §8.8).
        let path_row = |label: &str, text: &str, lines: &mut Vec<Line<'static>>| {
            rows(label, wrap_path(text, value_w), lines)
        };
        // The command is in the header and the command line; Details does
        // not name it again.
        if ctx.script.is_none() {
            // The program every launch starts.
            match &self.program {
                Ok(p) => path_row("Program", p, &mut lines),
                Err(e) => row("Program", e, &mut lines),
            }
        }
        let project = launch::project_of(&self.draft, ctx);
        if let Some(p) = project.clone() {
            // A file-list check names the folder its list is written
            // against and passed as --root (launch::list::list_root).
            let root = if launch::list::file_set(&self.draft).is_some() {
                launch::list::list_root(&self.draft, ctx)
                    .ok()
                    .map(|r| tilde(&r))
            } else {
                ctx.projects
                    .iter()
                    .find(|x| x.id == p)
                    .and_then(|x| x.root_path.as_deref())
                    .map(tilde)
            };
            let p = clean_line(&p, a);
            let text = match root {
                Some(r) => format!("{p}  ({})", clean_line(&r, a)),
                None => p.into_string(),
            };
            path_row("Project", &text, &mut lines);
        }
        if let Some(r) = &self.draft.recipe {
            let name = deepsec::recipe(&r.id).map_or(r.id.as_str(), |x| x.name);
            row("Recipe", &clean_line(name, a), &mut lines);
        }
        // Send findings to a worktree: where it writes, and why git
        // ignores it (launch::worktree).
        if launch::worktree::is_worktree_recipe(&self.draft)
            && let Some(wt) = launch::worktree::worktree_of(&self.draft)
        {
            use launch::worktree::{FOLDER, MARKER};
            path_row("Worktree", &clean_line(&tilde(&wt), a), &mut lines);
            path_row(
                "Writes to",
                &clean_line(&tilde(&wt.join(FOLDER)), a),
                &mut lines,
            );
            row(
                "Git",
                &format!(
                    "The folder is ignored by git through its own {MARKER} (*), written before the export. A folder already there must hold only that file and earlier export files, no link; the export replaces those files."
                ),
                &mut lines,
            );
        }
        if let Some(files) = self.recipe_files() {
            let (fit, left) = files.split();
            let total = fit.len() + files.later();
            let text = if total > fit.len() {
                format!(
                    "{} of {total} to read in this run (at most {}; run it again for the next)",
                    fit.len(),
                    deepsec::FAILED_LIMIT
                )
            } else {
                format!("{} to read", fit.len())
            };
            row("Files", &text, &mut lines);
            if let Some(v) = launch::list::file_set(&self.draft).and_then(|set| files.volume(set)) {
                row("Volume", &v, &mut lines);
            }
            if !left.is_empty() {
                row(
                    "Left out",
                    &format!(
                        "{} {} deepsec-tui does not pass (v lists why)",
                        left.len(),
                        if left.len() == 1 { "file" } else { "files" }
                    ),
                    &mut lines,
                );
            }
        }
        if self.draft.uses_model() {
            let m = self
                .draft
                .model_slug()
                .map(|s| clean_line(&s, a).into_string())
                .unwrap_or_else(|| "none chosen".into());
            row("Model", &m, &mut lines);
            let th = match self.draft.thinking {
                Some(l) => l.as_str(),
                // D9: a re-run of a run that recorded no level.
                None if self.draft.thinking_unrecorded => {
                    "deepsec default (xhigh): the stopped run recorded no level"
                }
                None => "deepsec default (xhigh)",
            };
            row("Thinking", th, &mut lines);
        }
        if let Some(run) = self.draft.values.get("run-id") {
            row(
                "Resumes",
                &format!("run {}", clean_line(run, a)),
                &mut lines,
            );
        }
        let changed: Vec<_> = spec
            .fields
            .iter()
            .filter(|f| self.draft.values.contains_key(f.id))
            // Shown once, in their own rows (screen review #12): the run in
            // Resumes, the project in Project.
            .filter(|f| f.id != "run-id")
            .filter(|f| f.id != "project-id" || project.as_ref() != self.draft.values.get(f.id))
            .collect();
        if changed.is_empty() {
            row("Settings", "All deepsec defaults.", &mut lines);
        } else {
            let label_w = 32.min(value_w / 2);
            let v_w = value_w.saturating_sub(label_w).max(8);
            for (i, f) in changed.iter().enumerate() {
                let lab = if i == 0 { "Settings" } else { "" };
                let mut v =
                    clean_line(&self.draft.values[f.id].replace('\n', ", "), a).into_string();
                if self.draft.is_pinned(f.id) {
                    v = format!("{v} ({})", crate::app::draft::PINNED);
                }
                let pieces = if f.kind == Kind::Path {
                    wrap_path(&v, v_w)
                } else {
                    wrap(&v, v_w, 0)
                };
                for (j, l) in pieces.into_iter().enumerate() {
                    let flabel = if j == 0 {
                        pad(&fit(f.label, label_w, Fit::End, t), label_w, t)
                    } else {
                        " ".repeat(label_w)
                    };
                    lines.push(Line::from(vec![
                        self.label(ctx, if j == 0 { lab } else { "" }, LABEL_W),
                        Span::raw(flabel),
                        Span::styled(l, t.strong()),
                    ]));
                }
            }
            for l in wrap("Everything else uses the deepsec default.", value_w, 0) {
                lines.push(Line::from(vec![
                    Span::raw(" ".repeat(LABEL_W)),
                    Span::raw(l),
                ]));
            }
        }
        lines
    }

    fn run_label(&self, ctx: &Ctx) -> String {
        let spec = self.draft.command.spec();
        if ctx.script.is_some() {
            "Print the selection".into()
        } else if spec.warning.is_some() {
            "Enrich and push".into()
        } else if spec.takes_over_terminal {
            format!("Hand over to deepsec {}", spec.name)
        } else if spec.costs_money {
            format!("Run {} {} costs money", spec.name, ctx.theme.g.dot)
        } else {
            format!("Run {}", spec.name)
        }
    }
}

impl Screen for ReviewScreen {
    fn title(&self) -> String {
        "Review".into()
    }

    fn help_extra(&self, _ctx: &Ctx) -> Vec<crate::ui::help::Section> {
        glossary_help(self.draft.command).into_iter().collect()
    }

    /// Back from a run started here: a comment it wrote under the
    /// generated name gets a fresh name for the next run (fresh_comment).
    fn on_resume(&mut self, ctx: &Ctx) -> Action {
        let d = fresh_comment(self.draft.clone(), ctx);
        if d.values.get("comment-out") != self.draft.values.get("comment-out") {
            self.draft = launch::with_recipe_list(&d, ctx);
        }
        Action::None
    }

    fn heading(&self) -> String {
        format!("Review of {}", self.draft.command.name())
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.focus == Focus::Confirm {
            return vec![KeyId::Next, KeyId::Cancel, KeyId::F1Help];
        }
        let mut keys = vec![
            KeyId::Buttons,
            KeyId::Press,
            KeyId::Back,
            KeyId::Copy,
            KeyId::ScrollD,
            KeyId::Quit,
        ];
        if self.recipe_files().is_some() {
            keys.insert(4, KeyId::Files);
        }
        keys
    }

    fn on_return(&mut self, value: Box<dyn std::any::Any>, _ctx: &Ctx) -> Action {
        if let Ok(n) = value.downcast::<NewFiles>()
            && self.recipe_files().is_some()
        {
            self.draft.recipe_files = Some(n.0);
        }
        Action::None
    }

    fn typing(&self) -> bool {
        self.focus == Focus::Confirm
    }

    fn on_refused(&mut self, ctx: &Ctx) -> Action {
        self.refused(ctx)
    }

    fn on_enter(&mut self, ctx: &Ctx) -> Action {
        let mut jobs = Vec::new();
        if self.is_enrich(ctx) {
            match ctx.workspace.as_ref() {
                Some(ws) => {
                    let data = ws.data_root.clone();
                    let dir = ws.dir.clone();
                    let ascii = ctx.theme.ascii;
                    jobs.push(Action::spawn(move |r| {
                        let (remote, facts) = read_remote(&data, &dir, ascii);
                        r.send(RemoteRead(remote, facts));
                    }));
                }
                None => self.remote = Remote::Missing,
            }
        }
        let spec = self.draft.command.spec();
        // The AI route: the environment and two small files,
        // read here once.
        self.route = route_for(&self.draft, ctx);
        if spec.costs_money
            && let (Some(ws), Some(project)) =
                (ctx.workspace.clone(), launch::project_of(&self.draft, ctx))
        {
            let name = spec.name.to_string();
            jobs.push(Action::spawn(move |r| {
                // Newest first (list_runs). A run without a cost (killed,
                // nothing to do) or with 0 (an agent that reports none)
                // says nothing about what a run costs: skipped.
                let cost = workspace::list_runs(&ws, &project).ok().and_then(|l| {
                    l.runs
                        .into_iter()
                        .filter(|run| run.kind.as_ref().is_some_and(|k| k.as_str() == name))
                        .find_map(|run| {
                            let c = run.cost_usd().filter(|c| c.is_finite() && *c > 0.0)?;
                            let when = run
                                .created_at
                                .as_deref()
                                .and_then(crate::ui::time::parse_iso)
                                .and_then(crate::ui::time::short_local);
                            Some((c, when))
                        })
                });
                r.send(LastCost(cost));
            }));
        }
        Action::Batch(jobs)
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let msg = match msg.downcast::<RemoteRead>() {
            Ok(r) => {
                self.remote = r.0;
                self.git = r.1;
                if matches!(self.remote, Remote::Url(_))
                    && !self.moved
                    && self.focus == Focus::Back
                    && self.draft.errors().is_empty()
                    && self.is_enrich(ctx)
                {
                    // DESIGN.md §6 Confirmation: focus starts in the box.
                    self.focus = Focus::Confirm;
                }
                return Action::None;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<launch::list::FilesChecked>() {
            Ok(done) => {
                // The files of the pressed draft were listed: launch it.
                // (A Review that was left gets no message: the app drops it.)
                return match self.checking.take() {
                    Some(d)
                        if d.values.get("files-from").map(std::path::PathBuf::from)
                            == Some(done.path.clone()) =>
                    {
                        // Too old to pass on: the check took, or its
                        // message waited, longer than CHECK_FRESH of
                        // running time (a monotonic clock, which does not
                        // count a suspend; the launch checks each file
                        // again at the write anyway). Checked again in the
                        // background a few times, the Review saying
                        // "checking the files"; then it stops
                        // and says so.
                        if done.stale() {
                            if self.stale_checks >= STALE_CHECKS {
                                self.stale_checks = 0;
                                let _ = self.refused(ctx);
                                return Action::warn(format!(
                                    "The files were checked {} times, and each check took longer than {} s, too long to pass on. Nothing was started; move to Run and press enter to try again.",
                                    STALE_CHECKS + 1,
                                    launch::list::CHECK_FRESH.as_secs()
                                ));
                            }
                            if let Some(job) = launch::list::check_job(&d, ctx) {
                                self.stale_checks += 1;
                                self.checking = Some(d);
                                return Action::spawn(move |r| {
                                    r.send(job());
                                });
                            }
                        }
                        self.stale_checks = 0;
                        let mut d = d;
                        d.files_checked = Some(done);
                        Action::Launch(Box::new(d))
                    }
                    _ => Action::None,
                };
            }
            Err(m) => m,
        };
        if let Ok(c) = msg.downcast::<LastCost>() {
            self.last_cost = c.0;
        }
        Action::None
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        match key {
            KeyId::Buttons => {
                self.move_focus(horizontal(ev), ctx);
                Action::None
            }
            KeyId::Press => self.press(ctx),
            KeyId::Files => match self.recipe_files() {
                Some(f) => Action::Push(Box::new(files::FilesView::new(f.clone()))),
                None => Action::None,
            },
            KeyId::ScrollD => {
                let max = self.last_rows.saturating_sub(self.last_height);
                self.scroll = match nav(ev) {
                    Some(Nav::Up) => self.scroll.saturating_sub(1),
                    Some(Nav::Down) => (self.scroll + 1).min(max),
                    Some(Nav::PageUp) => self.scroll.saturating_sub(self.last_height.max(1)),
                    Some(Nav::PageDown) => (self.scroll + self.last_height.max(1)).min(max),
                    Some(Nav::First) => 0,
                    Some(Nav::Last) => max,
                    None => self.scroll,
                };
                Action::None
            }
            KeyId::Copy => match self.command_argv(ctx) {
                Ok(argv) => {
                    let a = ctx.theme.ascii;
                    crate::tui::copy_to_clipboard(&launch::command_line(&argv, a));
                    let shell = if launch::needs_bash(&argv, a) {
                        format!(" {}", launch::NEEDS_BASH)
                    } else {
                        String::new()
                    };
                    Action::ok(format!(
                        "Sent the command line to the clipboard. Some terminals ignore this; select it with the mouse there.{shell}"
                    ))
                }
                Err(e) => Action::err(e),
            },
            // DESIGN.md §5: esc goes back one screen (Past runs, the run
            // view); the button opens the settings (§8.11).
            KeyId::Back if !self.from_form => Action::Pop,
            KeyId::Back => self.back(ctx),
            _ => Action::None,
        }
    }

    fn on_text(&mut self, ev: &KeyEvent, ctx: &Ctx) -> Action {
        if matches!(ev.code, KeyCode::Tab | KeyCode::Down) {
            self.move_focus(1, ctx);
            return Action::None;
        }
        match self.confirm.handle(ev) {
            InputEvent::Cancel => {
                // Cancel typing: leave the box (esc again goes back).
                self.focus = Focus::Back;
                self.moved = true;
                Action::None
            }
            InputEvent::Submit if self.confirm.text() == PUSH => {
                // DESIGN.md §6 Confirmation: enter in the box checks the
                // word and moves to the safe button, so a held enter cannot
                // push; Enrich and push is reached with a move key only.
                self.focus = Focus::Back;
                self.moved = true;
                Action::None
            }
            InputEvent::Submit => Action::err("Type push, then enter."),
            _ => Action::None,
        }
    }

    fn on_quit(&mut self, _ev: &KeyEvent, ctx: &Ctx) -> Action {
        // DESIGN.md §5: q with changed settings asks first.
        // deepsec-tui's provider pin is not a change of the user's.
        let n = self.draft.user_values().len();
        if n > 0 && ctx.script.is_none() {
            return Action::Push(Box::new(super::form::DiscardDialog::new(n)));
        }
        Action::Quit(crate::app::QUIT_CODE)
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        // The header names the screen ('Review of <cmd>').
        let title = clean_line("", t.ascii);
        let inner = pane(t, &title, None, true).inner(area);
        let w = inner.width as usize;
        let h = inner.height as usize;
        let (top, input_row) = self.top_lines(ctx, w);
        let details = self.details(ctx, w);
        // Height rule: pinned top + rule + blank + buttons first; details get
        // the rest, at least 1 row.
        let fixed = 3;
        self.top_scrolls = top.len() + fixed + 1 > h;
        let (top_shown, region_rows, region_h, top_h): (
            Vec<Line<'static>>,
            Vec<Line<'static>>,
            usize,
            usize,
        );
        let rule_up;
        if self.top_scrolls {
            // The pinned top scrolls with the details as one band.
            let mut all = top.clone();
            all.push(Line::default());
            all.extend(details);
            region_h = h.saturating_sub(2);
            let max = all.len().saturating_sub(region_h);
            if self.focus == Focus::Confirm
                && let Some(i) = input_row
            {
                // Scrolling follows focus.
                if i < self.scroll {
                    self.scroll = i;
                } else if i >= self.scroll + region_h {
                    self.scroll = i + 1 - region_h;
                }
            }
            self.scroll = self.scroll.min(max);
            if self.scroll + region_h >= top.len() {
                self.top_seen = true;
            }
            region_rows = all;
            top_shown = Vec::new();
            top_h = 0;
            rule_up = 0;
        } else {
            top_h = top.len();
            region_h = h.saturating_sub(top_h + fixed);
            let max = details.len().saturating_sub(region_h);
            self.scroll = self.scroll.min(max);
            rule_up = self.scroll;
            region_rows = details;
            top_shown = top;
        }
        self.last_rows = region_rows.len();
        self.last_height = region_h;
        let below = region_rows.len().saturating_sub(self.scroll + region_h);
        let block = pane_marks(pane(t, &title, None, true), t, true, 0, below);
        f.render_widget(block, area);
        // Pinned top.
        let top_rect = Rect::new(inner.x, inner.y, inner.width, top_h as u16);
        draw_lines(f, top_rect, top_shown);
        // The Details rule, with '↑ n more' at its right end once scrolled.
        let mut y = inner.y + top_h as u16;
        if !self.top_scrolls {
            let label = format!("{} Details ", t.g.rule);
            let up = if rule_up > 0 {
                format!(" {} {rule_up} more", t.g.up)
            } else {
                String::new()
            };
            let fill = w.saturating_sub(width(&label) + width(&up));
            draw_lines(
                f,
                Rect::new(inner.x, y, inner.width, 1),
                vec![Line::from(vec![
                    Span::styled(label, t.dim()),
                    Span::styled(t.g.rule.repeat(fill), t.dim()),
                    Span::styled(up, t.strong()),
                ])],
            );
            y += 1;
        }
        let shown: Vec<Line<'static>> = region_rows
            .into_iter()
            .skip(self.scroll)
            .take(region_h)
            .collect();
        draw_lines(
            f,
            Rect::new(inner.x, y, inner.width, region_h as u16),
            shown,
        );
        // The input row of enrich, in the form-row columns.
        if let Some(i) = input_row {
            let row_y = if self.top_scrolls {
                (i >= self.scroll && i < self.scroll + region_h)
                    .then(|| inner.y + (i - self.scroll) as u16)
            } else {
                Some(inner.y + i as u16)
            };
            if let Some(ry) = row_y {
                let sel = self.focus == Focus::Confirm;
                let rows = row_area(Rect::new(inner.x, ry, inner.width, 1));
                let label = "Type push to confirm   ";
                let room = (rows.width as usize)
                    .saturating_sub(3 + width(label) + 1)
                    .clamp(1, 20);
                // Drawn clean; the typed bytes stay as typed.
                let (shown, x) = clean_view(&self.confirm, room, t);
                let cursor = if sel {
                    Span::styled(t.g.sel.to_string(), t.strong())
                } else {
                    Span::raw(" ")
                };
                draw_lines(
                    f,
                    rows,
                    vec![Line::from(vec![
                        cursor,
                        Span::raw("  "),
                        Span::raw(label),
                        Span::styled(format!("{shown:<room$}"), t.input()),
                    ])],
                );
                if sel {
                    f.set_cursor_position(Position::new(
                        rows.x + (3 + width(label) + x) as u16,
                        ry,
                    ));
                }
            }
        }
        // Pinned bottom: the button row on the last inner row.
        let blocked = self.blocked(ctx);
        // From the form and from Past runs (which opens the form in its
        // place) the button leads to the settings.
        let back_label = "Back to settings";
        let mut spans = vec![
            button(t, back_label, self.focus == Focus::Back, true),
            Span::raw("   "),
            button(
                t,
                &self.run_label(ctx),
                self.focus == Focus::Run,
                blocked.is_none(),
            ),
        ];
        if let Some(why) = &blocked {
            // One row: what does not fit ends with the ellipsis (the whole
            // reason is on the context line when the button has focus).
            let used: usize = spans.iter().map(Span::width).sum();
            let room = w.saturating_sub(used + 2);
            if room > 0 {
                spans.push(Span::raw(format!("  {}", fit(why, room, Fit::End, t))));
            }
        }
        let by = inner.bottom().saturating_sub(1);
        if inner.height > 0 {
            draw_lines(
                f,
                Rect::new(inner.x, by, inner.width, 1),
                vec![Line::from(spans)],
            );
        }
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let mut line = self.focus_context(ctx);
        if self.focus != Focus::Confirm && self.recipe_files().is_some() {
            line.spans.push(Span::raw(format!(" {LIST_WRITTEN}")));
        }
        // Where the copy is offered (the buttons) and a $'...'
        // form is on screen, say which shells read it.
        if self.focus != Focus::Confirm
            && self
                .command_argv(ctx)
                .is_ok_and(|argv| launch::needs_bash(&argv, ctx.theme.ascii))
        {
            line.spans
                .push(Span::raw(format!(" {}", launch::NEEDS_BASH)));
        }
        line
    }
}

impl ReviewScreen {
    fn focus_context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        let spec = self.draft.command.spec();
        match self.focus {
            // D8: the word is typed and enter moved here, not to the push.
            Focus::Back if self.is_enrich(ctx) && self.confirm.text() == PUSH => {
                Line::raw(format!(
                    "push is typed. Move right to Enrich and push to run it; enter here {} the settings. Nothing has run.",
                    if self.from_form {
                        "goes back to"
                    } else {
                        "opens"
                    }
                ))
            }
            Focus::Back if self.from_form => {
                Line::raw("enter goes back to the settings. Nothing has run.")
            }
            // Past runs or the run view: the settings were not shown before.
            Focus::Back => Line::raw("enter opens the settings. Nothing has run."),
            Focus::Confirm => Line::raw("Type push, then enter."),
            Focus::Run if ctx.script.is_some() => {
                Line::raw("enter prints the selection and quits.")
            }
            Focus::Run => match self.blocked(ctx) {
                Some(why) => Line::raw(format!("{}{}.", why[..1].to_uppercase(), &why[1..])),
                None if spec.warning.is_some() => Line::raw(format!(
                    "enter runs {}, which then commits and pushes the data folder.",
                    spec.name
                )),
                None if spec.takes_over_terminal => Line::from(vec![
                    Span::styled(t.g.cost, t.cost()),
                    Span::raw(format!(
                        " enter hands the terminal to deepsec {}; it costs money.",
                        spec.name
                    )),
                ]),
                None if spec.costs_money => Line::from(vec![
                    Span::styled(t.g.cost, t.cost()),
                    Span::raw(" enter starts the paid run."),
                ]),
                None => Line::raw("enter starts the run."),
            },
        }
    }
}

/// The glossary words the settings and the Review of a command can show
/// (DESIGN.md §6 Glossary): a check's files left out and the pass of
/// process, the coverage step of init and setup.
pub(crate) fn glossary_help(cmd: crate::deepsec::CommandId) -> Option<crate::ui::help::Section> {
    use crate::deepsec::CommandId;
    use crate::glossary::{COVERAGE, LEFT_OUT, PASS};
    match cmd {
        CommandId::Process => Some(crate::glossary::section(&[&LEFT_OUT, &PASS])),
        CommandId::Init | CommandId::Setup => Some(crate::glossary::section(&[&COVERAGE])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::app::App;
    use crate::app::screens::home::HomeScreen;
    use crate::deepsec::CommandId;
    use ratatui::{Terminal, backend::TestBackend};

    fn render(app: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn review(ctx: Ctx, draft: Draft) -> String {
        let r = ReviewScreen::new(draft, &ctx);
        let mut app = App::new(ctx, Box::new(HomeScreen::new()));
        app.push(Box::new(r));
        app.wait_jobs();
        render(&mut app, 120, 36)
    }

    // After a run wrote its pull-request comment under a generated name,
    // a new Review of the same draft (the run view's r) and the Review the
    // user goes back to both get a fresh generated name, so the launch's
    // check (clear_old_comment, which refuses an existing generated file and
    // never removes it) passes; the first comment stays where it is.
    #[test]
    fn a_written_comment_gets_a_fresh_name_for_the_next_run() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = std::fs::canonicalize(tmp.path()).unwrap().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.cache_dir = Some(cache.clone());
        ctx.project = Some("web-store".into());
        let mut d = Draft::new(CommandId::Process);
        d.recipe = Some(crate::app::draft::RecipeRef {
            id: crate::deepsec::recipe_ids::CHECK_UNCOMMITTED.into(),
            file_set: Some(crate::deepsec::FileSet::Uncommitted),
        });
        d.values.insert("comment-out".into(), String::new());
        let mut first = ReviewScreen::new(d, &ctx);
        let name = |s: &ReviewScreen| s.draft.values.get("comment-out").cloned().unwrap();
        let written = name(&first);
        assert!(written.starts_with(cache.to_str().unwrap()), "{written}");
        assert!(launch::list::clear_old_comment(&first.draft, &ctx).is_ok());
        // The first run wrote its comment.
        std::fs::write(&written, "the first run's comment\n").unwrap();
        // r on the run view: a new Review of the launched draft.
        let again = ReviewScreen::new(first.draft.clone(), &ctx);
        assert_ne!(name(&again), written);
        assert!(name(&again).starts_with(cache.to_str().unwrap()));
        assert!(
            launch::list::clear_old_comment(&again.draft, &ctx).is_ok(),
            "{:?}",
            launch::list::clear_old_comment(&again.draft, &ctx)
                .err()
                .map(|e| e.to_string())
        );
        // Back from the run view to the Review it was started from.
        first.on_resume(&ctx);
        assert_ne!(name(&first), written);
        assert!(launch::list::clear_old_comment(&first.draft, &ctx).is_ok());
        // The never-delete rule: the first comment is still there.
        assert_eq!(
            std::fs::read_to_string(&written).unwrap(),
            "the first run's comment\n"
        );
        // A path the user chose is kept as it is, written or not.
        let own = cache.join("my-comment.md");
        std::fs::write(&own, "mine\n").unwrap();
        let mut d = first.draft.clone();
        d.values
            .insert("comment-out".into(), own.display().to_string());
        let mine = ReviewScreen::new(d, &ctx);
        assert_eq!(name(&mine), own.display().to_string());
    }

    // Plan v2 B: the Review of a change check that needs more than one run
    // shows the volume line; a single run does not.
    #[test]
    fn the_review_shows_the_volume_line_only_for_more_than_one_run() {
        let ctx = || {
            let mut ctx = Ctx::for_tests();
            ctx.project = Some("web-store".into());
            ctx
        };
        let draft = |total: usize| {
            let mut d = Draft::new(CommandId::Process);
            d.recipe = Some(crate::app::draft::RecipeRef {
                id: crate::deepsec::recipe_ids::CHECK_UNPUSHED.into(),
                file_set: Some(crate::deepsec::FileSet::Unpushed),
            });
            let n = total.min(crate::deepsec::FAILED_LIMIT);
            d.recipe_files = Some(crate::app::draft::RecipeFiles {
                names: (0..n)
                    .map(|i| format!("src/f{i}.ts").into_bytes())
                    .collect(),
                total,
                left_out: Vec::new(),
            });
            d
        };
        let s = review(ctx(), draft(212));
        assert!(s.contains("212 files to read: 50 in this run"), "{s}");
        assert!(s.contains("about 5 runs in all"), "{s}");
        let s = review(ctx(), draft(50));
        assert!(!s.contains("runs in all"), "{s}");
        assert!(s.contains("50 to read"), "{s}");
    }

    // A background file check that comes back too old
    // to pass on (CHECK_FRESH) is asked again a bounded number of times;
    // then the Review stops checking, says so and offers to try again (Run),
    // instead of saying "checking the files" for ever.
    #[test]
    fn a_check_that_keeps_coming_back_stale_is_asked_again_a_bounded_number_of_times() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.cache_dir = Some(std::fs::canonicalize(tmp.path()).unwrap());
        ctx.project = Some("web-store".into());
        let mut d = Draft::new(CommandId::Process);
        d.recipe = Some(crate::app::draft::RecipeRef {
            id: crate::deepsec::recipe_ids::CHECK_UNCOMMITTED.into(),
            file_set: Some(crate::deepsec::FileSet::Uncommitted),
        });
        let mut r = ReviewScreen::new(d, &ctx);
        let path = std::path::PathBuf::from(r.draft.values.get("files-from").unwrap());
        let old = std::time::Instant::now()
            .checked_sub(launch::list::CHECK_FRESH + std::time::Duration::from_secs(1))
            .unwrap();
        let stale = || -> Msg {
            Box::new(launch::list::FilesChecked {
                path: path.clone(),
                root: std::path::PathBuf::new(),
                at: old,
                set: Err("old".into()),
            })
        };
        for round in 0..2 {
            r.checking = Some(r.draft.clone());
            r.focus = Focus::Run;
            for _ in 0..STALE_CHECKS {
                let a = r.on_message(stale(), &ctx);
                assert!(matches!(a, Action::Spawn(_)), "round {round}: {a:?}");
                assert!(r.checking.is_some());
            }
            match r.on_message(stale(), &ctx) {
                Action::Note(n) => {
                    assert!(n.text.contains("Nothing was started"), "{}", n.text);
                    assert!(n.text.contains("move to Run"), "{}", n.text);
                }
                other => panic!("round {round}: expected a note, got {other:?}"),
            }
            // D1: the refusal puts the focus back on the safe button.
            assert_eq!(r.focus, Focus::Back, "round {round}");
            assert!(r.checking.is_none(), "still checking after the bound");
        }
    }

    // Two spaces, a tab and a trailing space are shown as
    // they run, not collapsed.
    #[test]
    fn review_shows_white_space_exactly() {
        let mut ctx = Ctx::for_tests();
        ctx.script = Some(crate::cli::Format::Human);
        let mut d = Draft::new(CommandId::Enrich);
        d.values.insert("filter".into(), "a  b\tc ".into());
        let all = review(ctx, d);
        assert!(all.contains("--filter $'a  b\\tc '"), "{all}");
    }

    // Where the copy is offered and a $'...' form is on screen,
    // the context line (and the copy note) says it needs bash or zsh; a
    // command line without that form says nothing about shells.
    #[test]
    fn dollar_quote_form_names_its_shells() {
        for (filter, shown) in [("a\tb", true), ("a b", false)] {
            let mut ctx = Ctx::for_tests();
            ctx.script = Some(crate::cli::Format::Human);
            let mut d = Draft::new(CommandId::Enrich);
            d.values.insert("filter".into(), filter.into());
            let r = ReviewScreen::new(d, &ctx);
            let mut app = App::new(ctx, Box::new(HomeScreen::new()));
            app.push(Box::new(r));
            app.wait_jobs();
            let line = app.context_text().join(" ");
            assert_eq!(line.contains("needs bash or zsh"), shown, "{line}");
            app.handle_key(KeyEvent::new(
                KeyCode::Char('c'),
                crossterm::event::KeyModifiers::NONE,
            ));
            let note = app.note().unwrap().text.clone();
            assert!(note.starts_with("Sent the command line"), "{note}");
            assert_eq!(note.contains("needs bash or zsh"), shown, "{note}");
        }
    }

    // The enrich confirmation input is drawn clean (a bidi
    // override and a strike-through overlay do not reach the buffer) while
    // the typed text keeps its bytes and the cursor sits after the cleaned
    // text before it.
    #[test]
    fn confirm_input_is_drawn_clean() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("w");
        std::fs::create_dir_all(ws.join("data")).unwrap();
        std::fs::write(
            ws.join("deepsec.config.ts"),
            "export default { projects: [] }",
        )
        .unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.size = (120, 36);
        // A workspace, so the remote is read in the background and the
        // value set below stays until that result arrives (never here).
        ctx.workspace = workspace::discover_with_data_root(&ws, None).ok();
        let mut r = ReviewScreen::new(Draft::new(CommandId::Enrich), &ctx);
        r.remote = Remote::Url(vec![clean_line("https://x.invalid/d.git", false)]);
        r.focus = Focus::Confirm;
        let typed = "p\u{202e}u\u{336}s";
        for c in typed.chars() {
            r.confirm.handle(&KeyEvent::new(
                KeyCode::Char(c),
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        assert_eq!(r.confirm.text(), typed);
        let mut app = App::new(ctx, Box::new(HomeScreen::new()));
        app.push(Box::new(r));
        let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        let y = (0..36u16)
            .find(|&y| {
                (0..120u16)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .contains("Type push to confirm")
            })
            .expect("input row");
        let row: String = (0..120u16).map(|x| buf[(x, y)].symbol()).collect();
        assert!(
            !row.contains('\u{202e}') && !row.contains('\u{336}'),
            "{row:?}"
        );
        let shown = clean_line(typed, false);
        let start = row.find("Type push to confirm   ").unwrap() + "Type push to confirm   ".len();
        assert!(
            row[start..].starts_with(shown.as_str()),
            "{row:?} / {shown:?}"
        );
        let label_x = row[..start].chars().count() as u16;
        let cur = term.get_cursor_position().unwrap();
        assert_eq!((cur.x, cur.y), (label_x + width(&shown) as u16, y));
    }

    // The enrich refusal names long paths: a path wider than the row
    // breaks after a '/', never inside a folder name.
    #[test]
    fn refusal_breaks_a_path_after_a_slash() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("w");
        std::fs::create_dir_all(ws.join("data")).unwrap();
        std::fs::write(
            ws.join("deepsec.config.ts"),
            "export default { projects: [] }",
        )
        .unwrap();
        let long = "-with-a-rather-long-folder-name-that-keeps-going";
        let data = format!("/srv/checkout{long}/repo{long}/.deepsec/data");
        let outer = format!("/srv/checkout{long}/repo{long}");
        let why = format!(
            "{data} is inside the git work tree {outer}, not the top of its own repository."
        );
        let tokens: Vec<&str> = why.split(' ').collect();
        for (w, h) in [(120u16, 36u16), (100, 30), (80, 24)] {
            let mut ctx = Ctx::for_tests();
            ctx.size = (w, h);
            // A workspace, so the remote is read in the background and the
            // value set below stays until that result arrives (never here).
            ctx.workspace = workspace::discover_with_data_root(&ws, None).ok();
            let mut r = ReviewScreen::new(Draft::new(CommandId::Enrich), &ctx);
            r.remote = Remote::Refused {
                why: why.clone(),
                button: "make the data folder its own git repository first".into(),
            };
            let mut app = App::new(ctx, Box::new(HomeScreen::new()));
            app.push(Box::new(r));
            let all = render(&mut app, w, h);
            assert!(all.contains("is inside the"), "{all}");
            for word in all.split(|c: char| c.is_whitespace() || c == '│' || c == '┃') {
                // Only the pieces of the refusal's own paths.
                if !word.contains('/')
                    || tokens.contains(&word)
                    || !tokens.iter().any(|t| t.contains(word))
                {
                    continue;
                }
                let tail_after_slash = tokens
                    .iter()
                    .any(|t| t.strip_suffix(word).is_some_and(|head| head.ends_with('/')));
                assert!(
                    word.ends_with('/') || tail_after_slash,
                    "{w}x{h}: path broken inside a name at {word:?}\n{all}"
                );
            }
        }
    }

    // --for review shows the printed command
    // without a workspace.
    #[test]
    fn script_review_needs_no_workspace() {
        let mut ctx = Ctx::for_tests();
        ctx.script = Some(crate::cli::Format::Deepsec);
        let mut d = Draft::new(CommandId::Export);
        d.values.insert("out".into(), "rel/out.json".into());
        let all = review(ctx, d);
        assert!(all.contains("deepsec export"), "{all}");
        assert!(all.contains("rel/out.json"), "{all}");
        assert!(!all.contains("needs a deepsec workspace"), "{all}");
    }

    // With a gateway copy of the chosen model in the catalog,
    // the paid review says deepsec sends the run through Vercel AI Gateway
    // and names the fix.
    #[test]
    fn paid_review_names_the_gateway_route() {
        let tmp = tempfile::TempDir::new().unwrap();
        let agent = tmp.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(
            agent.join("models.json"),
            r#"{"providers": {
                "alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [{"id": "a1"}, {"id": "a2"}]},
                "vercel-ai-gateway": {"baseUrl": "http://y.invalid", "api": "openai-completions", "models": [{"id": "alpha/a1"}]}}}"#,
        )
        .unwrap();
        let mk = || {
            let mut ctx = Ctx::for_tests();
            ctx.agent_dir = agent.clone();
            ctx.pi = crate::app::ctx::PiState::from_load(
                &agent,
                crate::config::load(&agent, &crate::config::Baseline::None),
            );
            ctx
        };
        let draft = |id: &str| {
            let mut d = Draft::new(CommandId::Process);
            d.model = Some(crate::app::draft::ModelChoice {
                provider: "alpha".into(),
                id: id.into(),
                name: None,
            });
            d
        };
        let all = review(mk(), draft("a1"));
        assert!(
            all.contains("through Vercel AI Gateway, which bills it"),
            "{all}"
        );
        assert!(all.contains("(--ai-provider) to alpha"), "{all}");
        // enabledModels that hide the gateway copy do not hide the route:
        // deepsec resolves in the whole catalog.
        std::fs::write(agent.join("settings.json"), r#"{"enabledModels": ["a2"]}"#).unwrap();
        let all = review(mk(), draft("a1"));
        assert!(
            all.contains("through Vercel AI Gateway, which bills it"),
            "{all}"
        );
        // A model of Vercel AI Gateway itself, and a base URL: the head names
        // who bills it.
        let mut g = draft("a1");
        g.model.as_mut().unwrap().provider = GATEWAY.into();
        g.model.as_mut().unwrap().id = "alpha/a1".into();
        let all = review(mk(), g);
        assert!(
            all.contains("costs money on your Vercel AI Gateway account"),
            "{all}"
        );
        let mut b = draft("a2");
        b.values.insert(
            "ai-base-url".into(),
            "https://proxy.example.invalid/v1".into(),
        );
        let all = review(mk(), b);
        assert!(
            all.contains("sends it to the Provider base URL you set"),
            "{all}"
        );
    }

    // A Provider for the key and URL other than the model's own
    // (typed or from a preset) is stated plainly: the run goes to the
    // model's provider, or to Vercel AI Gateway's copy, not to that provider.
    #[test]
    fn other_override_provider_names_who_receives_the_run() {
        let tmp = tempfile::TempDir::new().unwrap();
        let agent = tmp.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(
            agent.join("models.json"),
            r#"{"providers": {
                "alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [{"id": "a1"}, {"id": "a2"}]},
                "vercel-ai-gateway": {"baseUrl": "http://y.invalid", "api": "openai-completions", "models": [{"id": "alpha/a1"}]}}}"#,
        )
        .unwrap();
        let mk = || {
            let mut ctx = Ctx::for_tests();
            ctx.pi = crate::app::ctx::PiState::from_load(
                &agent,
                crate::config::load(&agent, &crate::config::Baseline::None),
            );
            ctx
        };
        for (id, to) in [("a2", "your alpha account"), ("a1", "Vercel AI Gateway")] {
            let mut d = Draft::new(CommandId::Process);
            d.model = Some(crate::app::draft::ModelChoice {
                provider: "alpha".into(),
                id: id.into(),
                name: None,
            });
            d.values.insert("ai-provider".into(), "beta".into());
            let all = review(mk(), d).replace('\n', " ");
            let all: String = all.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                all.contains(&format!(
                    "is beta, not alpha: the run goes to {to}, not to beta"
                )),
                "{all}"
            );
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    // A data folder inside another work tree is refused (git
    // add -A would stage the outer tree); the push URLs are
    // shown, not the fetch URL, without credentials.
    #[test]
    fn enrich_git_scope_and_push_urls() {
        if crate::gitfacts::testgit::git_or_skip("enrich_git_scope_and_push_urls").is_none() {
            return;
        }
        let tmp = tempfile::TempDir::new().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let outer = root.join("outer");
        let data = outer.join(".deepsec/data");
        std::fs::create_dir_all(&data).unwrap();
        git(&outer, &["init", "-q"]);
        git(
            &outer,
            &[
                "remote",
                "add",
                "origin",
                "https://fetch.example.invalid/o.git",
            ],
        );
        match read_remote(&data, &outer.join(".deepsec"), true).0 {
            Remote::Refused { why, button } => {
                assert!(why.contains("not the top of its own repository"), "{why}");
                assert!(button.contains("its own git repository"), "{button}");
            }
            other => panic!("{other:?}"),
        }
        git(&data, &["init", "-q"]);
        git(
            &data,
            &[
                "remote",
                "add",
                "origin",
                "https://fetch.example.invalid/d.git",
            ],
        );
        git(
            &data,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                "https://bob:t0k@push-a.example.invalid/d.git",
            ],
        );
        git(
            &data,
            &[
                "remote",
                "set-url",
                "--add",
                "--push",
                "origin",
                "https://push-b.example.invalid/d.git",
            ],
        );
        match read_remote(&data, &outer.join(".deepsec"), true).0 {
            Remote::Url(urls) => {
                let urls: Vec<&str> = urls.iter().map(|u| u.as_str()).collect();
                assert_eq!(
                    urls,
                    [
                        "https://push-a.example.invalid/d.git",
                        "https://push-b.example.invalid/d.git"
                    ]
                );
            }
            other => panic!("{other:?}"),
        }
        // Workspace data must not change what git does: a GIT_ variable in
        // the .env deepsec loads is refused.
        std::fs::write(outer.join(".deepsec/.env"), "GIT_DIR_SYNTHETIC_TEST=/x\n").unwrap();
        assert!(matches!(
            read_remote(&data, &outer.join(".deepsec"), true).0,
            Remote::Refused { .. }
        ));
    }

    // cli.mjs data-commit: DEEPSEC_DATA_BRANCH ?? "main", refused unless it
    // matches ^[A-Za-z0-9._/-]+$ (an empty value too).
    #[test]
    fn data_branch_follows_deepsec() {
        use std::ffi::OsStr;
        assert_eq!(data_branch(None, true), Ok("main".into()));
        assert_eq!(
            data_branch(Some(OsStr::new("data/v2")), true),
            Ok("data/v2".into())
        );
        assert!(data_branch(Some(OsStr::new("")), true).is_err());
        assert!(data_branch(Some(OsStr::new("a b")), true).is_err());
        assert!(
            data_branch(Some(OsStr::new("x\u{1b}[2J")), true)
                .unwrap_err()
                .contains("deepsec refuses")
        );
    }

    // The route follows resolvePiModel (cli.mjs 70261-70289).
    #[test]
    fn pi_route_follows_deepsec() {
        let mut v = deepsec::Values::new();
        let twin = RouteFacts {
            twin: Some(true),
            ..Default::default()
        };
        let plain = RouteFacts {
            twin: Some(false),
            ..Default::default()
        };
        let active = RouteFacts {
            twin: Some(false),
            gateway_env: Some("AI_GATEWAY_API_KEY is set".into()),
            config_route: None,
        };
        // A gateway twin wins whatever the environment.
        assert_eq!(pi_route("zai", &v, &twin), Route::Gateway);
        assert_eq!(pi_route("zai", &v, &plain), Route::Direct);
        assert!(matches!(pi_route("zai", &v, &active), Route::Unknown(_)));
        assert!(matches!(
            pi_route("zai", &v, &RouteFacts::default()),
            Route::Unknown(_)
        ));
        assert_eq!(pi_route(GATEWAY, &v, &plain), Route::Direct);
        // --ai-provider naming the model's provider pins the direct model.
        v.insert("ai-provider".into(), "zai".into());
        assert_eq!(pi_route("zai", &v, &twin), Route::Direct);
        assert_eq!(pi_route("zai", &v, &active), Route::Direct);
        // Another provider does not.
        v.insert("ai-provider".into(), "other".into());
        assert_eq!(pi_route("zai", &v, &twin), Route::Gateway);
        assert_eq!(pi_route("zai", &v, &active), Route::Direct);
        // --ai-base-url without --ai-provider targets the model's provider.
        let mut b = deepsec::Values::new();
        b.insert("ai-base-url".into(), "https://x.invalid".into());
        assert_eq!(pi_route("zai", &b, &twin), Route::Direct);
        let cfg = RouteFacts {
            config_route: Some("~/ws/deepsec.config.ts".into()),
            ..twin
        };
        assert!(matches!(
            pi_route("zai", &deepsec::Values::new(), &cfg),
            Route::Unknown(_)
        ));
    }

    #[test]
    fn env_and_config_scans() {
        use crate::app::launch::sets_ai_route;
        assert_eq!(
            env_file_keys("# c\nexport A_B=1\n  C.d : x\nnot a line\nE=\n"),
            ["A_B", "C.d", "E"]
        );
        assert!(sets_ai_route(
            "export default { ai: { mode: \"gateway\" } }"
        ));
        assert!(sets_ai_route("{ \"ai\": {} }"));
        // Only an exported config is shown free of a route.
        assert!(!sets_ai_route(
            "export default { projects: [], openai: 1, aim: 2, said: 3 }"
        ));
        assert!(sets_ai_route("{ openai: 1, aim: 2, said: 3 }"));
    }

    // A workspace config that cannot be shown free of an ai
    // route (the reviewer's multiline, shorthand and spread examples) gets
    // no provider pin, and the paid block says the route is decided by that
    // config, naming the file.
    #[test]
    fn config_route_blocks_the_pin_and_is_named() {
        for config in [
            "export default { projects: [{ id: \"web\", root: \"..\" }], ai\n: { mode: 'custom', provider: 'elsewhere', baseUrl: 'https://other.invalid', apiKeyEnv: 'FAKE_KEY' } }",
            "const ai = { mode: 'gateway' };\nexport default { projects: [], ai }",
            "import base from './base';\nexport default { ...base, projects: [] }",
        ] {
            let tmp = tempfile::TempDir::new().unwrap();
            let root = std::fs::canonicalize(tmp.path()).unwrap();
            let ws = root.join("w");
            std::fs::create_dir_all(ws.join("data")).unwrap();
            std::fs::write(ws.join("deepsec.config.ts"), config).unwrap();
            let mut ctx = Ctx::for_tests();
            ctx.start_dir = ws.clone();
            ctx.workspace = workspace::discover_with_data_root(&ws, None).ok();
            assert!(ctx.workspace.is_some());
            let mut d = Draft::new(CommandId::Process);
            d.model = Some(crate::app::draft::ModelChoice {
                provider: "alpha".into(),
                id: "a1".into(),
                name: None,
            });
            d.sync_provider_pin(launch::config_sets_ai_route(&ctx));
            assert_eq!(d.values.get("ai-provider"), None, "{config}");
            let all = review(ctx, d).replace('\n', " ");
            assert!(all.contains("decided by deepsec"), "{all}");
            assert!(all.contains("ai setting"), "{all}");
            assert!(all.contains("deepsec.config.ts"), "{all}");
        }
    }

    // DESIGN.md §7: the remote URL is shown without credentials.
    #[test]
    fn remote_url_loses_credentials() {
        assert_eq!(
            strip_credentials("https://bob:tok3n@git.example.com/a/b.git"),
            "https://git.example.com/a/b.git"
        );
        assert_eq!(
            strip_credentials("git@git.example.com:shop/data.git"),
            "git@git.example.com:shop/data.git"
        );
        assert_eq!(
            strip_credentials("https://git.example.com/a@b"),
            "https://git.example.com/a@b"
        );
    }
}
