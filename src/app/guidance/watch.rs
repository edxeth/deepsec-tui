//! Reading the facts again by themselves while a guidance screen (Home,
//! the hints list, the recipes screen) is on top: a cheap look for a
//! change on a timer and when the terminal regains focus, a full
//! gathering only on a change or after a long interval.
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
//!   last reading listed;
//! - the **work tree stamp**: the metadata of every tracked file the last
//!   full reading listed (from `git ls-files`) and of
//!   every folder that holds one, up to the code folder, read without git.
//!   An edit to a tracked file (in place or by rename), and a file created,
//!   removed or renamed in such a folder, show at the next look: within
//!   [CHECK_EVERY] plus one gathering.
//!
//! A file stamped while a reading ran (its time newer than the start of
//! the gathering) makes the next look gather once more, so an edit made
//! during a reading is not lost.
//!
//! # When git is read in full
//!
//! - When the look sees a change.
//! - After [GIT_EVERY] (two minutes) without one, for what no stamp sees:
//!   an edit that keeps a file's size and times, a new file in a folder
//!   that holds no tracked file (a new untracked folder deeper down), a
//!   change to git's configuration or ignore files.
//! - **Above the cap**: a code folder with more than
//!   [crate::gitfacts::TRACKED_CAP] tracked files (20,000), or one whose
//!   index git could not list (a split index, an error), has no work tree
//!   stamp; git is then read in full every [GIT_EVERY_UNSTAMPED] (one
//!   minute), so an edit to a clean file there shows within a minute.
//!
//! # Idle
//!
//! After [IDLE_AFTER] (five minutes) without a key or a focus report, the
//! look runs every [IDLE_CHECK_EVERY] (30 s) and no timed full reading
//! runs (a change the look sees still gathers). The next key
//! ([Watch::key]) or focus report looks at once and the normal pace
//! resumes. A terminal that does not report focus counts keys only.
//!
//! A run recorded on another machine turns "old" (an hour after its newest
//! lock) without any change here; that shows at the next change or when a
//! screen is entered.
//!
//! # Cost (measured, release build, tmpfs, warm cache)
//!
//! The look runs off the interface thread. Its data-folder part stats
//! every entry of the data folder: about 9 ms with 5,000 file records in
//! 100 folders. The work tree stamp adds one lstat per tracked file and
//! folder: about 9 ms for 5,000 tracked files and 34 ms for 20,000
//! (`watch_cost`, an ignored test). A full reading of a 20,000-file
//! repository took about 150 ms (`gitfacts` `timing_on_a_large_repository`).
//!
//! Per hour with git hints on and the screen in use: 1,800 looks (stamp
//! part about 16 CPU seconds at 5,000 tracked files, 61 at 20,000: 0.5%
//! and 1.7% of one core) and 30 full readings (one per [GIT_EVERY], about
//! 20 git processes each: about 600 git processes, against 4,800 with the
//! earlier fixed 15-second reading). Idle (after [IDLE_AFTER]): 120 looks
//! an hour (about 1 and 4 CPU seconds) and no git process. Above the cap:
//! no stamp, 60 full readings an hour in use (about 1,200 git processes),
//! none when idle.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

use super::*;

/// How often a guidance screen looks for a change while it is on top.
pub const CHECK_EVERY: Duration = Duration::from_secs(2);

/// A project with git hints on and a work tree stamp is read in full at
/// least this often (module docs: what no stamp sees).
pub const GIT_EVERY: Duration = Duration::from_secs(120);

/// A project with git hints on and no work tree stamp (above the cap) is
/// read in full this often.
pub const GIT_EVERY_UNSTAMPED: Duration = Duration::from_secs(60);

/// No key and no focus report for this long: the screen is idle.
pub const IDLE_AFTER: Duration = Duration::from_secs(300);

/// How often an idle screen looks.
pub const IDLE_CHECK_EVERY: Duration = Duration::from_secs(30);

