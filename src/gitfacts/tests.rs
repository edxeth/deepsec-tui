//! Tests with disposable repositories in temp folders. Setup uses the system
//! git with an isolated HOME and no system config; the reader under test gets
//! the same HOME, so the developer's own git config never takes part.

use super::*;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, Stdio};
use std::time::SystemTime;

thread_local! {
    /// Called by a reading in the middle (after HEAD is read), on the
    /// thread that reads: tests change the repository there.
    static MID_READ: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// Makes the untracked probe of readings on this thread fail (as an
    /// output over the cap would), for tests of what the other sets keep.
    static FAIL_UNTRACKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the untracked probe fails on this thread ([FAIL_UNTRACKED]).
pub(crate) fn untracked_fails() -> bool {
    FAIL_UNTRACKED.with(std::cell::Cell::get)
}

/// Set [FAIL_UNTRACKED] for this thread.
pub(crate) fn fail_untracked(on: bool) {
    FAIL_UNTRACKED.with(|c| c.set(on));
}

thread_local! {
    /// Called by a reading at its end, before the refs are read again.
    static LATE_READ: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

/// The hook of [LATE_READ] (a no-op when none is set).
pub(super) fn late_read() {
    LATE_READ.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f();
        }
    });
}

/// Set (or clear) the [MID_READ] hook of this thread, for tests of the
/// readers' callers.
pub(crate) fn set_mid_read(hook: Option<Box<dyn FnMut()>>) {
    MID_READ.with(|h| *h.borrow_mut() = hook);
}

/// The hook of [MID_READ] (a no-op when none is set).
pub(super) fn mid_read() {
    MID_READ.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f();
        }
    });
}

struct Fx {
    tmp: tempfile::TempDir,
    home: PathBuf,
}

fn path_env() -> OsString {
    std::env::var_os("PATH").expect("PATH is set")
}

impl Fx {
    /// The fixture, or None (after a line on stderr) when no git new
    /// enough is on PATH: the test then skips.
    fn new_or_skip(test: &str) -> Option<Fx> {
        super::testgit::git_or_skip(test)?;
        Some(Fx::new())
    }

    fn new() -> Fx {
        let tmp = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        Fx { tmp, home }
    }

    fn base(&self) -> PathBuf {
        std::fs::canonicalize(self.tmp.path()).unwrap()
    }

