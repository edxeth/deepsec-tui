//! Reading the facts again by themselves while a guidance screen (Home,
//! the hints list, the recipes screen) is on top: a cheap look for a
//! change on a timer and when the terminal regains focus, a full
//! gathering only on a change.
//!
//! # The cheap look ([Stamp], [changed])
//!
//! No record is parsed and no git command runs. It compares:
//! - the metadata (inode, size, modification and change time) of every
//!   entry below the project's data folder (`data/<project>/`: file
//!   records, run records, setup state, project.json; deepsec writes file
//!   and run records in place, so folder times alone would miss them), the
//!   workspace config file, the setup lock and the trust store's folder;
//! - whether each process the facts depended on still lives (the pids of
//!   the run records that say `running` or `error`, and of the setup
//!   lock): a run that dies or starts writes no file on its own;
//! - for a code folder, the git reader's own consistency stamp
//!   ([crate::gitfacts::Stamp]: the repository's identity, HEAD, the index,
//!   packed-refs and the branch ref), and the metadata of the files the
//!   last reading listed.
//!
//! An edit to a file git did not list (a clean file, a new file) shows
//! only through git itself, so a project with git hints on is read in
//! full at least every [GIT_EVERY]. A run recorded on another machine
//! turns "old" (an hour after its newest lock) without any change here;
//! that shows at the next change or when a screen is entered.
//!
//! # Cost (measured)
//!
//! The look stats every entry of the data folder, off the interface
//! thread: with 5000 file records in 100 folders it took about 9 ms
//! (release build; 14 ms debug), once every [CHECK_EVERY], so under 0.5%
//! of one core while a guidance screen is on top. A full gathering of the
//! same workspace (every record parsed, git hints off) took about 117 ms.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

use super::*;

/// How often a guidance screen looks for a change while it is on top.
pub const CHECK_EVERY: Duration = Duration::from_secs(2);

/// A project with git hints on is read in full at least this often: an
/// edit to a file git did not list shows only through git.
pub const GIT_EVERY: Duration = Duration::from_secs(15);

/// What the facts were read from, taken without parsing a record or
/// running git (module docs).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    /// The workspace part: every entry below the project's data folder,
    /// the config file, the setup lock, the trust store's folder.
    disk: u64,
    /// The repository at the code folder, when there is one.
    git: Option<gitfacts::Stamp>,
    /// The files the git reading listed, relative to the code folder.
    listed: u64,
    /// The processes the facts depended on, and whether each lived.
    lives: Vec<(u64, bool)>,
}

impl Stamp {
    /// The disk and git parts now, taken before a gathering reads.
    pub(super) fn before(req: &Request) -> Stamp {
        Stamp {
            disk: disk_part(req),
            git: req.root.as_deref().map(gitfacts::Stamp::now),
            listed: 0,
            lives: Vec::new(),
        }
    }

    pub(super) fn set_lives(&mut self, lives: Vec<(u64, bool)>) {
        self.lives = lives;
    }

    pub(super) fn set_listed(&mut self, root: &Path, files: &FileSets) {
        self.listed = listed_part(root, files);
    }
}

/// Whether the facts may have changed since `g` was gathered: the cheap
/// look of the module docs. Blocking (stats files): call it from a job.
pub fn changed(req: &Request, g: &Guidance) -> bool {
    let old = &g.stamp;
    if disk_part(req) != old.disk {
        return true;
    }
    if req.root.as_deref().map(gitfacts::Stamp::now) != old.git {
        return true;
    }
    if let Some(root) = &req.root
        && listed_part(root, &g.files) != old.listed
    {
        return true;
    }
    old.lives.iter().any(|&(pid, alive)| lives(pid) != alive)
}

/// Whether the deepsec process with this pid lives on this machine.
pub(super) fn lives(pid: u64) -> bool {
    run_life(Some(pid), None) == RunLife::Alive
}

/// The processes the facts of these runs depend on: the local records
/// that say `running` or `error` (a live process outranks its record,
/// [crate::advice::run_facts]) and the setup lock's pid, each with whether it lives now.
pub(super) fn lives_of(runs: &[RunRecord], setup_pid: Option<u64>) -> Vec<(u64, bool)> {
    let mut out: Vec<(u64, bool)> = runs
        .iter()
        .filter(|r| {
            matches!(
                r.phase,
                Some(workspace::RunPhase::Running | workspace::RunPhase::Error)
            ) && !matches!(
                run_life(r.pid, r.hostname.as_deref()),
                RunLife::Elsewhere(_)
            )
        })
        .filter_map(|r| r.pid)
        .chain(setup_pid)
        .map(|pid| (pid, lives(pid)))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn meta_hash(h: &mut impl Hasher, m: &std::fs::Metadata) {
    (
        m.ino(),
        m.mode(),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
        .hash(h);
}

/// One number for a set of (name, metadata) entries, in any order: the
/// sum of each entry's hash and the count.
#[derive(Default)]
struct Sum {
    sum: u64,
    n: u64,
}

impl Sum {
    fn add(&mut self, name: &[u8], m: Option<&std::fs::Metadata>) {
        let mut h = DefaultHasher::new();
        name.hash(&mut h);
        match m {
            Some(m) => meta_hash(&mut h, m),
            None => 0u8.hash(&mut h),
        }
        self.sum = self.sum.wrapping_add(h.finish());
        self.n += 1;
    }

    fn add_path(&mut self, p: &Path) {
        self.add(
            p.as_os_str().as_encoded_bytes(),
            std::fs::symlink_metadata(p).ok().as_ref(),
        );
    }

    fn value(&self) -> u64 {
        self.sum ^ self.n.rotate_left(32)
    }
}

/// Every entry below `dir` (not following links).
fn walk(dir: &Path, sum: &mut Sum) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        sum.add(dir.as_os_str().as_encoded_bytes(), None);
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let m = e.metadata().ok();
        sum.add(p.as_os_str().as_encoded_bytes(), m.as_ref());
        if m.is_some_and(|m| m.is_dir()) {
            walk(&p, sum);
        }
    }
}