/// A file whose modification time is at most this much before the start
/// of a gathering may have changed while git read it (file systems with
/// coarse times); it makes the next look gather again.
const DURING_READ: Duration = Duration::from_secs(2);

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
    /// The work tree stamp: every tracked file and the folders that hold
    /// them (module docs); None without a list of tracked files.
    tracked: Option<u64>,
    /// The tracked files it was taken over (relative to the code folder).
    tracked_files: Option<Arc<Vec<PathBuf>>>,
    /// A stamped file changed while the facts were read: the next look
    /// gathers again.
    recheck: bool,
    /// When the gathering started.
    taken: Option<std::time::SystemTime>,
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
            tracked: None,
            tracked_files: None,
            recheck: false,
            taken: Some(std::time::SystemTime::now()),
            lives: Vec::new(),
        }
    }

    pub(super) fn set_lives(&mut self, lives: Vec<(u64, bool)>) {
        self.lives = lives;
    }

    /// The listed files and the work tree stamp, taken after the reading.
    pub(super) fn set_listed(
        &mut self,
        root: &Path,
        files: &FileSets,
        tracked: Option<Arc<Vec<PathBuf>>>,
    ) {
        let mut newest = None;
        self.listed = listed_part(root, files, &mut newest);
        self.tracked = tracked
            .as_deref()
            .map(|t| tracked_part(root, t, &mut newest));
        self.tracked_files = tracked;
        let now = std::time::SystemTime::now();
        self.recheck = match (newest, self.taken) {
            // A time in the future (another clock) is not taken as a
            // change during the reading, so it cannot gather forever.
            (Some(t), Some(start)) => t <= now && t + DURING_READ >= start,
            _ => false,
        };
    }
}

/// Whether the facts may have changed since `g` was gathered: the cheap
/// look of the module docs. Blocking (stats files): call it from a job.
pub fn changed(req: &Request, g: &Guidance) -> bool {
    let old = &g.stamp;
    if old.recheck || disk_part(req) != old.disk {
        return true;
    }
    if req.root.as_deref().map(gitfacts::Stamp::now) != old.git {
        return true;
    }
    if let Some(root) = &req.root {
        let mut newest = None;
        if listed_part(root, &g.files, &mut newest) != old.listed {
            return true;
        }
        let tracked = old
            .tracked_files
            .as_deref()
            .map(|t| tracked_part(root, t, &mut newest));
        if tracked != old.tracked {
            return true;
        }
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
            workspace::RunPhase::life_if_open(r.phase.as_ref(), || {
                run_life(r.pid, r.hostname.as_deref())
            })
            .is_some_and(|l| !matches!(l, RunLife::Elsewhere(_)))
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

    /// [Sum::add_path], keeping the newest modification time seen.
    fn add_noting(&mut self, p: &Path, newest: &mut Option<std::time::SystemTime>) {
        let m = std::fs::symlink_metadata(p).ok();
        if let Some(t) = m.as_ref().and_then(|m| m.modified().ok()) {
            *newest = Some(newest.map_or(t, |n| n.max(t)));
        }
        self.add(p.as_os_str().as_encoded_bytes(), m.as_ref());
    }

    fn value(&self) -> u64 {
        self.sum ^ self.n.rotate_left(32)
    }
}

/// The most entries one look stats below the data folder; the rest is
/// not looked at (a change there shows at the next full gathering).
const WALK_MAX: u64 = 200_000;

/// Every entry below `dir` (not following links, `dir` itself included:
/// a data folder that is a link is stamped as the link and not entered),
/// at most [WALK_MAX] in all.
fn walk(dir: &Path, sum: &mut Sum) {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => {}
        _ => return,
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        sum.add(dir.as_os_str().as_encoded_bytes(), None);
        return;
    };
    for e in entries.flatten() {
        if sum.n >= WALK_MAX {
            return;
        }
        let p = e.path();
        // DirEntry::metadata does not follow a link.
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

fn listed_part(root: &Path, files: &FileSets, newest: &mut Option<std::time::SystemTime>) -> u64 {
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
            sum.add_noting(&root.join(p), newest);
        }
    }
    sum.value()
}