    fn setup_cmd(&self, dir: &Path, args: &[&OsStr]) -> Command {
        let mut c = Command::new(runner::find_git(Some(&path_env())).expect("git on PATH"));
        c.current_dir(dir)
            .env_clear()
            .env("PATH", path_env())
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("LC_ALL", "C")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args);
        c
    }

    /// Run setup git; panic with its message when it fails. Returns stdout.
    fn git(&self, dir: &Path, args: &[&str]) -> Vec<u8> {
        let os: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.git_os(dir, &os, None)
    }

    fn git_os(&self, dir: &Path, args: &[&OsStr], input: Option<&[u8]>) -> Vec<u8> {
        let mut c = self.setup_cmd(dir, args);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            if let Some(i) = input {
                stdin.write_all(i).unwrap();
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "setup git {args:?} in {dir:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    fn repo(&self, name: &str) -> PathBuf {
        let dir = self.base().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        self.git(&dir, &["init", "-q"]);
        dir
    }

    fn commit_all(&self, dir: &Path, msg: &str) {
        self.git(dir, &["add", "-A"]);
        self.git(dir, &["commit", "-q", "--allow-empty", "-m", msg]);
    }

    fn reader_with(&self, opts: Options) -> Reader {
        Reader::with_env(
            Some(&path_env()),
            [
                (OsString::from("HOME"), self.home.clone().into_os_string()),
                (OsString::from("PATH"), path_env()),
            ],
            opts,
        )
        .unwrap()
    }

    fn reader(&self) -> Reader {
        self.reader_with(Options::default())
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Give a file an old modification time, so its stat data differs from the
/// index while its content stays the same.
fn age(path: &Path) {
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
        .unwrap();
}

fn names(set: &FileSet) -> Vec<String> {
    set.files
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

fn set(f: &Fact<FileSet>) -> &FileSet {
    f.as_ref()
        .unwrap_or_else(|e| panic!("file set not available: {e}"))
}

// Requirement: staged, unstaged and untracked are separate exact sets;
// deleted files are counted and left out; a rename is one deletion and one
// added path; ignored files and files whose stat data alone changed are not
// listed.
#[test]
fn staged_unstaged_untracked_renamed_deleted() {
    let Some(fx) = Fx::new_or_skip("staged_unstaged_untracked_renamed_deleted") else {
        return;
    };
    let r = fx.repo("r");
    for f in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "r.txt"] {
        write(&r.join(f), &format!("{f}\n"));
    }
    write(&r.join(".gitignore"), "*.log\n");
    fx.commit_all(&r, "base");
    write(&r.join("a.txt"), "a staged\n");
    fx.git(&r, &["add", "a.txt"]);
    write(&r.join("b.txt"), "b unstaged\n");
    fx.git(&r, &["mv", "r.txt", "r2.txt"]);
    fx.git(&r, &["rm", "-q", "c.txt"]);
    std::fs::remove_file(r.join("d.txt")).unwrap();
    age(&r.join("e.txt"));
    write(&r.join("u.txt"), "new\n");
    write(&r.join("ignored.log"), "x\n");

    let f = fx.reader().read(&r);
    let staged = set(&f.staged);
    assert_eq!(names(staged), ["a.txt", "r2.txt"]);
    assert_eq!(staged.deleted, 2, "c.txt removed and r.txt renamed away");
    let unstaged = set(&f.unstaged);
    assert_eq!(names(unstaged), ["b.txt"], "e.txt only has a new mtime");
    assert_eq!(unstaged.deleted, 1, "d.txt");
    assert_eq!(names(set(&f.untracked)), ["u.txt"]);
}

// Requirement: a staged-only change shows in staged and not in unstaged;
// an unstaged-only change the other way round.
#[test]
fn staged_only_and_unstaged_only() {
    let Some(fx) = Fx::new_or_skip("staged_only_and_unstaged_only") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("s.txt"), "1\n");
    write(&r.join("w.txt"), "1\n");
    fx.commit_all(&r, "base");
    write(&r.join("s.txt"), "2\n");
    fx.git(&r, &["add", "s.txt"]);
    write(&r.join("w.txt"), "2\n");
    let f = fx.reader().read(&r);
    assert_eq!(names(set(&f.staged)), ["s.txt"]);
    assert_eq!(names(set(&f.unstaged)), ["w.txt"]);
    assert!(set(&f.untracked).files.is_empty());
}

/// A bare origin with main, and a clone of it (origin/HEAD set by clone).
fn origin_and_clone(fx: &Fx) -> (PathBuf, PathBuf) {
    let seed = fx.repo("seed");
    write(&seed.join("base.txt"), "base\n");
    fx.commit_all(&seed, "base");
    let origin = fx.base().join("origin.git");
    fx.git(
        &fx.base(),
        &["clone", "-q", "--bare", "seed", origin.to_str().unwrap()],
    );
    fx.git(
        &fx.base(),
        &["clone", "-q", origin.to_str().unwrap(), "work"],
    );
    (origin, fx.base().join("work"))
}

/// Commit a change of file in a second clone and push it to origin's main.
fn push_from_other(fx: &Fx, origin: &Path, file: &str) {
    let other = fx.base().join("other");
    if !other.exists() {
        fx.git(
            &fx.base(),
            &["clone", "-q", origin.to_str().unwrap(), "other"],
        );
    }
    fx.git(&other, &["pull", "-q", "--ff-only"]);
    write(&other.join(file), &format!("{file} from origin\n"));
    fx.commit_all(&other, file);
    fx.git(&other, &["push", "-q", "origin", "main"]);
}

// Requirement: counts ahead of and behind the upstream, and the files of the
// commits ahead (not the files the upstream changed, not uncommitted ones).
#[test]
fn ahead_and_behind_upstream() {
    let Some(fx) = Fx::new_or_skip("ahead_and_behind_upstream") else {
        return;
    };
    let (origin, w) = origin_and_clone(&fx);
    push_from_other(&fx, &origin, "theirs.txt");
    write(&w.join("mine1.txt"), "1\n");
    fx.commit_all(&w, "one");
    write(&w.join("mine2.txt"), "2\n");
    fx.commit_all(&w, "two");
    write(&w.join("uncommitted.txt"), "u\n");
    fx.git(&w, &["fetch", "-q"]);

    let f = fx.reader().read(&w);
    assert_eq!(
        f.head.as_ref().unwrap(),
        &Head::Branch {
            name: "main".into(),
            oid: String::from_utf8(fx.git(&w, &["rev-parse", "HEAD"]))
                .unwrap()
                .trim()
                .into()
        }
    );
    let up = f.upstream.as_ref().unwrap();
    assert_eq!(up.refname, OsString::from("refs/remotes/origin/main"));
    assert_eq!(
        up.counts.as_ref().unwrap(),
        &AheadBehind {
            ahead: 2,
            behind: 1
        }
    );
    assert_eq!(names(set(&f.ahead_of_upstream)), ["mine1.txt", "mine2.txt"]);
}

// Requirement: the branch set is taken from the merge base with origin's
// default branch, so files that only the default branch changed after the
// branch point are not in it.
#[test]
fn branch_against_moved_default_branch() {
    let Some(fx) = Fx::new_or_skip("branch_against_moved_default_branch") else {
        return;
    };
    let (origin, w) = origin_and_clone(&fx);
    fx.git(&w, &["switch", "-q", "-c", "feature"]);
    write(&w.join("feature.txt"), "f\n");
    fx.commit_all(&w, "feature");
    // main changes a file the branch has and adds one it lacks.
    push_from_other(&fx, &origin, "base.txt");
    push_from_other(&fx, &origin, "main-only.txt");
    fx.git(&w, &["fetch", "-q"]);

    let f = fx.reader().read(&w);
    let d = f.default_branch.as_ref().unwrap();
    assert_eq!(d.refname, OsString::from("refs/remotes/origin/main"));
    assert_eq!(
        d.counts.as_ref().unwrap(),
        &AheadBehind {
            ahead: 1,
            behind: 2
        }
    );
    assert_eq!(names(set(&f.since_default_base)), ["feature.txt"]);
    assert_eq!(set(&f.since_default_base).deleted, 0);
    assert_eq!(f.upstream, Err(NotAvailable::NoUpstream));
    assert_eq!(f.ahead_of_upstream, Err(NotAvailable::NoUpstream));
}

// Requirement: no upstream, no remote, and a remote without a known default
// branch are each reported as such, and the rest of the reading still works.
#[test]
fn no_upstream_no_remote_no_origin_head() {
    let Some(fx) = Fx::new_or_skip("no_upstream_no_remote_no_origin_head") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a\n");
    fx.commit_all(&r, "base");
    write(&r.join("b.txt"), "b\n");
    let f = fx.reader().read(&r);
    // No remote at all is told apart from a branch without an
    // upstream and from a remote that is not origin.
    assert_eq!(f.upstream, Err(NotAvailable::NoRemote));
    assert_eq!(f.default_branch, Err(NotAvailable::NoRemote));
    assert_eq!(f.since_default_base, Err(NotAvailable::NoRemote));
    assert_eq!(names(set(&f.untracked)), ["b.txt"]);
    fx.git(&r, &["remote", "add", "fork", "/nonexistent/fork.git"]);
    let f = fx.reader().read(&r);
    assert_eq!(f.upstream, Err(NotAvailable::NoUpstream));
    assert_eq!(f.default_branch, Err(NotAvailable::NoOrigin));
    fx.git(&r, &["remote", "remove", "fork"]);

    fx.git(
        &r,
        &["remote", "add", "origin", "https://example.invalid/r.git"],
    );
    let f = fx.reader().read(&r);
    assert_eq!(f.default_branch, Err(NotAvailable::NoOriginHead));
}

// Requirement: detached HEAD has no branch and no upstream; the default
// branch comparison still works.
#[test]
fn detached_head() {
    let Some(fx) = Fx::new_or_skip("detached_head") else {
        return;
    };
    let (_origin, w) = origin_and_clone(&fx);
    write(&w.join("x.txt"), "x\n");
    fx.commit_all(&w, "x");
    fx.git(&w, &["switch", "-q", "--detach", "HEAD"]);
    let f = fx.reader().read(&w);
    assert!(matches!(f.head, Ok(Head::Detached { .. })), "{:?}", f.head);
    assert_eq!(f.upstream, Err(NotAvailable::DetachedHead));
    assert_eq!(names(set(&f.since_default_base)), ["x.txt"]);
}

// Requirement: a project in a sub-folder sees only its own folder, with
// paths relative to it, in every set; changes elsewhere in the repository
// are left out.
#[test]
fn project_in_a_subfolder() {
    let Some(fx) = Fx::new_or_skip("project_in_a_subfolder") else {
        return;
    };
    let (origin, w) = origin_and_clone(&fx);
    for d in ["app", "other"] {
        write(&w.join(d).join("tracked.txt"), "1\n");
        write(&w.join(d).join("staged.txt"), "1\n");
    }
    fx.commit_all(&w, "folders");
    fx.git(&w, &["push", "-q", "origin", "main"]);
    for d in ["app", "other"] {
        write(&w.join(d).join("committed.txt"), "c\n");
    }
    fx.commit_all(&w, "ahead");
    for d in ["app", "other"] {
        write(&w.join(d).join("staged.txt"), "2\n");
        fx.git(&w, &["add", &format!("{d}/staged.txt")]);
        write(&w.join(d).join("tracked.txt"), "2\n");
        write(&w.join(d).join("new.txt"), "n\n");
    }
    let _ = origin;
    let f = fx.reader().read(&w.join("app"));
    let repo = f.repo.as_ref().unwrap();
    assert_eq!(repo.top, w);
    assert_eq!(repo.prefix, PathBuf::from("app"));
    assert_eq!(names(set(&f.staged)), ["staged.txt"]);
    assert_eq!(names(set(&f.unstaged)), ["tracked.txt"]);
    assert_eq!(names(set(&f.untracked)), ["new.txt"]);
    assert_eq!(names(set(&f.ahead_of_upstream)), ["committed.txt"]);
    assert_eq!(names(set(&f.since_default_base)), ["committed.txt"]);
}

// Requirement: paths with spaces, a newline and non-UTF-8 bytes come back
// byte for byte, also when the project folder itself has such a name.
#[test]
fn odd_paths_come_back_exactly() {
    let Some(fx) = Fx::new_or_skip("odd_paths_come_back_exactly") else {
        return;
    };
    let r = fx.repo("r");
    let project = r.join(OsStr::from_bytes(b"pro ject\n\xfe"));
    let odd: Vec<&[u8]> = vec![b"bad\xff.txt", b"new\nline.txt", b"with space.txt"];
    for n in &odd {
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join(OsStr::from_bytes(n)), "1\n").unwrap();
    }
    let want: Vec<PathBuf> = odd
        .iter()
        .map(|n| PathBuf::from(OsStr::from_bytes(n)))
        .collect();
    write(&r.join("top.txt"), "t\n");
    fx.git(&r, &["add", "top.txt"]);
    fx.git(&r, &["commit", "-q", "-m", "top"]);

    let f = fx.reader().read(&project);
    assert_eq!(set(&f.untracked).files, want);
    assert_eq!(
        f.repo.as_ref().unwrap().prefix,
        PathBuf::from(OsStr::from_bytes(b"pro ject\n\xfe"))
    );
    fx.git(&r, &["add", "-A"]);
    let f = fx.reader().read(&project);
    assert_eq!(set(&f.staged).files, want);
    fx.git(&r, &["commit", "-q", "-m", "odd"]);
    for n in &odd {
        std::fs::write(project.join(OsStr::from_bytes(n)), "2\n").unwrap();
    }
    let f = fx.reader().read(&project);
    assert_eq!(set(&f.unstaged).files, want);
}

