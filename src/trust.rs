//! Projects the user trusts with git: a small store of trusted project roots.
//! No UI.
//!
//! Git hints run git in a project's root folder, and git reads that
//! repository's configuration (git(1), SECURITY: running git in a repository
//! you do not trust is unsafe). So the app reads git facts only for a project
//! the user trusted once; this module remembers that choice.
//!
//! Storage: one JSON file, [FILE_NAME], in the tool's config directory
//! (`$XDG_CONFIG_HOME/deepsec-tui/`, else `~/.config/deepsec-tui/`; see
//! [default_dir]). The directory is a parameter of [TrustStore::new] so tests
//! use a temp directory.
//!
//! Invariants (the same as the presets store, `crate::presets`):
//! - The file carries `"version"`. Only [FORMAT_VERSION] is read. A file with a
//!   higher version, or one that does not parse, is never overwritten: every
//!   operation fails with [TrustError::TooNew] or [TrustError::Corrupt].
//! - Writes are atomic (a temp file in the same directory, then rename), the
//!   file has mode 0600 and the directory 0700 when created.
//! - Every change is a read-modify-write of the file as it is at that moment,
//!   under an exclusive `flock` on [LOCK_NAME] in the same directory, waited
//!   for at most [LOCK_WAIT]; two handles, threads or processes never erase
//!   each other's writes. Reads take no lock (the rename is atomic) and always
//!   read the file, so a handle never answers from a stale copy.
//! - JSON fields this version does not know are kept on rewrite.
//!
//! # What trust is bound to
//!
//! An entry holds the canonical absolute path of the project root and the
//! identity of the git folder that git would use there ([RepoIdentity]): its
//! canonical path, device, inode and, where the file system records one, its
//! creation time. [TrustStore::check] recomputes the identity and answers
//! [TrustState::RepositoryChanged] when it differs, so a different repository
//! placed at the same path is not trusted silently.
//!
//! Why the git folder and not the `.git` entry: in a linked work tree or a
//! submodule `.git` is a small file naming the git folder elsewhere; editing
//! that file in place keeps its inode but points git at another repository.
//! The folder it resolves to changes then. Why also the creation time: a
//! repository deleted and replaced by a new one can get the same inode
//! number back (inode reuse is common on ext4); the creation time (statx
//! birth time on Linux, birthtime on macOS) then differs. Where the file system
//! records no creation time the binding is the path, device and inode only.
//!
//! The git folder is found as git finds it, without running git: from the
//! project root upwards, the first folder with a `.git` folder that looks like
//! a git folder (HEAD, objects and refs, or commondir), or a `.git` file
//! (`gitdir: <path>`), or that is itself a git folder (bare, or inside .git);
//! stopping at a file system boundary, as git does by default. A folder with no
//! repository is bound to "no repository": a repository created there later
//! is a change too.
//!
//! What the binding does not cover: changes inside the trusted repository
//! (its config, hooks or attributes) after the user trusted it; and the moment
//! between [TrustStore::check] and the git commands that follow it.

use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// File name of the store inside its directory.
pub const FILE_NAME: &str = "trusted.json";
/// The lock file next to [FILE_NAME].
pub const LOCK_NAME: &str = ".trusted.lock";
/// The longest a change waits for the lock before [TrustError::Busy].
pub const LOCK_WAIT: Duration = Duration::from_secs(1);
/// The only format version this code reads and writes.
pub const FORMAT_VERSION: u64 = 1;

/// The git folder a trust entry is bound to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoIdentity {
    /// Canonical path of the git folder.
    pub git_dir: String,
    pub dev: u64,
    pub ino: u64,
    /// Creation time as [seconds, nanoseconds] since the epoch, when the file
    /// system records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub born: Option<(u64, u32)>,
}

/// One trusted project root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustEntry {
    /// Canonical absolute path of the project root.
    pub root: String,
    /// The git folder at the time of trust; None when there was none.
    pub repo: Option<RepoIdentity>,
    /// When the user trusted it (seconds since the epoch).
    pub trusted_at: u64,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl TrustEntry {
    /// The project root as a path.
    pub fn root(&self) -> &Path {
        Path::new(&self.root)
    }
}