/// The work tree stamp (module docs): every tracked file, and every folder
/// from the code folder down to each one. lstat only, no git.
fn tracked_part(
    root: &Path,
    tracked: &[PathBuf],
    newest: &mut Option<std::time::SystemTime>,
) -> u64 {
    // The list is the same between two stamps, so one hasher in list
    // order suffices (no per-name hash); one path buffer is reused.
    let mut h = DefaultHasher::new();
    use std::os::unix::ffi::OsStrExt;
    let base = root.as_os_str().as_bytes().len();
    let mut buf = root.as_os_str().as_bytes().to_vec();
    let mut stat = |p: &Path, h: &mut DefaultHasher| {
        buf.truncate(base);
        if !p.as_os_str().is_empty() {
            buf.push(b'/');
            buf.extend_from_slice(p.as_os_str().as_bytes());
        }
        match std::fs::symlink_metadata(std::ffi::OsStr::from_bytes(&buf)) {
            Ok(m) => {
                if let Ok(t) = m.modified() {
                    *newest = Some(newest.map_or(t, |n| n.max(t)));
                }
                meta_hash(h, &m);
            }
            Err(_) => 0u8.hash(h),
        }
    };
    let mut dirs: Vec<&Path> = vec![Path::new("")];
    let mut seen: HashSet<&Path> = HashSet::new();
    for p in tracked {
        stat(p, &mut h);
        let mut d = p.parent();
        while let Some(dir) = d {
            if !seen.insert(dir) {
                break;
            }
            dirs.push(dir);
            d = dir.parent();
        }
    }
    for d in dirs {
        stat(d, &mut h);
    }
    h.finish()
}

/// What [Watch::due] finds due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Due {
    Nothing,
    Look,
    Full,
}

/// What asks a screen's refresh to look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Tick,
    Focus,
    Key,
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
    /// The last key, focus report or entry of the screen (idle: module
    /// docs).
    last_input: Option<Instant>,
}

impl Watch {
    /// The screen took a full reading now (entered, resumed, a change of
    /// project): the next look is due one interval later.
    pub fn read_now(&mut self) {
        self.read_at(Instant::now());
    }

    fn read_at(&mut self, now: Instant) {
        self.last_look = Some(now);
        self.last_full = Some(now);
        self.last_input = Some(now);
    }

    /// Whether no key or focus report came for [IDLE_AFTER].
    fn idle(&mut self, now: Instant) -> bool {
        let t = *self.last_input.get_or_insert(now);
        now.saturating_duration_since(t) >= IDLE_AFTER
    }

    /// What is due now for this cause (module docs):
    /// - a tick looks every [CHECK_EVERY] ([IDLE_CHECK_EVERY] when idle);
    /// - a focus report looks at once;
    /// - a key looks at once only after an idle spell (the catch-up);
    /// - a look becomes a full reading when git hints are on, the screen
    ///   is not idle and the last full reading is [GIT_EVERY] old
    ///   ([GIT_EVERY_UNSTAMPED] without a work tree stamp).
    ///
    /// Nothing while a look or a quiet gathering is going, and nothing
    /// before the screen's first guidance arrived.
    fn due(&mut self, how: Cause, g: Option<&Guidance>, now: Instant) -> Due {
        let was_idle = self.idle(now);
        match how {
            Cause::Tick => self.last_tick = Some(now),
            Cause::Focus => {
                self.last_tick = Some(now);
                self.last_input = Some(now);
            }
            Cause::Key => {
                self.last_input = Some(now);
                if !was_idle {
                    return Due::Nothing;
                }
                self.last_tick = Some(now);
            }
        }
        if self.busy {
            return Due::Nothing;
        }
        if how == Cause::Tick {
            let every = if was_idle {
                IDLE_CHECK_EVERY
            } else {
                CHECK_EVERY
            };
            if self
                .last_look
                .is_some_and(|t| now.saturating_duration_since(t) < every)
            {
                return Due::Nothing;
            }
        }
        self.last_look = Some(now);
        // Nothing shown yet: the screen's own first gathering is going.
        let Some(g) = g else {
            return Due::Nothing;
        };
        let every = match g.stamp.tracked {
            Some(_) => GIT_EVERY,
            None => GIT_EVERY_UNSTAMPED,
        };
        let full = !self.idle(now)
            && matches!(g.git, GitHints::Read | GitHints::Loading)
            && self
                .last_full
                .is_none_or(|t| now.saturating_duration_since(t) >= every);
        if full { Due::Full } else { Due::Look }
    }