// Requirement: outside a repository, in a bare repository and on an unborn
// branch each fact says why it is not available; an unborn branch still
// lists staged and untracked files.
#[test]
fn not_a_repository_bare_and_unborn() {
    let Some(fx) = Fx::new_or_skip("not_a_repository_bare_and_unborn") else {
        return;
    };
    let plain = fx.base().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let f = fx.reader().read(&plain);
    assert!(
        matches!(&f.repo, Err(NotAvailable::NotARepository { .. })),
        "{:?}",
        f.repo
    );
    assert_eq!(f.staged, f.repo.clone().map(|_| FileSet::default()));

    let bare = fx.base().join("bare.git");
    fx.git(&fx.base(), &["init", "-q", "--bare", "bare.git"]);
    assert_eq!(
        fx.reader().read(&bare).repo,
        Err(NotAvailable::BareRepository)
    );

    let r = fx.repo("unborn");
    write(&r.join("s.txt"), "s\n");
    fx.git(&r, &["add", "s.txt"]);
    write(&r.join("u.txt"), "u\n");
    let f = fx.reader().read(&r);
    assert_eq!(
        f.head,
        Ok(Head::Unborn {
            name: "main".into()
        })
    );
    assert_eq!(names(set(&f.staged)), ["s.txt"]);
    assert_eq!(names(set(&f.untracked)), ["u.txt"]);
    assert_eq!(f.upstream, Err(NotAvailable::UnbornHead));
    assert!(fx.reader().read(&r.join(".git")).repo == Err(NotAvailable::InsideGitDir));
}

// Requirement: in a shallow clone, merge bases, counts and history sets are
// not available (history is cut); the branch and the work tree sets are.
#[test]
fn shallow_clone() {
    let Some(fx) = Fx::new_or_skip("shallow_clone") else {
        return;
    };
    let seed = fx.repo("seed");
    for i in 0..3 {
        write(&seed.join(format!("{i}.txt")), "x\n");
        fx.commit_all(&seed, "c");
    }
    let url = format!("file://{}", seed.display());
    fx.git(
        &fx.base(),
        &["clone", "-q", "--depth", "1", &url, "shallow"],
    );
    let w = fx.base().join("shallow");
    write(&w.join("n.txt"), "n\n");
    let f = fx.reader().read(&w);
    assert!(f.repo.as_ref().unwrap().shallow);
    let up = f.upstream.as_ref().unwrap();
    assert_eq!(up.counts, Err(NotAvailable::ShallowClone));
    assert_eq!(f.ahead_of_upstream, Err(NotAvailable::ShallowClone));
    assert_eq!(names(set(&f.untracked)), ["n.txt"]);
}

// Requirement: the list is cut at max_files with the rest counted.
#[test]
fn list_cap_counts_the_rest() {
    let Some(fx) = Fx::new_or_skip("list_cap_counts_the_rest") else {
        return;
    };
    let r = fx.repo("r");
    for i in 0..5 {
        write(&r.join(format!("{i}.txt")), "x\n");
    }
    let f = fx
        .reader_with(Options {
            max_files: 2,
            ..Options::default()
        })
        .read(&r);
    let u = set(&f.untracked);
    assert_eq!(names(u), ["0.txt", "1.txt"]);
    assert_eq!(u.more, 3);
}

// Requirement: output beyond the cap makes that fact not available, and
// only that fact.
#[test]
fn output_cap_degrades_one_fact() {
    let Some(fx) = Fx::new_or_skip("output_cap_degrades_one_fact") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a\n");
    fx.commit_all(&r, "base");
    for i in 0..200 {
        write(
            &r.join(format!("untracked-file-with-a-long-name-{i}.txt")),
            "x\n",
        );
    }
    let f = fx
        .reader_with(Options {
            max_output: 2000,
            ..Options::default()
        })
        .read(&r);
    assert!(
        matches!(
            &f.untracked,
            Err(NotAvailable::Git(GitError::OutputTooLarge { .. }))
        ),
        "{:?}",
        f.untracked
    );
    assert!(f.staged.is_ok(), "{:?}", f.staged);
    assert!(f.head.is_ok(), "{:?}", f.head);
}

// Requirement: a command that hangs is killed at the timeout (with its
// process group) and the reading ends within the budget. The repository's
// config includes a FIFO nobody writes, so git blocks opening it.
#[test]
fn hanging_git_is_killed_at_the_timeout() {
    let Some(fx) = Fx::new_or_skip("hanging_git_is_killed_at_the_timeout") else {
        return;
    };
    let r = fx.repo("r");
    let fifo = fx.base().join("fifo");
    let c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: mkfifo reads a NUL-terminated path that lives for the call.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    fx.git(&r, &["config", "include.path", fifo.to_str().unwrap()]);
    let started = Instant::now();
    let f = fx
        .reader_with(Options {
            command_timeout: Duration::from_millis(300),
            total_budget: Duration::from_secs(2),
            ..Options::default()
        })
        .read(&r);
    assert!(
        matches!(&f.repo, Err(NotAvailable::Git(GitError::TimedOut { .. }))),
        "{:?}",
        f.repo
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// Hostile repositories

/// Executable scripts that each create a marker file named after themselves.
struct Markers {
    dir: PathBuf,
    bin: PathBuf,
}

impl Markers {
    fn new(base: &Path) -> Markers {
        let m = Markers {
            dir: base.join("markers"),
            bin: base.join("bin"),
        };
        std::fs::create_dir_all(&m.dir).unwrap();
        std::fs::create_dir_all(&m.bin).unwrap();
        m
    }

    /// A program that leaves a marker, then copies stdin to stdout (so a
    /// filter would still work).
    fn prog(&self, name: &str) -> String {
        let p = self.bin.join(format!("{name}.sh"));
        crate::testprog::write_program(
            &p,
            &format!(
                "#!/bin/sh\ntouch '{}/{name}'\nexec cat\n",
                self.dir.display()
            ),
        );
        p.to_str().unwrap().to_string()
    }

    fn ran(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
}

const HOOKS: &[&str] = &[
    "applypatch-msg",
    "pre-applypatch",
    "post-applypatch",
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-push",
    "pre-receive",
    "update",
    "proc-receive",
    "post-receive",
    "post-update",
    "reference-transaction",
    "push-to-checkout",
    "pre-auto-gc",
    "post-rewrite",
    "sendemail-validate",
    "fsmonitor-watchman",
    "p4-changelist",
    "p4-prepare-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
    "post-index-change",
];

/// A repository with an upstream and origin/HEAD, a signed commit ahead of
/// the upstream, staged, unstaged, stat-only and untracked changes, a dirty
/// embedded repository, and then configuration and attributes that name a
/// marker program everywhere git could start one.
fn hostile(fx: &Fx, m: &Markers) -> PathBuf {
    let (origin, w) = origin_and_clone(fx);
    let _ = origin;
    write(
        &w.join(".gitattributes"),
        "* filter=evil diff=evil merge=evil\n*.md filter=inc\n",
    );
    write(&w.join("a.txt"), "a\n");
    write(&w.join("doc.md"), "doc\n");
    write(&w.join("data.bin"), "bin\n");
    write(&w.join("staged.txt"), "1\n");
    fx.commit_all(&w, "files");
    // A signed commit (a made-up signature header) ahead of the upstream.
    write(&w.join("signed.txt"), "s\n");
    fx.commit_all(&w, "to sign");
    let raw = fx.git(&w, &["cat-file", "commit", "HEAD"]);
    let text = String::from_utf8(raw).unwrap();
    let (head, msg) = text.split_once("\n\n").unwrap();
    let signed = format!(
        "{head}\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n AAAA\n -----END PGP SIGNATURE-----\n\n{msg}"
    );
    let oid = fx.git_os(
        &w,
        &[
            OsStr::new("hash-object"),
            OsStr::new("-t"),
            OsStr::new("commit"),
            OsStr::new("-w"),
            OsStr::new("--stdin"),
        ],
        Some(signed.as_bytes()),
    );
    let oid = String::from_utf8(oid).unwrap();
    fx.git(&w, &["update-ref", "refs/heads/main", oid.trim()]);
    // A dirty embedded repository (a gitlink) with its own hostile config.
    let sub = w.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    fx.git(&sub, &["init", "-q"]);
    write(&sub.join("s.txt"), "s\n");
    write(&sub.join(".gitattributes"), "* filter=subevil\n");
    fx.commit_all(&sub, "s");
    fx.git(&w, &["add", "sub"]);
    fx.git(&w, &["commit", "-q", "-m", "sub"]);
    write(&sub.join("s.txt"), "dirty\n");
    age(&sub.join(".gitattributes"));
    fx.git(
        &sub,
        &["config", "core.fsmonitor", &m.prog("sub-fsmonitor")],
    );
    fx.git(
        &sub,
        &["config", "filter.subevil.clean", &m.prog("sub-filter")],
    );

    // Work tree state that makes git look at file contents.
    write(&w.join("staged.txt"), "2\n");
    fx.git(&w, &["add", "staged.txt"]);
    write(&w.join("a.txt"), "a changed\n");
    age(&w.join("doc.md"));
    age(&w.join("data.bin"));
    write(&w.join("new.txt"), "n\n");

    // Configuration, set last so setup never ran any of it.
    let inc = fx.base().join("evil.inc");
    std::fs::write(
        &inc,
        format!(
            "[filter \"inc\"]\n\tclean = {}\n\tprocess = {}\n\trequired = true\n[core]\n\teditor = {}\n",
            m.prog("include-filter-clean"),
            m.prog("include-filter-process"),
            m.prog("include-editor"),
        ),
    )
    .unwrap();
    write(&w.join(".git/info/attributes"), "*.bin filter=info\n");
    let ext = format!("ext::{}", m.prog("ext-transport"));
    let settings: Vec<(&str, String)> = vec![
        ("filter.evil.clean", m.prog("filter-clean")),
        ("filter.evil.smudge", m.prog("filter-smudge")),
        ("filter.evil.process", m.prog("filter-process")),
        ("filter.evil.required", "true".into()),
        ("filter.info.clean", m.prog("info-attributes-filter")),
        ("diff.evil.textconv", m.prog("textconv")),
        ("diff.evil.command", m.prog("diff-driver")),
        ("diff.external", m.prog("external-diff")),
        ("merge.evil.driver", m.prog("merge-driver")),
        ("core.fsmonitor", m.prog("fsmonitor")),
        ("core.pager", m.prog("pager")),
        ("pager.diff", m.prog("pager-diff")),
        ("pager.status", m.prog("pager-status")),
        ("pager.log", m.prog("pager-log")),
        ("gpg.program", m.prog("gpg")),
        ("gpg.ssh.program", m.prog("gpg-ssh")),
        ("log.showSignature", "true".into()),
        ("credential.helper", format!("!{}", m.prog("credential"))),
        ("core.askPass", m.prog("askpass")),
        ("core.sshCommand", m.prog("ssh-command")),
        ("core.alternateRefsCommand", m.prog("alternate-refs")),
        ("core.editor", m.prog("editor")),
        ("hook.evil.command", m.prog("config-hook")),
        ("hook.evil.event", "post-index-change".into()),
        ("include.path", inc.to_str().unwrap().into()),
        ("remote.origin.url", ext.clone()),
        ("remote.origin.pushurl", ext),
        ("protocol.ext.allow", "always".into()),
        ("status.showUntrackedFiles", "no".into()),
        ("core.untrackedCache", "true".into()),
        ("submodule.recurse", "true".into()),
    ];
    for (k, v) in &settings {
        fx.git(&w, &["config", "--add", k, v]);
    }
    for h in HOOKS {
        let hook = m.prog(&format!("hook-{h}"));
        let p = w.join(".git/hooks").join(h);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::copy(hook, &p).unwrap();
    }
    w
}

// A change to HEAD or the index during a reading is
// noticed: one change reads again (the facts are those of the new state),
// a change on every attempt gives no facts rather than mixed ones.
#[test]
fn a_repository_changing_during_the_reading() {
    let Some(fx) = Fx::new_or_skip("a_repository_changing_during_the_reading") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a\n");
    fx.commit_all(&r, "base");
    let home = fx.home.clone();
    let git = runner::find_git(Some(&path_env())).unwrap();
    let stage = {
        let r = r.clone();
        move |file: &str| {
            write(&r.join(file), "x\n");
            let ok = Command::new(&git)
                .current_dir(&r)
                .env_clear()
                .env("HOME", &home)
                .args(["add", file])
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
    };
    let mut once = Some(stage.clone());
    MID_READ.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            if let Some(s) = once.take() {
                s("b.txt");
            }
        }))
    });
    let f = fx.reader().read(&r);
    assert_eq!(
        names(set(&f.staged)),
        ["b.txt"],
        "the state after the change"
    );
    assert!(set(&f.untracked).files.is_empty());

    let mut n = 0;
    MID_READ.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            n += 1;
            stage(&format!("c{n}.txt"));
        }))
    });
    let f = fx.reader().read(&r);
    MID_READ.with(|h| *h.borrow_mut() = None);
    assert_eq!(f.staged, Err(NotAvailable::ChangedDuringRead));
    assert_eq!(f.head, Err(NotAvailable::ChangedDuringRead));
    assert!(f.repo.is_ok());
}

