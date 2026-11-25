//! The request a guidance job answers, its update, and the request
//! counter a screen keeps ([Gather]).

use super::*;

/// One result of [gather]; `generation` is the request's generation.
#[derive(Clone, Debug)]
pub struct Update {
    pub generation: u64,
    pub guidance: Guidance,
}

/// Everything the job needs, taken from the context on the interface
/// thread.
#[derive(Clone, Debug)]
pub struct Request {
    pub generation: u64,
    pub deepsec_found: bool,
    pub workspace: Option<Workspace>,
    pub project: Option<String>,
    pub root: Option<PathBuf>,
    /// The tool's config folder (the trust store's folder), or why there is
    /// none.
    pub trust_dir: Result<PathBuf, String>,
    pub path_env: Option<OsString>,
    /// The variables git's environment is built from (HOME,
    /// XDG_CONFIG_HOME); None: this process's own. Tests set it.
    pub git_env: Option<Vec<(OsString, OsString)>>,
    /// The newest generation the screen asked for. When it is set and no
    /// longer this request's generation, the job is superseded and stops
    /// between records. `None`: never superseded.
    pub latest: Option<Arc<AtomicU64>>,
}

impl Request {
    /// A request for the current project of ctx.
    pub fn new(ctx: &Ctx, generation: u64) -> Request {
        // The folder deepsec reads (list_root), else the one the project
        // summary names (trust and the git facts then say why not).
        let root = match (&ctx.workspace, &ctx.project) {
            (Some(ws), Some(id)) => request_root(
                ws,
                id,
                ctx.project_summary().and_then(|p| p.root_path.clone()),
            ),
            _ => ctx.project_summary().and_then(|p| p.root_path.clone()),
        };
        Request::for_project(ctx, generation, ctx.project.clone(), root)
    }

    /// A request for a given project and code folder (a project chosen
    /// before ctx knows it).
    pub fn for_project(
        ctx: &Ctx,
        generation: u64,
        project: Option<String>,
        root: Option<PathBuf>,
    ) -> Request {
        Request {
            generation,
            deepsec_found: ctx.program_found(),
            workspace: ctx.workspace.clone(),
            project: None,
            root: None,
            trust_dir: trust_dir(ctx),
            path_env: ctx.path_env.clone(),
            git_env: None,
            latest: None,
        }
        .with_project(project, root)
    }

    /// The same request, superseded once `latest` holds another generation.
    pub fn with_latest(mut self, latest: Arc<AtomicU64>) -> Request {
        self.latest = Some(latest);
        self
    }

    /// Whether this request is still the newest one.
    pub(super) fn current(&self) -> bool {
        self.latest
            .as_ref()
            .is_none_or(|l| l.load(Ordering::SeqCst) == self.generation)
    }

    /// The same request for another project; a relative code folder is
    /// taken against the workspace folder.
    pub fn with_project(mut self, project: Option<String>, root: Option<PathBuf>) -> Request {
        self.root = root.map(|r| match (&self.workspace, r.is_absolute()) {
            (Some(ws), false) => ws.dir.join(r),
            _ => r,
        });
        self.project = project;
        self
    }
}

/// The request counter of a screen that gathers guidance: each request has
/// a newer generation, the newest is shared with the jobs so that a
/// superseded gathering stops early ([Request::with_latest]), and an
/// update of an older request is not taken.
#[derive(Debug, Default)]
pub struct Gather {
    generation: u64,
    latest: Arc<AtomicU64>,
}

impl Gather {
    /// A request for the current project of ctx; earlier ones are
    /// superseded.
    pub fn next(&mut self, ctx: &Ctx) -> Request {
        self.bump();
        Request::new(ctx, self.generation).with_latest(self.latest.clone())
    }

    /// A request for a given project and code folder ([Request::for_project]).
    pub fn next_for(
        &mut self,
        ctx: &Ctx,
        project: Option<String>,
        root: Option<PathBuf>,
    ) -> Request {
        self.bump();
        Request::for_project(ctx, self.generation, project, root).with_latest(self.latest.clone())
    }

    fn bump(&mut self) {
        self.generation += 1;
        self.latest.store(self.generation, Ordering::SeqCst);
    }

    /// Stop every gathering asked so far (its git reading is cancelled:
    /// [crate::gitfacts::Cancel]) without asking a new one; their updates
    /// are no longer taken.
    pub fn supersede(&mut self) {
        self.bump();
    }

    /// The generation of the newest request.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether an update answers the newest request.
    pub fn takes(&self, u: &Update) -> bool {
        u.generation == self.generation
    }
}

/// The screen that asked is gone: every gathering it asked for stops (no
/// generation equals u64::MAX).
impl Drop for Gather {
    fn drop(&mut self) {
        self.latest.store(u64::MAX, Ordering::SeqCst);
    }
}