    /// The refresh's answer to a tick, a focus report or a key: the cheap
    /// look or a full quiet gathering when one is due ([Watch::due]), as a
    /// job. `req` makes the request (true: a full gathering, a new
    /// generation; false: a look, no generation change).
    pub fn on(
        &mut self,
        how: Cause,
        g: Option<&Guidance>,
        req: impl FnOnce(bool) -> Request,
    ) -> Option<Action> {
        let now = Instant::now();
        match self.due(how, g, now) {
            Due::Nothing => None,
            Due::Full => {
                self.busy = true;
                self.last_full = Some(now);
                Some(quiet_job(req(true)))
            }
            Due::Look => {
                self.busy = true;
                let (req, g) = (req(false), g?.clone());
                Some(Action::spawn(move |r| {
                    r.send(Looked(changed(&req, &g)));
                }))
            }
        }
    }

    /// [Watch::on] for a tick.
    pub fn tick(
        &mut self,
        g: Option<&Guidance>,
        req: impl FnOnce(bool) -> Request,
    ) -> Option<Action> {
        self.on(Cause::Tick, g, req)
    }

    /// [Watch::on] for a focus report.
    pub fn focus(
        &mut self,
        g: Option<&Guidance>,
        req: impl FnOnce(bool) -> Request,
    ) -> Option<Action> {
        self.on(Cause::Focus, g, req)
    }

    /// [Watch::on] for a key.
    pub fn key(
        &mut self,
        g: Option<&Guidance>,
        req: impl FnOnce(bool) -> Request,
    ) -> Option<Action> {
        self.on(Cause::Key, g, req)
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

    /// The watch as after an idle spell: the last key, look and full
    /// reading one [IDLE_AFTER] and one [CHECK_EVERY] ago (tests of the
    /// screens).
    #[cfg(test)]
    pub fn idle_for_tests(&mut self) {
        let past = Instant::now()
            .checked_sub(IDLE_AFTER + CHECK_EVERY)
            .expect("the monotonic clock has run longer than IDLE_AFTER");
        self.read_at(past);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(tracked: Option<u64>) -> Guidance {
        Guidance {
            advice: Advice {
                next: None,
                reminders: Vec::new(),
            },
            files: FileSets::default(),
            at: std::time::SystemTime::now(),
            project: None,
            root: None,
            repo: None,
            git: GitHints::Read,
            stamp: Stamp {
                tracked,
                ..Stamp::default()
            },
        }
    }

    /// [Watch::due], with the full reading's time kept as [Watch::on] does.
    fn due(w: &mut Watch, how: Cause, g: &Guidance, at: Instant) -> Due {
        let d = w.due(how, Some(g), at);
        if d == Due::Full {
            w.last_full = Some(at);
        }
        d
    }

    // Requirement: with a work tree stamp git is read
    // in full only on a change or after GIT_EVERY; without one (above the
    // cap) after GIT_EVERY_UNSTAMPED; the look runs every CHECK_EVERY.
    #[test]
    fn full_readings_follow_the_stamp_not_a_fixed_15_seconds() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let stamped = shown(Some(1));
        let mut w = Watch::default();
        w.read_at(t0);
        assert_eq!(due(&mut w, Cause::Tick, &stamped, s(1)), Due::Nothing);
        assert_eq!(due(&mut w, Cause::Tick, &stamped, s(2)), Due::Look);
        for n in (16..120).step_by(2) {
            // A key now and then: the screen is in use.
            let _ = due(&mut w, Cause::Key, &stamped, s(n));
            assert_eq!(due(&mut w, Cause::Tick, &stamped, s(n)), Due::Look, "{n}");
        }
        assert_eq!(due(&mut w, Cause::Tick, &stamped, s(120)), Due::Full);
        let unstamped = shown(None);
        let mut w = Watch::default();
        w.read_at(t0);
        assert_eq!(due(&mut w, Cause::Tick, &unstamped, s(30)), Due::Look);
        assert_eq!(due(&mut w, Cause::Tick, &unstamped, s(60)), Due::Full);
    }

    // Requirement: without a key or focus for
    // IDLE_AFTER the look slows to IDLE_CHECK_EVERY and no timed full
    // reading runs; the next key catches up at once, a key while in use
    // starts nothing.
    #[test]
    fn an_idle_screen_slows_down_and_a_key_catches_up() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let g = shown(None);
        let mut w = Watch::default();
        w.read_at(t0);
        assert_eq!(due(&mut w, Cause::Key, &g, s(1)), Due::Nothing);
        let idle = IDLE_AFTER.as_secs() + 1;
        assert_eq!(due(&mut w, Cause::Tick, &g, s(idle + 1)), Due::Look);
        assert_eq!(due(&mut w, Cause::Tick, &g, s(idle + 3)), Due::Nothing);
        assert_eq!(due(&mut w, Cause::Tick, &g, s(idle + 29)), Due::Nothing);
        assert_eq!(due(&mut w, Cause::Tick, &g, s(idle + 31)), Due::Look);
        assert_eq!(due(&mut w, Cause::Key, &g, s(idle + 32)), Due::Full);
        assert_eq!(due(&mut w, Cause::Key, &g, s(idle + 33)), Due::Nothing);
        assert_eq!(due(&mut w, Cause::Tick, &g, s(idle + 35)), Due::Look);
        // A focus report looks at once, idle or not.
        assert_eq!(due(&mut w, Cause::Focus, &g, s(idle + 36)), Due::Look);
    }