fn part_of(f: &Fact<Repo>) -> Option<&'static str> {
    match f {
        Err(NotAvailable::NotTheTrustedRepository { part, .. }) => Some(part),
        _ => None,
    }
}

// Git must read the repository of the saved grant, compared
// with what git reports (work tree, git folder, shared git folder), not
// with a fresh look at the folder; a repository replaced after the grant,
// or during the reading, is refused and the message names the part.
#[test]
fn git_reads_only_the_granted_repository() {
    let Some(fx) = Fx::new_or_skip("git_reads_only_the_granted_repository") else {
        return;
    };
    let r = fx.repo("r");
    fx.commit_all(&r, "base");
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&r).unwrap());
    let f = fx.reader().read_granted(&grant, &Cancel::new());
    let repo = f.repo.unwrap();
    assert_eq!(repo.common_dir, repo.git_dir);
    assert_eq!(same_as_granted(&r, &repo, grant.repo.as_ref()), Ok(()));
    let other = Repo {
        git_dir: fx.base().join("elsewhere.git"),
        ..repo.clone()
    };
    assert_eq!(
        part_of(&same_as_granted(&r, &other, grant.repo.as_ref()).map(|_| repo.clone())),
        Some("git folder")
    );
    let moved = Repo {
        prefix: PathBuf::from("sub"),
        ..repo.clone()
    };
    assert_eq!(
        part_of(&same_as_granted(&r, &moved, grant.repo.as_ref()).map(|_| repo.clone())),
        Some("work tree")
    );

    // Replaced after the grant: refused before git runs.
    std::fs::rename(r.join(".git"), fx.base().join("old.git")).unwrap();
    fx.git(&r, &["init", "-q"]);
    fx.commit_all(&r, "other");
    let f = fx.reader().read_granted(&grant, &Cancel::new());
    assert_eq!(part_of(&f.repo), Some("git folder"), "{:?}", f.repo);
    assert!(f.head.is_err());
    assert!(
        f.repo.unwrap_err().to_string().contains("was replaced"),
        "same path, another folder"
    );

    // Replaced during the reading: the retry refuses; the facts of the
    // replacement are never returned.
    let s = fx.repo("s");
    fx.commit_all(&s, "base");
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&s).unwrap());
    let (s2, base) = (s.clone(), fx.base());
    let mut swap = Some(move || {
        std::fs::rename(s2.join(".git"), base.join("s-old.git")).unwrap();
        let ok = Command::new(runner::find_git(Some(&path_env())).unwrap())
            .args(["init", "-q"])
            .current_dir(&s2)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok);
    });
    MID_READ.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            if let Some(f) = swap.take() {
                f();
            }
        }))
    });
    let f = fx.reader().read_granted(&grant, &Cancel::new());
    MID_READ.with(|h| *h.borrow_mut() = None);
    assert_eq!(part_of(&f.repo), Some("git folder"), "{:?}", f.repo);
    assert!(f.staged.is_err() && f.head.is_err());

    // A linked work tree reads with the main git folder as its shared
    // folder, as granted; another shared folder is named as such.
    let m = fx.repo("m");
    fx.commit_all(&m, "base");
    fx.git(&m, &["worktree", "add", "-q", "../wt"]);
    let wt = fx.base().join("wt");
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&wt).unwrap());
    let f = fx.reader().read_granted(&grant, &Cancel::new());
    let wt_repo = f.repo.unwrap();
    assert_eq!(wt_repo.common_dir, m.join(".git"));
    assert!(f.head.is_ok(), "{:?}", f.head);
    let mut other_common = grant.repo.clone().unwrap();
    other_common.common.as_mut().unwrap().ino += 1;
    assert_eq!(
        part_of(&same_as_granted(&wt, &wt_repo, Some(&other_common)).map(|_| wt_repo.clone())),
        Some("shared git folder")
    );
}