/// The answer of [TrustStore::check].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustState {
    Trusted(TrustEntry),
    NotTrusted,
    /// The path is trusted, but the repository there is not the one that was
    /// trusted (or one appeared or went away). Ask again.
    RepositoryChanged {
        trusted: Option<RepoIdentity>,
        now: Option<RepoIdentity>,
    },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreFile {
    version: u64,
    #[serde(default)]
    trusted: Vec<TrustEntry>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// Errors of the trust store. Each names the file or path it is about.
#[derive(Debug)]
pub enum TrustError {
    /// Neither XDG_CONFIG_HOME (absolute) nor HOME is set.
    NoConfigDir,
    Io {
        op: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// The file does not parse as a version-1 store. It was left untouched.
    Corrupt { path: PathBuf, detail: String },
    /// The file was written by a newer deepsec-tui. It was left untouched.
    TooNew { path: PathBuf, version: u64 },
    /// A path that is not valid UTF-8 cannot be stored in JSON.
    NonUtf8Path(PathBuf),
    /// Another writer held the lock for longer than [LOCK_WAIT]; nothing was
    /// written.
    Busy { path: PathBuf },
}

impl fmt::Display for TrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrustError::NoConfigDir => write!(
                f,
                "cannot locate the config directory: neither XDG_CONFIG_HOME (absolute) nor HOME is set"
            ),
            TrustError::Io { op, path, source } => write!(f, "{op} {}: {source}", path.display()),
            TrustError::Corrupt { path, detail } => write!(
                f,
                "trusted projects file {} is not valid ({detail}); it was left untouched",
                path.display()
            ),
            TrustError::TooNew { path, version } => write!(
                f,
                "trusted projects file {} has version {version}, newer than the supported version {FORMAT_VERSION}; it was left untouched (update deepsec-tui)",
                path.display()
            ),
            TrustError::NonUtf8Path(p) => write!(
                f,
                "path {} is not valid UTF-8 and cannot be remembered",
                p.display()
            ),
            TrustError::Busy { path } => write!(
                f,
                "the trusted projects are being changed by another deepsec-tui (lock {} held for over {} ms); nothing was saved, try again",
                path.display(),
                LOCK_WAIT.as_millis()
            ),
        }
    }
}

impl std::error::Error for TrustError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TrustError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn io_err(op: &'static str, path: &Path) -> impl FnOnce(io::Error) -> TrustError {
    let path = path.to_path_buf();
    move |source| TrustError::Io { op, path, source }
}

/// The store directory from the process environment (the presets' rule).
pub fn default_dir() -> Result<PathBuf, TrustError> {
    crate::presets::config_dir_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
    .ok_or(TrustError::NoConfigDir)
}

/// The trust store bound to its directory. Holds no copy of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustStore {
    dir: PathBuf,
}

impl TrustStore {
    /// A store in dir. Nothing is read or created until the first operation.
    pub fn new(dir: &Path) -> TrustStore {
        TrustStore {
            dir: dir.to_path_buf(),
        }
    }

    /// Full path of the store file.
    pub fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    /// Whether root is trusted, and still holds the same repository.
    pub fn check(&self, root: &Path) -> Result<TrustState, TrustError> {
        let canonical = fs::canonicalize(root).map_err(io_err("resolve", root))?;
        let key = utf8(&canonical)?;
        let data = read_store(&self.path())?.unwrap_or_default();
        let Some(entry) = data.trusted.into_iter().find(|e| e.root == key) else {
            return Ok(TrustState::NotTrusted);
        };
        let now = repository_identity(&canonical)?;
        if now == entry.repo {
            Ok(TrustState::Trusted(entry))
        } else {
            Ok(TrustState::RepositoryChanged {
                trusted: entry.repo,
                now,
            })
        }
    }

    /// [TrustStore::check] answered Trusted.
    pub fn is_trusted(&self, root: &Path) -> Result<bool, TrustError> {
        Ok(matches!(self.check(root)?, TrustState::Trusted(_)))
    }

    /// Trust root with the repository it holds now (replacing an earlier
    /// entry for the same path).
    pub fn trust(&self, root: &Path) -> Result<TrustEntry, TrustError> {
        let canonical = fs::canonicalize(root).map_err(io_err("resolve", root))?;
        let key = utf8(&canonical)?.to_string();
        let repo = repository_identity(&canonical)?;
        let entry = TrustEntry {
            root: key.clone(),
            repo,
            trusted_at: crate::presets::now_unix(),
            extra: Map::new(),
        };
        let new = entry.clone();
        self.mutate(move |data| {
            match data.trusted.iter_mut().find(|e| e.root == key) {
                Some(e) => {
                    e.repo = new.repo;
                    e.trusted_at = new.trusted_at;
                }
                None => data.trusted.push(new),
            }
            true
        })?;
        Ok(entry)
    }