    // Requirement: a project data folder that is a link to
    // another tree is not walked by the timer's look.
    #[test]
    fn the_look_does_not_walk_through_a_linked_data_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let other = base.join("other");
        std::fs::create_dir_all(other.join("deep")).unwrap();
        std::fs::write(other.join("deep/x"), "1").unwrap();
        std::fs::create_dir_all(base.join("ws/data")).unwrap();
        std::os::unix::fs::symlink(&other, base.join("ws/data/app")).unwrap();
        let req = Request {
            generation: 1,
            deepsec_found: true,
            workspace: Some(Workspace {
                dir: base.join("ws"),
                config_file: None,
                data_root: base.join("ws/data"),
            }),
            project: Some("app".into()),
            root: None,
            trust_dir: Err("none".into()),
            path_env: None,
            git_env: None,
            latest: None,
        };
        let g = Guidance {
            stamp: Stamp::before(&req),
            ..shown(None)
        };
        assert!(!changed(&req, &g));
        std::fs::write(other.join("deep/x"), "22").unwrap();
        std::fs::write(other.join("new"), "n").unwrap();
        assert!(!changed(&req, &g), "the look walked the link's target");
    }

    // Measurement, not a requirement: the work tree stamp's cost for 5,000
    // and 20,000 tracked files in folders of 50 (module docs, "Cost").
    #[test]
    #[ignore = "timing report"]
    fn watch_cost() {
        for n in [5_000usize, 20_000] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let files: Vec<PathBuf> = (0..n)
                .map(|i| PathBuf::from(format!("d{}/e{}/f{i}.ts", i / 1000, i / 50)))
                .collect();
            for f in &files {
                let p = root.join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, "x").unwrap();
            }
            let mut newest = None;
            let _ = tracked_part(root, &files, &mut newest);
            let rounds = 20;
            let t = Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(tracked_part(root, &files, &mut newest));
            }
            let each = t.elapsed() / rounds;
            let per_hour = each * (3600 / CHECK_EVERY.as_secs() as u32);
            eprintln!(
                "{n} tracked files: {each:?} a look, {per_hour:?} CPU an hour at CHECK_EVERY"
            );
        }
    }
}