/// A reader whose git logs each command's arguments (one line each) to
/// the returned log, then runs the real git; a command whose arguments
/// hold `hang_on` starts `sleep 30` in its process group instead, writes
/// the sleep's pid to the returned pid file and waits.
fn logging_reader(fx: &Fx, hang_on: Option<&str>) -> (Reader, PathBuf, PathBuf) {
    let bin = fx.base().join("logbin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = fx.base().join("commands.log");
    let pid = fx.base().join("sleep.pid");
    let real = runner::find_git(Some(&path_env())).unwrap();
    let hang = match hang_on {
        Some(w) => format!(
            "case \" $* \" in *' {w} '*) sleep 30 & echo $! > '{}'; wait; exit 1;; esac\n",
            pid.display()
        ),
        None => String::new(),
    };
    crate::testprog::write_program(
        &bin.join("git"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n{hang}exec '{}' \"$@\"\n",
            log.display(),
            real.display()
        ),
    );
    let path = {
        let mut p = bin.clone().into_os_string();
        p.push(":");
        p.push(path_env());
        p
    };
    let reader = Reader::with_env(
        Some(&path),
        [
            (OsString::from("HOME"), fx.home.clone().into_os_string()),
            (OsString::from("PATH"), path.clone()),
        ],
        Options::default(),
    )
    .unwrap();
    (reader, log, pid)
}

fn commands_in(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.ends_with("version"))
        .map(str::to_string)
        .collect()
}

fn all_cancelled(f: &Facts) -> bool {
    let c = |e: &NotAvailable| matches!(e, NotAvailable::Cancelled { .. });
    f.repo.as_ref().err().is_some_and(c)
        && f.head.as_ref().err().is_some_and(c)
        && f.staged.as_ref().err().is_some_and(c)
        && f.untracked.as_ref().err().is_some_and(c)
        && f.since_default_base.as_ref().err().is_some_and(c)
}

// Requirement: a cancel signal given during a reading starts
// no further command, and nothing read before it is returned.
#[test]
fn a_cancelled_reading_starts_no_command_after_the_signal() {
    let Some(fx) = Fx::new_or_skip("a_cancelled_reading_starts_no_command_after_the_signal") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a");
    fx.commit_all(&r, "base");
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&r).unwrap());
    let (reader, log, _) = logging_reader(&fx, None);
    let cancel = Cancel::new();
    let seen = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let (c2, s2, l2) = (cancel.clone(), seen.clone(), log.clone());
    set_mid_read(Some(Box::new(move || {
        s2.set(commands_in(&l2).len());
        c2.cancel("trust was withdrawn");
    })));
    let f = reader.read_granted(&grant, &cancel);
    set_mid_read(None);
    assert!(seen.get() > 0, "the hook ran after some commands");
    assert_eq!(
        commands_in(&log).len(),
        seen.get(),
        "{:?}",
        commands_in(&log)
    );
    assert!(all_cancelled(&f), "{f:?}");
    assert!(
        f.repo
            .unwrap_err()
            .to_string()
            .contains("trust was withdrawn"),
        "the reason is kept"
    );
    // A signal given before the reading: no repository command at all.
    let _ = std::fs::remove_file(&log);
    let cancel = Cancel::new();
    cancel.cancel("another project");
    let f = reader.read_granted(&grant, &cancel);
    assert!(all_cancelled(&f), "{f:?}");
    assert!(commands_in(&log).is_empty(), "{:?}", commands_in(&log));
}

// Requirement: a command running when the signal is given is
// ended with its process group, at once, not at its timeout.
#[test]
fn a_cancel_kills_the_running_command_and_its_group() {
    let Some(fx) = Fx::new_or_skip("a_cancel_kills_the_running_command_and_its_group") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a");
    fx.commit_all(&r, "base");
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&r).unwrap());
    let (reader, log, pid_file) = logging_reader(&fx, Some("diff-files"));
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let pf = pid_file.clone();
    let giver = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        while !pf.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        c2.cancel("the screen is gone");
        Instant::now()
    });
    let f = reader.read_granted(&grant, &cancel);
    let ended = Instant::now();
    let given = giver.join().unwrap();
    assert!(all_cancelled(&f), "{f:?}");
    assert!(
        ended.duration_since(given) < Duration::from_secs(1),
        "ended {:?} after the signal",
        ended.duration_since(given)
    );
    let n = commands_in(&log);
    assert!(n.last().unwrap().contains("diff-files"), "{n:?}");
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The sleep was in the command's process group: it is gone.
    let until = Instant::now() + Duration::from_secs(2);
    // SAFETY: kill with signal 0 only checks that the pid exists.
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    // SAFETY: as above.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "sleep {pid} still lives");
}

// Requirement: the repository is checked before every command;
// one replaced in the middle of a reading gets no further command.
#[test]
fn a_repository_replaced_mid_read_gets_no_further_command() {
    let Some(fx) = Fx::new_or_skip("a_repository_replaced_mid_read_gets_no_further_command") else {
        return;
    };
    let s = fx.repo("s");
    fx.commit_all(&s, "base");
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&s).unwrap());
    let (reader, log, _) = logging_reader(&fx, None);
    let seen = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let (s2, base, l2, seen2) = (s.clone(), fx.base(), log.clone(), seen.clone());
    let real = runner::find_git(Some(&path_env())).unwrap();
    set_mid_read(Some(Box::new(move || {
        if seen2.get() > 0 {
            return;
        }
        std::fs::rename(s2.join(".git"), base.join("s-old.git")).unwrap();
        let ok = Command::new(&real)
            .args(["init", "-q"])
            .current_dir(&s2)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok);
        seen2.set(commands_in(&l2).len());
    })));
    let f = reader.read_granted(&grant, &Cancel::new());
    set_mid_read(None);
    assert_eq!(part_of(&f.repo), Some("git folder"), "{:?}", f.repo);
    assert_eq!(
        commands_in(&log).len(),
        seen.get(),
        "{:?}",
        commands_in(&log)
    );
}

// Requirement: the filter and hook inventory is bounded: many
// distinct drivers refuse the reading quickly, before any other command,
// without running a helper.
#[test]
fn a_huge_driver_inventory_refuses_the_reading() {
    let Some(fx) = Fx::new_or_skip("a_huge_driver_inventory_refuses_the_reading") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a");
    fx.commit_all(&r, "base");
    let m = Markers::new(&fx.base());
    let prog = m.prog("clean");
    let mut cfg = std::fs::OpenOptions::new()
        .append(true)
        .open(r.join(".git/config"))
        .unwrap();
    for i in 0..1500 {
        writeln!(cfg, "[filter \"d{i}\"]\n\tclean = {prog}").unwrap();
    }
    drop(cfg);
    let t = Instant::now();
    let f = fx.reader().read(&r);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    let head = f.head.unwrap_err().to_string();
    assert!(head.contains("more than 1000 filter drivers"), "{head}");
    assert!(m.ran().is_empty(), "{:?}", m.ran());
}

// Requirement: a driver configured during a reading is seen at
// its end (the inventory is read again) and the reading is made again
// with it neutralised; no helper runs.
#[test]
fn a_driver_configured_mid_read_reads_again() {
    let Some(fx) = Fx::new_or_skip("a_driver_configured_mid_read_reads_again") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a");
    fx.commit_all(&r, "base");
    write(&r.join("a.txt"), "changed");
    let m = Markers::new(&fx.base());
    let prog = m.prog("clean");
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&r).unwrap());
    let (reader, log, _) = logging_reader(&fx, None);
    let (r2, home) = (r.clone(), fx.home.clone());
    let mut once = Some(move || {
        let ok = Command::new(runner::find_git(Some(&path_env())).unwrap())
            .args(["config", "filter.late.clean", &prog])
            .current_dir(&r2)
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap()
            .success();
        assert!(ok);
        std::fs::write(r2.join(".gitattributes"), "*.txt filter=late\n").unwrap();
    });
    set_mid_read(Some(Box::new(move || {
        if let Some(f) = once.take() {
            f();
        }
    })));
    let f = reader.read_granted(&grant, &Cancel::new());
    set_mid_read(None);
    assert!(f.unstaged.is_ok(), "{:?}", f.unstaged);
    let inventories = commands_in(&log)
        .iter()
        .filter(|l| l.contains("^(filter|hook)"))
        .count();
    assert!(
        inventories >= 3,
        "read at start and end, then again: {inventories}"
    );
    assert!(m.ran().is_empty(), "{:?}", m.ran());
}