    /// Forget root: its canonical path, or the path as given when it no
    /// longer resolves (a folder that was deleted). Ok(false) when it was not
    /// trusted.
    pub fn forget(&self, root: &Path) -> Result<bool, TrustError> {
        let path = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let key = utf8(&path)?.to_string();
        let mut removed = false;
        self.mutate(|data| {
            let before = data.trusted.len();
            data.trusted.retain(|e| e.root != key);
            removed = data.trusted.len() != before;
            removed
        })?;
        Ok(removed)
    }

    /// Every trusted root, in the order they were first trusted.
    pub fn list(&self) -> Result<Vec<TrustEntry>, TrustError> {
        Ok(read_store(&self.path())?.unwrap_or_default().trusted)
    }

    /// Under the lock: read the file as it is now, apply op, and write the
    /// result when op says it changed something.
    fn mutate<F>(&self, op: F) -> Result<(), TrustError>
    where
        F: FnOnce(&mut StoreFile) -> bool,
    {
        let path = self.path();
        let _lock = DirLock::acquire(&self.dir)?;
        let mut data = read_store(&path)?.unwrap_or(StoreFile {
            version: FORMAT_VERSION,
            ..StoreFile::default()
        });
        if !op(&mut data) {
            return Ok(());
        }
        let mut text = serde_json::to_string_pretty(&data).map_err(|e| TrustError::Corrupt {
            path: path.clone(),
            detail: format!("serialize: {e}"),
        })?;
        text.push('\n');
        write_atomic(&self.dir, &path, text.as_bytes())
    }
}

fn utf8(p: &Path) -> Result<&str, TrustError> {
    p.to_str()
        .ok_or_else(|| TrustError::NonUtf8Path(p.to_path_buf()))
}

/// The git folder git would use for root, found without running git (see
/// the module documentation), or None when there is no repository.
pub fn repository_identity(root: &Path) -> Result<Option<RepoIdentity>, TrustError> {
    let start = fs::canonicalize(root).map_err(io_err("resolve", root))?;
    let dev = fs::metadata(&start).map_err(io_err("stat", &start))?.dev();
    let mut dir = start.as_path();
    loop {
        let dotgit = dir.join(".git");
        match fs::metadata(&dotgit) {
            Ok(md) if md.is_dir() && looks_like_git_dir(&dotgit) => {
                return identity_of(&dotgit).map(Some);
            }
            Ok(md) if md.is_file() => {
                let target = read_gitfile(&dotgit)?;
                return identity_of(&dir.join(target)).map(Some);
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err("stat", &dotgit)(e)),
        }
        if looks_like_git_dir(dir) {
            return identity_of(dir).map(Some);
        }
        let Some(parent) = dir.parent() else {
            return Ok(None);
        };
        // git does not cross into another file system by default.
        if fs::metadata(parent).map_err(io_err("stat", parent))?.dev() != dev {
            return Ok(None);
        }
        dir = parent;
    }
}

fn looks_like_git_dir(d: &Path) -> bool {
    d.join("HEAD").is_file()
        && (d.join("commondir").is_file()
            || (d.join("objects").is_dir() && d.join("refs").is_dir()))
}

/// The path in a `.git` file: `gitdir: <path>`.
fn read_gitfile(file: &Path) -> Result<PathBuf, TrustError> {
    let mut text = String::new();
    fs::File::open(file)
        .and_then(|f| f.take(4096).read_to_string(&mut text))
        .map_err(io_err("read", file))?;
    let target = text
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("gitdir: "))
        .map(str::trim_end)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            io_err("read", file)(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a gitdir file",
            ))
        })?;
    Ok(PathBuf::from(target))
}

fn identity_of(git_dir: &Path) -> Result<RepoIdentity, TrustError> {
    let canonical = fs::canonicalize(git_dir).map_err(io_err("resolve", git_dir))?;
    let md = fs::metadata(&canonical).map_err(io_err("stat", &canonical))?;
    let born = md
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()));
    Ok(RepoIdentity {
        git_dir: utf8(&canonical)?.to_string(),
        dev: md.dev(),
        ino: md.ino(),
        born,
    })
}