fn disk_part(req: &Request) -> u64 {
    let mut sum = Sum::default();
    if let Some(ws) = &req.workspace {
        if let Some(c) = &ws.config_file {
            sum.add_path(c);
        }
        sum.add_path(&ws.dir.join(workspace::SETUP_LOCK_FILE));
        if let Some(Ok(data)) = req.project.as_deref().map(|id| ws.project_data_dir(id)) {
            sum.add_path(&data);
            walk(&data, &mut sum);
        }
    }
    if let Ok(dir) = &req.trust_dir
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for e in entries.flatten() {
            sum.add(
                e.path().as_os_str().as_encoded_bytes(),
                e.metadata().ok().as_ref(),
            );
        }
    }
    sum.value()
}

fn listed_part(root: &Path, files: &FileSets) -> u64 {
    let mut sum = Sum::default();
    for s in [
        &files.uncommitted,
        &files.staged,
        &files.unpushed,
        &files.branch,
    ]
    .into_iter()
    .flatten()
    {
        for p in &s.files {
            sum.add_path(&root.join(p));
        }
    }
    sum.value()
}

/// Message of the cheap look: whether to gather.
pub struct Looked(pub bool);

/// Message of a quiet gathering: its last update, or none when it was
/// superseded.
pub struct Gathered(pub Option<Update>);

/// The refresh of one guidance screen: when to look, and that only one
/// look or quiet gathering runs at a time.
#[derive(Debug, Default)]
pub struct Watch {
    /// When the last look started (or the screen was entered).
    last_look: Option<Instant>,
    /// When the facts were last read in full.
    last_full: Option<Instant>,
    /// A look or a quiet gathering of this watch is going.
    busy: bool,
    /// The last tick or focus report: only the top screen gets them, so an
    /// old one means another screen (a run view) is on top.
    last_tick: Option<Instant>,
}

impl Watch {
    /// The screen took a full reading now (entered, resumed, a change of
    /// project): the next look is due one interval later.
    pub fn read_now(&mut self) {
        let now = Instant::now();
        self.last_look = Some(now);
        self.last_full = Some(now);
    }

    /// On a tick: the cheap look when it is due (every [CHECK_EVERY]),
    /// or a full quiet gathering when git hints are on and the last full
    /// reading is [GIT_EVERY] old. `req` makes the request (no generation
    /// change for a look). None while one is going.
    pub fn tick(
        &mut self,
        g: Option<&Guidance>,
        req: impl FnOnce(bool) -> Request,
    ) -> Option<Action> {
        let now = Instant::now();
        self.last_tick = Some(now);
        if self.busy
            || self
                .last_look
                .is_some_and(|t| now.duration_since(t) < CHECK_EVERY)
        {
            return None;
        }
        self.look(g, now, req)
    }

    /// The terminal regained focus: look now (unless one is going).
    pub fn focus(
        &mut self,
        g: Option<&Guidance>,
        req: impl FnOnce(bool) -> Request,
    ) -> Option<Action> {
        let now = Instant::now();
        self.last_tick = Some(now);
        if self.busy {
            return None;
        }
        self.look(g, now, req)
    }

    fn look(
        &mut self,
        g: Option<&Guidance>,
        now: Instant,
        req: impl FnOnce(bool) -> Request,
    ) -> Option<Action> {
        self.last_look = Some(now);
        let git_due = g.is_some_and(|g| matches!(g.git, GitHints::Read | GitHints::Loading))
            && self
                .last_full
                .is_none_or(|t| now.duration_since(t) >= GIT_EVERY);
        // Nothing shown yet: the screen's own first gathering is going.
        let g = g?;
        self.busy = true;
        if git_due {
            self.last_full = Some(now);
            return Some(quiet_job(req(true)));
        }
        let (req, g) = (req(false), g.clone());
        Some(Action::spawn(move |r| {
            r.send(Looked(changed(&req, &g)));
        }))
    }

    /// The look's answer: whether the screen gathers now (then it calls
    /// [Watch::gather_with] with a new request). Not when the screen is no
    /// longer on top (no tick for a second): it gathers when it is on top
    /// again (on_resume).
    pub fn looked(&mut self, l: &Looked) -> bool {
        let on_top = self
            .last_tick
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1));
        let gather = l.0 && on_top;
        if !gather {
            self.busy = false;
        }
        gather
    }

    /// The quiet gathering for a request (after a look that saw a change).
    pub fn gather_with(&mut self, req: Request) -> Action {
        self.busy = true;
        self.last_full = Some(Instant::now());
        quiet_job(req)
    }

    /// A quiet gathering ended; its update (if any) is the screen's to take.
    pub fn gathered(&mut self, g: Gathered) -> Option<Update> {
        self.busy = false;
        g.0
    }

    /// Whether a look or a quiet gathering is going (tests).
    pub fn busy(&self) -> bool {
        self.busy
    }
}

/// A gathering that sends only its last update ([Gathered]): the screen
/// keeps its old lines until the new ones are ready (no "reading git"
/// line in between).
pub fn quiet_job(req: Request) -> Action {
    Action::spawn(move |r| {
        let mut last = None;
        gather(&req, |u| {
            last = Some(u);
            true
        });
        r.send(Gathered(last));
    })
}