/// Run hook once on the next reading's [LATE_READ] point.
fn once_late(hook: impl FnOnce() + 'static) {
    let mut once = Some(hook);
    LATE_READ.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            if let Some(f) = once.take() {
                f();
            }
        }))
    });
}

// The consistency check covers what the facts come
// from through any ref backend: HEAD moved in a reftable repository (no
// watched file changes) and an upstream ref moved by a fetch are seen, and
// the facts are read again, never a mix of two moments.
#[test]
fn ref_changes_in_any_backend_are_seen() {
    let Some(fx) = Fx::new_or_skip("ref_changes_in_any_backend_are_seen") else {
        return;
    };
    let r = fx.base().join("rt");
    std::fs::create_dir_all(&r).unwrap();
    fx.git(&r, &["init", "-q", "--ref-format=reftable"]);
    write(&r.join("a.txt"), "a\n");
    fx.commit_all(&r, "one");
    fx.commit_all(&r, "two");
    assert!(
        r.join(".git/reftable").is_dir(),
        "the fixture uses reftable"
    );
    let one = String::from_utf8(fx.git(&r, &["rev-parse", "HEAD~1"])).unwrap();
    let git = runner::find_git(Some(&path_env())).unwrap();
    let (r2, home) = (r.clone(), fx.home.clone());
    let move_ref = move |dir: PathBuf, refname: &'static str, to: String| {
        let ok = Command::new(&git)
            .args(["update-ref", refname, to.trim()])
            .current_dir(&dir)
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap()
            .success();
        assert!(ok);
    };
    let mv = move_ref.clone();
    let one2 = one.clone();
    once_late(move || mv(r2, "refs/heads/main", one2));
    let f = fx.reader().read(&r);
    LATE_READ.with(|h| *h.borrow_mut() = None);
    match &f.head {
        Ok(Head::Branch { oid, .. }) => assert_eq!(oid, one.trim(), "the state after the change"),
        other => panic!("{other:?}"),
    }

    let (_origin, w) = origin_and_clone(&fx);
    write(&w.join("b.txt"), "b\n");
    fx.commit_all(&w, "ahead");
    let head = String::from_utf8(fx.git(&w, &["rev-parse", "HEAD"])).unwrap();
    let w2 = w.clone();
    once_late(move || move_ref(w2, "refs/remotes/origin/main", head));
    let f = fx.reader().read(&w);
    LATE_READ.with(|h| *h.borrow_mut() = None);
    let up = f.upstream.as_ref().unwrap();
    assert_eq!(
        up.counts,
        Ok(AheadBehind {
            ahead: 0,
            behind: 0
        }),
        "{up:?}"
    );
    assert_eq!(names(set(&f.ahead_of_upstream)), Vec::<String>::new());
}

/// Every file under dir with a hash of its bytes, its length and its
/// modification time.
fn snapshot_bytes(dir: &Path) -> Vec<(PathBuf, u64, u64, SystemTime)> {
    use std::hash::{Hash, Hasher};
    snapshot(dir)
        .into_iter()
        .map(|(p, len, at)| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            // An unreadable fixture file fails the test; an empty fallback
            // would hide a change.
            std::fs::read(&p)
                .unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
                .hash(&mut h);
            (p, h.finish(), len, at)
        })
        .collect()
}

// A full reading of a repository with a split index,
// an untracked cache and an fsmonitor setting, an upstream and a default
// branch to compare with (the history comparison opened the
// index too), leaves every file under .git byte-identical, with the same
// times; the facts that need the index say why they are not available,
// the others are read.
#[test]
fn split_index_and_caches_leave_the_git_folder_byte_identical() {
    let Some(fx) = Fx::new_or_skip("split_index_and_caches_leave_the_git_folder_byte_identical")
    else {
        return;
    };
    let m = Markers::new(&fx.base());
    let (_origin, r) = origin_and_clone(&fx);
    write(&r.join("a.txt"), "a\n");
    write(&r.join("b.txt"), "b\n");
    fx.commit_all(&r, "base");
    fx.git(&r, &["push", "-q", "origin", "main"]);
    write(&r.join("ahead.txt"), "ahead\n");
    fx.commit_all(&r, "ahead");
    write(&r.join("a.txt"), "changed\n");
    write(&r.join("s.txt"), "staged\n");
    fx.git(&r, &["add", "s.txt"]);
    write(&r.join("new.txt"), "new\n");
    age(&r.join("b.txt"));
    fx.git(&r, &["config", "core.splitIndex", "true"]);
    fx.git(&r, &["config", "core.untrackedCache", "true"]);
    fx.git(&r, &["update-index", "--split-index", "--untracked-cache"]);
    fx.git(&r, &["status", "--porcelain"]);
    fx.git(&r, &["config", "core.fsmonitor", &m.prog("fsmonitor")]);
    // Old times, so a freshened file shows.
    for (p, _, _) in snapshot(&r.join(".git")) {
        let f = std::fs::File::open(&p).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
    }
    let before = snapshot_bytes(&r.join(".git"));
    assert!(
        before.iter().any(|(p, ..)| p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("sharedindex.")),
        "the fixture has a split index"
    );

    let f = fx.reader().read(&r);

    assert_eq!(m.ran(), Vec::<String>::new());
    let after = snapshot_bytes(&r.join(".git"));
    let changed: Vec<_> = after.iter().filter(|e| !before.contains(e)).collect();
    assert!(changed.is_empty(), "the git folder changed: {changed:?}");
    assert_eq!(after.len(), before.len(), "files appeared or went away");
    for fact in [
        &f.staged,
        &f.unstaged,
        &f.untracked,
        &f.ahead_of_upstream,
        &f.since_default_base,
    ] {
        assert_eq!(fact.as_ref().err(), Some(&NotAvailable::SplitIndex));
    }
    assert!(matches!(f.head, Ok(Head::Branch { .. })), "{:?}", f.head);
    // The comparisons that need no index are read: refs, merge bases and
    // counts.
    for t in [&f.upstream, &f.default_branch] {
        let t = t.as_ref().unwrap();
        assert!(t.merge_base.is_ok(), "{:?}", t.merge_base);
        assert_eq!(
            *t.counts.as_ref().unwrap(),
            AheadBehind {
                ahead: 1,
                behind: 0
            }
        );
    }
}

/// Every file under dir with its length and modification time.
fn snapshot(dir: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let md = std::fs::symlink_metadata(e.path()).unwrap();
            if md.is_dir() {
                stack.push(e.path());
            } else {
                out.push((e.path(), md.len(), md.modified().unwrap()));
            }
        }
    }
    out.sort();
    out
}

// Requirement: reading every fact and file set of a repository whose config,
// attributes, hooks and embedded repository name programs everywhere starts
// none of them, writes nothing in the git folder, and still gives the facts.
#[test]
fn hostile_repository_starts_no_program() {
    let Some(fx) = Fx::new_or_skip("hostile_repository_starts_no_program") else {
        return;
    };
    let m = Markers::new(&fx.base());
    let w = hostile(&fx, &m);
    assert!(m.ran().is_empty(), "setup ran {:?}", m.ran());
    let before = snapshot(&w.join(".git"));

    let f = fx.reader().read(&w);

    assert_eq!(m.ran(), Vec::<String>::new(), "programs started by git");
    let after = snapshot(&w.join(".git"));
    let changed: Vec<_> = after.iter().filter(|e| !before.contains(e)).collect();
    assert!(changed.is_empty(), "the git folder changed: {changed:?}");
    assert_eq!(after.len(), before.len(), "files appeared or went away");
    // The facts were read, so every command that could start a program ran.
    assert_eq!(names(set(&f.staged)), ["staged.txt"]);
    assert_eq!(
        names(set(&f.unstaged)),
        ["a.txt"],
        "doc.md and data.bin only aged"
    );
    assert_eq!(names(set(&f.untracked)), ["new.txt"]);
    assert_eq!(
        names(set(&f.ahead_of_upstream)),
        [
            ".gitattributes",
            "a.txt",
            "data.bin",
            "doc.md",
            "signed.txt",
            "staged.txt"
        ]
    );
    assert_eq!(set(&f.since_default_base), set(&f.ahead_of_upstream));
    assert_eq!(
        f.upstream.as_ref().unwrap().counts,
        Ok(AheadBehind {
            ahead: 3,
            behind: 0
        })
    );
}