/// Parse the file at path. Ok(None) when it does not exist.
fn read_store(path: &Path) -> Result<Option<StoreFile>, TrustError> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            return Err(TrustError::Corrupt {
                path: path.to_path_buf(),
                detail: "not UTF-8".into(),
            });
        }
        Err(e) => return Err(io_err("read", path)(e)),
    };
    let corrupt = |detail: String| TrustError::Corrupt {
        path: path.to_path_buf(),
        detail,
    };
    let value: Value = serde_json::from_str(&text).map_err(|e| corrupt(e.to_string()))?;
    let version = value
        .get("version")
        .ok_or_else(|| corrupt("no \"version\" field".into()))?
        .as_u64()
        .ok_or_else(|| corrupt("\"version\" is not a non-negative integer".into()))?;
    if version > FORMAT_VERSION {
        return Err(TrustError::TooNew {
            path: path.to_path_buf(),
            version,
        });
    }
    if version != FORMAT_VERSION {
        return Err(corrupt(format!("unsupported version {version}")));
    }
    let data: StoreFile = serde_json::from_value(value).map_err(|e| corrupt(e.to_string()))?;
    let mut seen = std::collections::BTreeSet::new();
    for e in &data.trusted {
        if !seen.insert(&e.root) {
            return Err(corrupt(format!("{:?} is listed twice", e.root)));
        }
    }
    Ok(Some(data))
}

/// An exclusive flock on [LOCK_NAME], held until drop. The lock file stays.
struct DirLock {
    _file: fs::File,
}

