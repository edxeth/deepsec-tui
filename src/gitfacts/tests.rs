//! Tests with disposable repositories in temp folders. Setup uses the system
//! git with an isolated HOME and no system config; the reader under test gets
//! the same HOME, so the developer's own git config never takes part.

use super::*;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::SystemTime;

struct Fx {
    tmp: tempfile::TempDir,
    home: PathBuf,
}

fn path_env() -> OsString {
    std::env::var_os("PATH").expect("PATH is set")
}

impl Fx {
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
    let r = fx.repo("r");
    write(&r.join("a.txt"), "a\n");
    fx.commit_all(&r, "base");
    write(&r.join("b.txt"), "b\n");
    let f = fx.reader().read(&r);
    assert_eq!(f.upstream, Err(NotAvailable::NoUpstream));
    assert_eq!(f.default_branch, Err(NotAvailable::NoOrigin));
    assert_eq!(f.since_default_base, Err(NotAvailable::NoOrigin));
    assert_eq!(names(set(&f.untracked)), ["b.txt"]);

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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\ntouch '{}/{name}'\nexec cat\n",
                self.dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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
    let fx = Fx::new();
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

// Requirement: git is taken only from absolute PATH entries.
#[test]
fn git_only_from_absolute_path_entries() {
    let fx = Fx::new();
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
    let fx = Fx::new();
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