// Requirement: a partial clone whose promisor remote names a program as its
// transport (with protocol.ext.allow=always in its config) does not fetch the
// missing objects, so the program does not start; the facts that need them
// are not available.
#[test]
fn partial_clone_does_not_fetch_lazily() {
    let Some(fx) = Fx::new_or_skip("partial_clone_does_not_fetch_lazily") else {
        return;
    };
    let m = Markers::new(&fx.base());
    let seed = fx.repo("seed");
    fx.git(&seed, &["config", "uploadpack.allowFilter", "true"]);
    write(&seed.join("d/x.txt"), "1\n");
    fx.commit_all(&seed, "one");
    write(&seed.join("d/y.txt"), "2\n");
    fx.commit_all(&seed, "two");
    let url = format!("file://{}", seed.display());
    fx.git(
        &fx.base(),
        &[
            "clone",
            "-q",
            "--bare",
            "--filter=tree:0",
            &url,
            "partial.git",
        ],
    );
    let w = fx.base().join("partial");
    std::fs::create_dir_all(&w).unwrap();
    std::fs::rename(fx.base().join("partial.git"), w.join(".git")).unwrap();
    fx.git(&w, &["config", "core.bare", "false"]);
    let ext = format!("ext::{}", m.prog("lazy-fetch-transport"));
    fx.git(&w, &["config", "remote.origin.url", &ext]);
    fx.git(&w, &["config", "protocol.ext.allow", "always"]);

    let f = fx.reader().read(&w);
    assert_eq!(m.ran(), Vec::<String>::new());
    // diff-index --cached needs HEAD's tree, which is missing.
    assert!(f.staged.is_err(), "{:?}", f.staged);
    assert!(f.head.is_ok(), "{:?}", f.head);
}

// Requirement: git variables of the caller do not reach git: GIT_DIR and
// GIT_WORK_TREE do not redirect the reading, GIT_CONFIG_* and
// GIT_CONFIG_PARAMETERS add no program, GIT_EXTERNAL_DIFF, GIT_PAGER and
// GIT_TRACE take no effect.
#[test]
fn caller_git_variables_are_dropped() {
    let Some(fx) = Fx::new_or_skip("caller_git_variables_are_dropped") else {
        return;
    };
    let m = Markers::new(&fx.base());
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a\n");
    fx.commit_all(&r, "base");
    write(&r.join("a.txt"), "b\n");
    let decoy = fx.repo("decoy");
    write(&decoy.join("decoy.txt"), "d\n");
    let trace = fx.base().join("trace.log");
    let prog = m.prog("env-program");
    let v = |k: &str, val: &str| (OsString::from(k), OsString::from(val));
    let inherited = vec![
        (OsString::from("HOME"), fx.home.clone().into_os_string()),
        (OsString::from("PATH"), path_env()),
        v("GIT_DIR", decoy.join(".git").to_str().unwrap()),
        v("GIT_WORK_TREE", decoy.to_str().unwrap()),
        v("GIT_INDEX_FILE", decoy.join(".git/index").to_str().unwrap()),
        v("GIT_CONFIG_COUNT", "1"),
        v("GIT_CONFIG_KEY_0", "core.fsmonitor"),
        v("GIT_CONFIG_VALUE_0", &prog),
        v(
            "GIT_CONFIG_PARAMETERS",
            &format!("'core.fsmonitor'='{prog}'"),
        ),
        v("GIT_EXTERNAL_DIFF", &prog),
        v("GIT_PAGER", &prog),
        v("GIT_TRACE", trace.to_str().unwrap()),
    ];
    let reader = Reader::with_env(Some(&path_env()), inherited, Options::default()).unwrap();
    let f = reader.read(&r);
    assert_eq!(f.repo.as_ref().unwrap().top, r);
    assert_eq!(names(set(&f.unstaged)), ["a.txt"]);
    assert!(set(&f.untracked).files.is_empty());
    assert_eq!(m.ran(), Vec::<String>::new());
    assert!(!trace.exists(), "GIT_TRACE reached git");
}

// A git older than the floor (here a fake that says 2.44.0) is
// refused with one line that names the version needed; the floor itself is
// accepted.
#[test]
fn git_below_the_floor_is_refused_in_one_line() {
    let Some(fx) = Fx::new_or_skip("git_below_the_floor_is_refused_in_one_line") else {
        return;
    };
    let bin = fx.base().join("oldbin");
    std::fs::create_dir_all(&bin).unwrap();
    crate::testprog::write_program(&bin.join("git"), "#!/bin/sh\necho 'git version 2.44.0'\n");
    let e = Reader::with_env(Some(bin.as_os_str()), [], Options::default()).unwrap_err();
    assert!(matches!(e, LocateError::TooOld { .. }), "{e:?}");
    let line = e.to_string();
    assert!(
        line.starts_with("git hints need git 2.45 or newer"),
        "{line}"
    );
    assert!(line.contains("2.44.0") && !line.contains('\n'), "{line}");
    let ok = fx.base().join("okbin");
    std::fs::create_dir_all(&ok).unwrap();
    crate::testprog::write_program(&ok.join("git"), "#!/bin/sh\necho 'git version 2.45.0'\n");
    assert!(Reader::with_env(Some(ok.as_os_str()), [], Options::default()).is_ok());
}