impl DirLock {
    fn acquire(dir: &Path) -> Result<DirLock, TrustError> {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        let path = dir.join(LOCK_NAME);
        create_dir(dir).map_err(io_err("create directory", dir))?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(io_err("open lock file", &path))?;
        let deadline = std::time::Instant::now() + LOCK_WAIT;
        loop {
            // SAFETY: flock on a file descriptor this function owns; no memory
            // is passed.
            let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if r == 0 {
                break;
            }
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(code) if code == libc::EWOULDBLOCK => {
                    if std::time::Instant::now() >= deadline {
                        return Err(TrustError::Busy { path });
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => return Err(io_err("lock", &path)(e)),
            }
        }
        Ok(DirLock { _file: file })
    }
}

/// Write bytes to a fresh temp file (mode 0600) in dir, then rename it over
/// path and sync the directory.
fn write_atomic(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), TrustError> {
    use std::os::unix::fs::OpenOptionsExt;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    create_dir(dir).map_err(io_err("create directory", dir))?;
    let tmp = dir.join(format!(
        ".{FILE_NAME}.tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(io_err("create", &tmp))?;
        file.write_all(bytes).map_err(io_err("write", &tmp))?;
        file.sync_all().map_err(io_err("sync", &tmp))?;
        drop(file);
        fs::rename(&tmp, path).map_err(io_err("rename into place", path))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(io_err("sync directory", dir))
}

fn create_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Fx {
        _tmp: tempfile::TempDir,
        base: PathBuf,
    }

    impl Fx {
        fn new() -> Fx {
            let tmp = tempfile::TempDir::new().unwrap();
            let base = fs::canonicalize(tmp.path()).unwrap();
            Fx { _tmp: tmp, base }
        }

        fn store(&self) -> TrustStore {
            TrustStore::new(&self.base.join("config"))
        }

        fn folder(&self, name: &str) -> PathBuf {
            let p = self.base.join(name);
            fs::create_dir_all(&p).unwrap();
            p
        }
    }

    /// A folder laid out as a git folder (no git needed).
    fn fake_git_dir(d: &Path) {
        fs::create_dir_all(d.join("objects")).unwrap();
        fs::create_dir_all(d.join("refs")).unwrap();
        fs::write(d.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    fn state_name(s: &TrustState) -> &'static str {
        match s {
            TrustState::Trusted(_) => "trusted",
            TrustState::NotTrusted => "not trusted",
            TrustState::RepositoryChanged { .. } => "changed",
        }
    }

    // Requirement: trust, is trusted, list and forget, for a folder with and
    // one without a repository; trust is by canonical path.
    #[test]
    fn trust_check_list_forget() {
        let fx = Fx::new();
        let s = fx.store();
        let plain = fx.folder("plain");
        let repo = fx.folder("repo");
        fake_git_dir(&repo.join(".git"));
        assert!(!s.is_trusted(&plain).unwrap());
        assert!(s.list().unwrap().is_empty());

        let e = s.trust(&plain).unwrap();
        assert_eq!(e.repo, None);
        let e = s.trust(&repo.join(".").join("..").join("repo")).unwrap();
        assert_eq!(e.root(), repo);
        assert_eq!(
            e.repo.as_ref().unwrap().git_dir,
            repo.join(".git").to_str().unwrap()
        );
        assert!(s.is_trusted(&plain).unwrap());
        assert!(s.is_trusted(&repo).unwrap());
        let roots: Vec<PathBuf> = s
            .list()
            .unwrap()
            .iter()
            .map(|e| e.root().to_path_buf())
            .collect();
        assert_eq!(roots, [plain.clone(), repo.clone()]);

        assert!(s.forget(&plain).unwrap());
        assert!(!s.forget(&plain).unwrap());
        assert!(!s.is_trusted(&plain).unwrap());
        assert!(s.is_trusted(&repo).unwrap());
    }

    // Requirement: a different repository at the same path is not trusted
    // silently: replaced git folder, an edited .git file, a repository that
    // appears in a folder trusted without one.
    #[test]
    fn a_different_repository_at_the_same_path_is_not_trusted() {
        let fx = Fx::new();
        let s = fx.store();
        let repo = fx.folder("repo");
        fake_git_dir(&repo.join(".git"));
        s.trust(&repo).unwrap();
        // Replace the repository: a new git folder moved into place.
        let other = fx.folder("other.git");
        fake_git_dir(&other);
        fs::rename(repo.join(".git"), fx.base.join("old.git")).unwrap();
        fs::rename(&other, repo.join(".git")).unwrap();
        assert_eq!(state_name(&s.check(&repo).unwrap()), "changed");
        s.trust(&repo).unwrap();
        assert_eq!(state_name(&s.check(&repo).unwrap()), "trusted");

        // A linked work tree whose .git file is edited to name another
        // repository (same file, same inode).
        let wt = fx.folder("wt");
        let a = fx.folder("a.git");
        let b = fx.folder("b.git");
        fake_git_dir(&a);
        fake_git_dir(&b);
        fs::write(wt.join(".git"), format!("gitdir: {}\n", a.display())).unwrap();
        s.trust(&wt).unwrap();
        assert_eq!(state_name(&s.check(&wt).unwrap()), "trusted");
        let mut f = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(wt.join(".git"))
            .unwrap();
        writeln!(f, "gitdir: ../b.git").unwrap();
        drop(f);
        assert_eq!(state_name(&s.check(&wt).unwrap()), "changed");

        // No repository when trusted, one now.
        let plain = fx.folder("plain");
        s.trust(&plain).unwrap();
        fake_git_dir(&plain.join(".git"));
        assert_eq!(
            s.check(&plain).unwrap(),
            TrustState::RepositoryChanged {
                trusted: None,
                now: Some(repository_identity(&plain).unwrap().unwrap())
            }
        );
    }

    // Requirement: a project in a sub-folder is bound to the repository that
    // contains it; a symlink that later points elsewhere is not trusted.
    #[test]
    fn subfolder_and_symlink() {
        let fx = Fx::new();
        let s = fx.store();
        let repo = fx.folder("repo");
        fake_git_dir(&repo.join(".git"));
        let app = fx.folder("repo/packages/app");
        let id = repository_identity(&app).unwrap().unwrap();
        assert_eq!(id.git_dir, repo.join(".git").to_str().unwrap());

        let link = fx.base.join("link");
        std::os::unix::fs::symlink(&app, &link).unwrap();
        s.trust(&link).unwrap();
        assert!(s.is_trusted(&app).unwrap());
        let elsewhere = fx.folder("elsewhere");
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        assert!(!s.is_trusted(&link).unwrap());
    }

    // Requirement: a file that does not parse, or has a higher version, gives
    // a typed error on every operation and is never overwritten.
    #[test]
    fn corrupt_or_newer_file_is_left_untouched() {
        let fx = Fx::new();
        let s = fx.store();
        let p = fx.folder("p");
        fs::create_dir_all(fx.base.join("config")).unwrap();
        for (text, newer) in [
            ("{not json", false),
            ("{\"trusted\": []}", false),
            ("{\"version\": 2, \"trusted\": []}", true),
        ] {
            fs::write(s.path(), text).unwrap();
            let errors = [
                s.check(&p).unwrap_err(),
                s.trust(&p).unwrap_err(),
                s.forget(&p).unwrap_err(),
                s.list().unwrap_err(),
            ];
            for e in errors {
                match (&e, newer) {
                    (TrustError::TooNew { version: 2, .. }, true) => {}
                    (TrustError::Corrupt { .. }, false) => {}
                    _ => panic!("{text}: {e:?}"),
                }
            }
            assert_eq!(fs::read_to_string(s.path()).unwrap(), text);
        }
    }

    // Requirement: two handles writing in turn (and at the same time) never
    // erase each other's entries; each sees the other's writes at once.
    #[test]
    fn two_handles_write_in_turn() {
        let fx = Fx::new();
        let a = fx.store();
        let b = fx.store();
        let x = fx.folder("x");
        let y = fx.folder("y");
        a.trust(&x).unwrap();
        b.trust(&y).unwrap();
        assert!(b.is_trusted(&x).unwrap());
        a.forget(&x).unwrap();
        assert!(!b.is_trusted(&x).unwrap());
        assert!(a.is_trusted(&y).unwrap());

        let folders: Vec<PathBuf> = (0..40).map(|i| fx.folder(&format!("f{i}"))).collect();
        std::thread::scope(|scope| {
            for (i, chunk) in folders.chunks(20).enumerate() {
                let store = if i == 0 { a.clone() } else { b.clone() };
                scope.spawn(move || {
                    for f in chunk {
                        store.trust(f).unwrap();
                    }
                });
            }
        });
        assert_eq!(a.list().unwrap().len(), 41);
    }

    // Requirement: the file has mode 0600 and no temp file stays behind; the
    // version field is written; unknown fields survive a rewrite.
    #[test]
    fn private_atomic_file_keeps_unknown_fields() {
        let fx = Fx::new();
        let s = fx.store();
        let p = fx.folder("p");
        s.trust(&p).unwrap();
        let mode = fs::metadata(s.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let names: Vec<String> = fs::read_dir(fx.base.join("config"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let mut names = names;
        names.sort();
        assert_eq!(names, [LOCK_NAME, FILE_NAME]);
        let v: Value = serde_json::from_str(&fs::read_to_string(s.path()).unwrap()).unwrap();
        assert_eq!(v["version"], 1);

        let mut v = v;
        v["future"] = Value::from("kept");
        v["trusted"][0]["note"] = Value::from("kept too");
        fs::write(s.path(), v.to_string()).unwrap();
        let q = fx.folder("q");
        s.trust(&q).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(s.path()).unwrap()).unwrap();
        assert_eq!(v["future"], "kept");
        assert_eq!(v["trusted"][0]["note"], "kept too");
    }

    // Requirement: a held lock gives Busy within the bound, writing nothing.
    #[test]
    fn held_lock_is_busy() {
        use std::os::unix::io::AsRawFd;
        let fx = Fx::new();
        let s = fx.store();
        let p = fx.folder("p");
        s.trust(&p).unwrap();
        let before = fs::read_to_string(s.path()).unwrap();
        let lock = fs::File::open(fx.base.join("config").join(LOCK_NAME)).unwrap();
        // SAFETY: flock on a descriptor this test owns.
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
        let started = std::time::Instant::now();
        assert!(matches!(s.forget(&p), Err(TrustError::Busy { .. })));
        assert!(started.elapsed() < LOCK_WAIT * 3);
        assert_eq!(fs::read_to_string(s.path()).unwrap(), before);
    }

    // Requirement: a path that is not UTF-8 gives a typed error.
    #[test]
    fn non_utf8_path_is_refused() {
        use std::os::unix::ffi::OsStrExt;
        let fx = Fx::new();
        let p = fx.base.join(std::ffi::OsStr::from_bytes(b"bad\xff"));
        fs::create_dir_all(&p).unwrap();
        assert!(matches!(
            fx.store().trust(&p),
            Err(TrustError::NonUtf8Path(_))
        ));
    }
}