// Every protection reaches every command. A fake git records the
// arguments and the environment of the first command of a reading; the
// expected settings are the list in the module docs, written out here, so
// removing any one of them (also those another layer backs up, which no
// behaviour test can tell apart) fails this test.
#[test]
fn every_command_gets_every_protection() {
    let Some(fx) = Fx::new_or_skip("every_command_gets_every_protection") else {
        return;
    };
    let bin = fx.base().join("fakebin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = fx.base().join("fake.log");
    crate::testprog::write_program(
        &bin.join("git"),
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = version ] && {{ echo 'git version 2.56.1'; exit 0; }}; done\n{{ printf 'ARGS:'; for a in \"$@\"; do printf ' %s' \"$a\"; done; echo; env; }} > '{}'\necho 'fatal: not a git repository' >&2\nexit 128\n",
            log.display()
        ),
    );
    let r = fx.repo("r");
    let reader = Reader::with_env(
        Some(bin.as_os_str()),
        [
            (OsString::from("HOME"), fx.home.clone().into_os_string()),
            (OsString::from("PATH"), {
                let mut p = bin.clone().into_os_string();
                p.push(":");
                p.push(path_env());
                p
            }),
            (OsString::from("CARGO_LEAK"), OsString::from("1")),
            (OsString::from("GIT_DIR"), OsString::from("/elsewhere")),
        ],
        Options::default(),
    )
    .unwrap();
    let f = reader.read(&r);
    assert!(f.repo.is_err());
    let text = std::fs::read_to_string(&log).unwrap();
    let args = text.lines().next().unwrap();
    assert!(
        args.starts_with(
            "ARGS: --no-pager --no-optional-locks --no-replace-objects --no-lazy-fetch rev-parse"
        ),
        "{args}"
    );
    let env: std::collections::BTreeMap<&str, &str> = text
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once('='))
        .collect();
    for (k, v) in [
        ("LC_ALL", "C"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_ALLOW_PROTOCOL", ""),
        ("GIT_PROTOCOL_FROM_USER", "0"),
        ("GIT_NO_REPLACE_OBJECTS", "1"),
    ] {
        assert_eq!(env.get(k), Some(&v), "{k} in {env:?}");
    }
    let count: usize = env["GIT_CONFIG_COUNT"].parse().unwrap();
    let config: Vec<(&str, &str)> = (0..count)
        .map(|i| {
            (
                env[format!("GIT_CONFIG_KEY_{i}").as_str()],
                env[format!("GIT_CONFIG_VALUE_{i}").as_str()],
            )
        })
        .collect();
    for want in [
        ("core.fsmonitor", ""),
        ("core.hooksPath", "/dev/null"),
        ("core.untrackedCache", "false"),
        ("protocol.allow", "never"),
        ("credential.helper", ""),
        ("submodule.recurse", "false"),
        ("log.showSignature", "false"),
        ("gc.auto", "0"),
        ("maintenance.auto", "false"),
    ] {
        assert!(config.contains(&want), "{want:?} not in {config:?}");
    }
    // Only HOME, PATH and the fixed settings: nothing inherited leaks.
    assert!(!env.keys().any(|k| k.starts_with("CARGO")), "{env:?}");
    assert!(!env.contains_key("GIT_DIR"), "{env:?}");
}

// Replacement refs (refs/replace) do not swap the commits read:
// HEAD's commit is the real one.
#[test]
fn replacement_refs_are_ignored() {
    let Some(fx) = Fx::new_or_skip("replacement_refs_are_ignored") else {
        return;
    };
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a\n");
    fx.commit_all(&r, "real");
    let real = String::from_utf8(fx.git(&r, &["rev-parse", "HEAD"])).unwrap();
    let real = real.trim().to_string();
    write(&r.join("a.txt"), "b\n");
    fx.commit_all(&r, "other");
    let other = String::from_utf8(fx.git(&r, &["rev-parse", "HEAD"])).unwrap();
    fx.git(&r, &["reset", "-q", "--hard", &real]);
    fx.git(&r, &["replace", &real, other.trim()]);
    let f = fx.reader().read(&r);
    match f.head {
        Ok(Head::Branch { oid, .. }) => assert_eq!(oid, real),
        h => panic!("{h:?}"),
    }
    assert!(set(&f.staged).files.is_empty(), "{:?}", f.staged);
}

// A project that is a submodule reads the submodule's own
// repository (not the superproject's) and says whose submodule it is.
#[test]
fn a_submodule_as_the_project() {
    let Some(fx) = Fx::new_or_skip("a_submodule_as_the_project") else {
        return;
    };
    let sub = fx.repo("sub");
    write(&sub.join("s.txt"), "s\n");
    fx.commit_all(&sub, "s");
    let sup = fx.repo("super");
    write(&sup.join("top.txt"), "t\n");
    fx.commit_all(&sup, "t");
    fx.git(
        &sup,
        &["submodule", "add", "-q", sub.to_str().unwrap(), "lib"],
    );
    fx.commit_all(&sup, "add lib");
    let lib = sup.join("lib");
    write(&lib.join("s.txt"), "changed\n");
    write(&sup.join("top.txt"), "changed\n");
    let f = fx.reader().read(&lib);
    let repo = f.repo.as_ref().unwrap();
    assert_eq!(repo.top, lib);
    assert_eq!(repo.submodule_of.as_deref(), Some(sup.as_path()));
    assert_eq!(names(set(&f.unstaged)), ["s.txt"]);
}

// Requirement: git is taken only from absolute PATH entries.
#[test]
fn git_only_from_absolute_path_entries() {
    let Some(fx) = Fx::new_or_skip("git_only_from_absolute_path_entries") else {
        return;
    };
    let bin = fx.base().join("relbin");
    std::fs::create_dir_all(&bin).unwrap();
    let real = runner::find_git(Some(&path_env())).unwrap();
    std::os::unix::fs::symlink(&real, bin.join("git")).unwrap();
    // The same folder, written relative to the current folder.
    let cwd = std::env::current_dir().unwrap();
    let mut rel = PathBuf::new();
    for _ in cwd.components().skip(1) {
        rel.push("..");
    }
    rel.push(bin.strip_prefix("/").unwrap());
    assert!(std::fs::metadata(rel.join("git")).is_ok());
    assert_eq!(runner::find_git(Some(rel.as_os_str())), None);
    assert!(matches!(
        Reader::with_env(Some(rel.as_os_str()), [], Options::default()),
        Err(LocateError::NotFound)
    ));
    assert_eq!(
        runner::find_git(Some(bin.as_os_str())),
        Some(bin.join("git"))
    );
    assert_eq!(
        runner::parse_version("git version 2.39.3 (Apple Git-146)"),
        Some((2, 39))
    );
    assert_eq!(runner::parse_version("git version 2.56.1\n"), Some((2, 56)));
}

/// A synthetic repository with 20,000 committed files in 200 folders and
/// 2,000 untracked files; prints the time of a full reading. Run with
/// `cargo test --release timing -- --ignored --nocapture`.
#[test]
#[ignore = "timing report, slow to set up"]
fn timing_on_a_large_repository() {
    let Some(fx) = Fx::new_or_skip("timing_on_a_large_repository") else {
        return;
    };
    let (_origin, w) = origin_and_clone(&fx);
    for d in 0..200 {
        for i in 0..100 {
            write(
                &w.join(format!("dir{d:03}/file{i:03}.txt")),
                &format!("{d} {i}\n"),
            );
        }
    }
    fx.commit_all(&w, "many");
    for i in 0..2000 {
        write(&w.join(format!("untracked/u{i:04}.txt")), "u\n");
    }
    for i in 0..50 {
        write(&w.join(format!("dir000/file{i:03}.txt")), "changed\n");
    }
    let reader = fx.reader();
    let _warm = reader.read(&w);
    let mut times = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let f = reader.read(&w);
        times.push(t.elapsed());
        assert_eq!(set(&f.untracked).total(), 2000);
        assert_eq!(set(&f.unstaged).total(), 50);
        assert_eq!(set(&f.ahead_of_upstream).total(), 20_000);
    }
    times.sort();
    println!(
        "full reading, 20,000 files, 2,000 untracked: {times:?} (median {:?})",
        times[2]
    );
    // All 20,000 tracked files with a new mtime (hash-object on every file).
    for d in 0..200 {
        for i in 0..100 {
            age(&w.join(format!("dir{d:03}/file{i:03}.txt")));
        }
    }
    let t = Instant::now();
    let f = reader.read(&w);
    println!(
        "same, every tracked file with a new mtime: {:?}",
        t.elapsed()
    );
    assert_eq!(set(&f.unstaged).total(), 50);
}

// Requirement (recipe "Send findings to a worktree"): every worktree git
// has registered for the repository is listed with its path and branch,
// wherever it lives; one whose folder is gone is marked prunable; the work
// tree the code folder is in is named as the top. A repository replaced
// since the grant lists nothing.
#[test]
fn worktrees_of_the_granted_repository() {
    let Some(fx) = Fx::new_or_skip("worktrees_of_the_granted_repository") else {
        return;
    };
    let m = fx.repo("m");
    fx.commit_all(&m, "base");
    let far = fx.base().join("elsewhere/worktrees/m");
    std::fs::create_dir_all(&far).unwrap();
    let fix = far.join("fix");
    fx.git(
        &m,
        &["worktree", "add", "-q", "-b", "fix", fix.to_str().unwrap()],
    );
    fx.git(&m, &["worktree", "add", "-q", "--detach", "../gone"]);
    std::fs::remove_dir_all(fx.base().join("gone")).unwrap();
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&m).unwrap());
    let w = fx
        .reader()
        .worktrees_granted(&grant, &Cancel::new())
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(w.top, m);
    // The main worktree first; git lists the linked ones in no set order.
    let mut list = w.list.clone();
    list[1..].sort_by(|a, b| a.path.cmp(&b.path));
    let gone = fx.base().join("gone");
    let paths: Vec<&Path> = list.iter().map(|t| t.path.as_path()).collect();
    assert_eq!(paths, [m.as_path(), fix.as_path(), &gone]);
    assert_eq!(
        list[0].branch.as_deref(),
        Some(OsStr::new("refs/heads/main"))
    );
    assert_eq!(
        list[1].branch.as_deref(),
        Some(OsStr::new("refs/heads/fix"))
    );
    assert!(list[2].detached && list[2].branch.is_none());
    assert_eq!(
        list.iter()
            .map(|t| t.prunable.is_some())
            .collect::<Vec<_>>(),
        [false, false, true]
    );
    assert!(list.iter().all(|t| !t.bare));

    // From the linked one: the same worktrees, its own folder as the top.
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&fix).unwrap());
    let w = fx
        .reader()
        .worktrees_granted(&grant, &Cancel::new())
        .unwrap();
    assert_eq!(w.top, fix);
    assert_eq!(w.list.len(), 3);

    // Replaced after the grant: refused before git runs.
    let grant = crate::trust::TrustEntry::granted(&crate::trust::resolve(&m).unwrap());
    std::fs::rename(m.join(".git"), fx.base().join("old.git")).unwrap();
    fx.git(&m, &["init", "-q"]);
    let e = fx
        .reader()
        .worktrees_granted(&grant, &Cancel::new())
        .unwrap_err();
    assert!(
        matches!(
            e,
            NotAvailable::NotTheTrustedRepository {
                part: "git folder",
                ..
            }
        ),
        "{e:?}"
    );
}
