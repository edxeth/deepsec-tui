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
//! [default_dir]; HOME and XDG_CONFIG_HOME count only when absolute). The
//! directory is a parameter of [TrustStore::new] so tests use a temp
//! directory; it must be absolute, and each operation resolves it once: a
//! directory that is a symbolic link (home-manager, stow, a manual link) is
//! used as the directory it names, and the owner and mode rules (this
//! user's, writable by nobody else) apply to that directory and the file.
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
//! The git folder is found as git finds it (git's setup.c), without running
//! git: from the project root upwards, stopping at a file system boundary as
//! git does by default. In each folder: a `.git` file names the git folder
//! (`gitdir: <path>`, the whole file up to 1 MiB, only trailing CR and LF
//! removed, relative to the file's folder); a `.git` folder is used when it
//! is a git folder (a HEAD git accepts: a symlink into refs/, `ref: refs/…`
//! or an object name; objects and refs in its common folder); else the
//! folder itself when it is a git folder (bare). A folder with no repository
//! is bound to "no repository": a repository created there later is a
//! change too.
//!
//! The rules, case by case:
//! - **Trust is given to what was shown.** The dialog resolves the folder
//!   and its repository when it opens ([resolve], a [Shown]) and shows them;
//!   saving ([TrustStore::trust_shown]) resolves both again under the lock
//!   and stores nothing ([TrustError::NotAsShown]) when either differs.
//! - **Linked work tree.** Bound to its private git folder and to the
//!   common folder its `commondir` names (shared configuration, refs,
//!   objects, hooks): replacing either is a change. The dialog shows the
//!   common folder when it differs.
//! - **`.git` file** (work tree, submodule, `--separate-git-dir`): bound to
//!   the folder it names; editing it to name another folder is a change.
//! - **Submodule as the project:** bound to its own git folder
//!   (`<superproject>/.git/modules/<name>`), not the superproject's.
//! - **Moved repository:** trust is by canonical path, so the new path is
//!   not trusted; the old entry stays until forgotten.
//! - **Project in a sub-folder of a repository:** bound to the repository
//!   that contains it (git finds the same).
//! - **Two projects in one repository:** each folder is its own entry;
//!   trusting one does not trust the other or the repository's top.
//! - **Anything unclear fails closed:** a `.git` that is neither a git
//!   folder nor a valid `.git` file, a HEAD that is not a ref or an object
//!   name, a FIFO or device where a file should be (never opened blocking):
//!   an error, so hints stay off. (git itself would skip a broken `.git`
//!   folder and use a repository higher up, which the user was not shown.)
//!
//! What the binding does not cover: changes inside the trusted repository
//! (its config, hooks or attributes) after the user trusted it; and the moment
//! between [TrustStore::check] and the git commands that follow it (the
//! git reader compares the folders git reports with this binding,
//! `crate::gitfacts`).

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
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
    /// The common git folder (shared configuration, refs, objects and
    /// hooks) when it is not git_dir: a linked work tree's main git folder.
    /// Absent for an ordinary repository, so entries written before this
    /// field existed still match an ordinary repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub common: Option<Box<RepoIdentity>>,
}

impl RepoIdentity {
    /// The common git folder: `common`'s path, else git_dir.
    pub fn common_dir(&self) -> &str {
        self.common.as_ref().map_or(&self.git_dir, |c| &c.git_dir)
    }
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
    /// The entry saving shown would store (tests of the git reader grant a
    /// folder as it is now).
    #[cfg(test)]
    pub(crate) fn granted(shown: &Shown) -> TrustEntry {
        TrustEntry {
            root: shown.root.to_string_lossy().into_owned(),
            repo: shown.repo.clone(),
            trusted_at: 0,
            extra: Map::new(),
        }
    }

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
    /// Neither XDG_CONFIG_HOME nor HOME is an absolute folder.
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
    /// The folder, or the repository in it, is no longer the one the user
    /// was shown when they confirmed; nothing was written.
    NotAsShown { root: PathBuf },
}

impl fmt::Display for TrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrustError::NoConfigDir => write!(
                f,
                "cannot locate the config directory: XDG_CONFIG_HOME is not an absolute folder and HOME is not an absolute folder (unset or relative)"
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
            TrustError::NotAsShown { root } => write!(
                f,
                "the repository in {} is not the one shown when you confirmed, so nothing was saved; open the dialog again to see what is there now",
                root.display()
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

/// What the trust dialog shows and what saving trust stores: the folder
/// as given, its canonical path and the repository identity found there
/// when the dialog opened ([resolve]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The path the dialog was opened for, as given.
    pub given: PathBuf,
    /// Its canonical path (the key of the entry).
    pub root: PathBuf,
    /// The git folder git would use there (with its common folder), or
    /// None when there is no repository.
    pub repo: Option<RepoIdentity>,
}

/// Resolve a code folder for the trust dialog: canonical path and
/// repository identity, read now. Fails closed on anything git itself
/// would refuse or that this module cannot pin (see the module docs).
pub fn resolve(root: &Path) -> Result<Shown, TrustError> {
    let canonical = fs::canonicalize(root).map_err(io_err("resolve", root))?;
    utf8(&canonical)?;
    let repo = repository_identity(&canonical)?;
    Ok(Shown {
        given: root.to_path_buf(),
        root: canonical,
        repo,
    })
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

    /// The store's folder, resolved once per operation: a folder that is a
    /// symbolic link (home-manager, stow, a manual link) is used as the
    /// folder it names, and the owner and mode rules apply to that folder.
    /// A folder that does not exist yet is used as given when absolute (it
    /// is created at the first write); a relative one is refused, so the
    /// store never lands in the current folder.
    fn resolved_dir(&self) -> Result<PathBuf, TrustError> {
        if !self.dir.is_absolute() {
            return Err(io_err("use", &self.dir)(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the folder of the trusted projects must be an absolute path",
            )));
        }
        match fs::canonicalize(&self.dir) {
            Ok(d) => Ok(d),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(self.dir.clone()),
            Err(e) => Err(io_err("resolve", &self.dir)(e)),
        }
    }

    /// Whether root is trusted, and still holds the same repository.
    pub fn check(&self, root: &Path) -> Result<TrustState, TrustError> {
        let canonical = fs::canonicalize(root).map_err(io_err("resolve", root))?;
        let key = utf8(&canonical)?;
        let data = read_store(&self.resolved_dir()?.join(FILE_NAME))?.unwrap_or_default();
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
    /// entry for the same path). The UI uses [TrustStore::trust_shown].
    pub fn trust(&self, root: &Path) -> Result<TrustEntry, TrustError> {
        self.trust_shown(&resolve(root)?)
    }

    /// Trust exactly what the user was shown: the folder and repository are
    /// resolved again, under the store's lock, and when either differs from
    /// shown nothing is stored ([TrustError::NotAsShown]).
    pub fn trust_shown(&self, shown: &Shown) -> Result<TrustEntry, TrustError> {
        let key = utf8(&shown.root)?.to_string();
        let repo = shown.repo.clone();
        let mut changed = false;
        let mut failed = None;
        let entry = TrustEntry {
            root: key.clone(),
            repo,
            trusted_at: crate::presets::now_unix(),
            extra: Map::new(),
        };
        let new = entry.clone();
        self.mutate(|data| {
            // Checked under the lock, just before the write.
            match resolve(&shown.given) {
                Ok(now) if now == *shown => {}
                Ok(_) => {
                    changed = true;
                    return false;
                }
                // Not "not the one shown": the folder could not be read
                // again; say why (GLM F9).
                Err(e) => {
                    failed = Some(e);
                    return false;
                }
            }
            match data.trusted.iter_mut().find(|e| e.root == key) {
                Some(e) => {
                    e.repo = new.repo;
                    e.trusted_at = new.trusted_at;
                }
                None => data.trusted.push(new),
            }
            true
        })?;
        if let Some(e) = failed {
            return Err(e);
        }
        if changed {
            return Err(TrustError::NotAsShown {
                root: shown.root.clone(),
            });
        }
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
        Ok(read_store(&self.resolved_dir()?.join(FILE_NAME))?
            .unwrap_or_default()
            .trusted)
    }

    /// Under the lock: read the file as it is now, apply op, and write the
    /// result when op says it changed something.
    fn mutate<F>(&self, op: F) -> Result<(), TrustError>
    where
        F: FnOnce(&mut StoreFile) -> bool,
    {
        let dir = self.resolved_dir()?;
        let path = dir.join(FILE_NAME);
        let _lock = DirLock::acquire(&dir)?;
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
        write_atomic(&dir, &path, text.as_bytes())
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
            Ok(md) if md.is_file() => {
                // git: a .git file must name a git folder, else git stops
                // with "invalid gitfile format" (setup.c read_gitfile_gently).
                let target = read_gitfile(&dotgit)?;
                if !is_git_directory(&target) {
                    return Err(not_a_repo(&dotgit, "the .git file names no git folder"));
                }
                return identity_of(&target).map(Some);
            }
            Ok(_) if is_git_directory(&dotgit) => return identity_of(&dotgit).map(Some),
            // git would skip a .git that is not a git folder and look
            // higher up; this refuses instead (fail closed: what git then
            // finds is not what the user sees in this folder).
            Ok(_) => {
                return Err(not_a_repo(&dotgit, "a .git that is not a git folder"));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err("stat", &dotgit)(e)),
        }
        if is_git_directory(dir) {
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

fn not_a_repo(path: &Path, why: &str) -> TrustError {
    io_err("read", path)(io::Error::new(io::ErrorKind::InvalidData, why.to_string()))
}

/// Read a small regular file (following links, as git does) without ever
/// blocking on a FIFO or a device: opened non-blocking, refused unless it
/// is a regular file of at most max bytes.
pub(crate) fn read_small(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let md = f.metadata()?;
    if !md.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    if md.len() > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too large"));
    }
    let mut buf = Vec::new();
    Read::take(&mut f, max + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too large"));
    }
    Ok(buf)
}

/// git's `validate_headref`: HEAD is a symlink into refs/, or a file that
/// starts `ref:` (spaces) `refs/`, or an object name (40 or 64 hex digits).
fn valid_head(head: &Path) -> bool {
    match fs::symlink_metadata(head) {
        Ok(m) if m.file_type().is_symlink() => {
            return fs::read_link(head)
                .is_ok_and(|t| t.as_os_str().as_encoded_bytes().starts_with(b"refs/"));
        }
        Ok(_) => {}
        Err(_) => return false,
    }
    let Ok(buf) = read_small(head, 255) else {
        return false;
    };
    if let Some(rest) = buf.strip_prefix(b"ref:") {
        let rest: &[u8] = &rest[rest
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .unwrap_or(rest.len())..];
        if rest.starts_with(b"refs/") {
            return true;
        }
    }
    let hex = buf.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    hex >= 40
}

/// git's `get_common_dir_noenv`: the folder named in `commondir` (trailing
/// CR and LF removed, relative to git_dir), else git_dir itself.
fn common_dir_of(git_dir: &Path) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let file = git_dir.join("commondir");
    if fs::metadata(&file).is_err() {
        return Ok(git_dir.to_path_buf());
    }
    let mut data = read_small(&file, 1 << 20)?;
    while matches!(data.last(), Some(b'\n' | b'\r')) {
        data.pop();
    }
    if data.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty commondir",
        ));
    }
    Ok(git_dir.join(std::ffi::OsStr::from_bytes(&data)))
}

/// git's `is_git_directory`: a valid HEAD, and objects and refs in the
/// common folder (the folder itself, or the one its commondir names).
fn is_git_directory(d: &Path) -> bool {
    if !valid_head(&d.join("HEAD")) {
        return false;
    }
    let Ok(common) = common_dir_of(d) else {
        return false;
    };
    common.join("objects").is_dir() && common.join("refs").is_dir()
}

/// The path in a `.git` file, as git reads it: the whole file (at most
/// 1 MiB) after `gitdir: `, only trailing CR and LF removed, relative to the
/// folder of the file.
fn read_gitfile(file: &Path) -> Result<PathBuf, TrustError> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = read_small(file, 1 << 20).map_err(io_err("read", file))?;
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    let target = buf
        .strip_prefix(b"gitdir: ")
        .filter(|t| !t.is_empty())
        .ok_or_else(|| not_a_repo(file, "not a gitdir file"))?;
    let target = Path::new(std::ffi::OsStr::from_bytes(target));
    Ok(match file.parent() {
        Some(dir) if target.is_relative() => dir.join(target),
        _ => target.to_path_buf(),
    })
}

/// The identity of one folder (canonical path, device, inode, creation
/// time), without its common folder: what the git reader compares the
/// folders git reports with.
pub(crate) fn folder_identity(dir: &Path) -> Result<RepoIdentity, TrustError> {
    dir_identity(dir)
}

fn dir_identity(git_dir: &Path) -> Result<RepoIdentity, TrustError> {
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
        common: None,
    })
}

/// The identity of a git folder and, when it differs, of its common folder.
fn identity_of(git_dir: &Path) -> Result<RepoIdentity, TrustError> {
    let mut id = dir_identity(git_dir)?;
    let common = common_dir_of(git_dir).map_err(io_err("read commondir of", git_dir))?;
    let common = dir_identity(&common)?;
    if common.git_dir != id.git_dir {
        id.common = Some(Box::new(common));
    }
    Ok(id)
}

/// Parse the file at path. Ok(None) when it does not exist.
fn read_store(path: &Path) -> Result<Option<StoreFile>, TrustError> {
    // The file decides whether git runs: it must be this user's own,
    // writable by nobody else, in a folder nobody else can write to, and a
    // regular file read without following a link (review F4).
    for p in [path.parent().unwrap_or(path), path] {
        match fs::symlink_metadata(p) {
            Ok(m) => check_private(p, &m)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err("stat", p)(e)),
        }
    }
    let Some(bytes) =
        crate::privfile::read_private(path, MAX_STORE).map_err(io_err("read", path))?
    else {
        return Ok(None);
    };
    let text = String::from_utf8(bytes).map_err(|_| TrustError::Corrupt {
        path: path.to_path_buf(),
        detail: "not UTF-8".into(),
    })?;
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

/// The most bytes the store file may have.
const MAX_STORE: u64 = 4 * 1024 * 1024;

/// A file or folder of this user that nobody else can write to; the error
/// says which rule failed.
fn check_private(p: &Path, m: &fs::Metadata) -> Result<(), TrustError> {
    // SAFETY: geteuid has no failure mode.
    let me = unsafe { libc::geteuid() };
    let why = if m.uid() != me {
        format!(
            "it belongs to user id {}, not to this user (id {me}), so it is not used",
            m.uid()
        )
    } else if m.mode() & 0o022 != 0 {
        format!(
            "other users can write to it (mode {:o}), so it is not used; make it writable by its owner only (chmod go-w)",
            m.mode() & 0o7777
        )
    } else {
        return Ok(());
    };
    Err(io_err("trust", p)(io::Error::new(
        io::ErrorKind::PermissionDenied,
        why,
    )))
}

/// The store's lock (`crate::privfile::lock`), held until drop.
struct DirLock {
    _file: fs::File,
}

impl DirLock {
    fn acquire(dir: &Path) -> Result<DirLock, TrustError> {
        match crate::privfile::lock(dir, LOCK_NAME, LOCK_WAIT) {
            Ok(file) => Ok(DirLock { _file: file }),
            Err(crate::privfile::LockError::Busy) => Err(TrustError::Busy {
                path: dir.join(LOCK_NAME),
            }),
            Err(crate::privfile::LockError::Io(op, e)) => Err(io_err(op, &dir.join(LOCK_NAME))(e)),
        }
    }
}

/// Write bytes atomically over path (`crate::privfile::write_private_atomic`).
fn write_atomic(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), TrustError> {
    crate::privfile::write_private_atomic(dir, path, bytes).map_err(|(op, e)| io_err(op, path)(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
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

    /// Run the test git (isolated HOME, no system config) in dir.
    fn git(home: &Path, dir: &Path, args: &[&str]) {
        let git =
            crate::gitfacts::testgit::git_or_skip("trust git").expect("checked by the caller");
        let out = std::process::Command::new(git)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// What git itself says the git folder and common folder are.
    fn git_says(dir: &Path) -> (String, String) {
        let git =
            crate::gitfacts::testgit::git_or_skip("trust git").expect("checked by the caller");
        let out = std::process::Command::new(git)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["rev-parse", "--absolute-git-dir", "--git-common-dir"])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let mut l = text.lines();
        let gd = l.next().unwrap().to_string();
        let cd = l.next().unwrap();
        let cd = fs::canonicalize(dir.join(cd)).unwrap();
        (gd, cd.to_str().unwrap().to_string())
    }

    // Requirement (item 1): saving trust stores exactly what the dialog
    // showed; a repository replaced while the dialog was open is not
    // trusted, nothing is stored, and the error says so.
    #[test]
    fn trust_is_given_to_what_was_shown() {
        let fx = Fx::new();
        let s = fx.store();
        let repo = fx.folder("repo");
        fake_git_dir(&repo.join(".git"));
        let shown = resolve(&repo).unwrap();
        // Replaced while the dialog is open.
        let other = fx.folder("other.git");
        fake_git_dir(&other);
        fs::rename(repo.join(".git"), fx.base.join("old.git")).unwrap();
        fs::rename(&other, repo.join(".git")).unwrap();
        let e = s.trust_shown(&shown).unwrap_err();
        assert!(matches!(e, TrustError::NotAsShown { .. }), "{e:?}");
        assert!(e.to_string().contains("not the one shown"));
        assert!(s.list().unwrap().is_empty());
        // What is there now can be trusted once shown.
        let now = resolve(&repo).unwrap();
        s.trust_shown(&now).unwrap();
        assert!(s.is_trusted(&repo).unwrap());
        // A symlinked folder that points elsewhere at confirm time.
        let a = fx.folder("a");
        let b = fx.folder("b");
        let link = fx.base.join("link");
        std::os::unix::fs::symlink(&a, &link).unwrap();
        let shown = resolve(&link).unwrap();
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&b, &link).unwrap();
        assert!(matches!(
            s.trust_shown(&shown),
            Err(TrustError::NotAsShown { .. })
        ));
        assert!(!s.is_trusted(&b).unwrap());
    }

    // Requirement (item 1): a linked work tree is bound to its own git
    // folder and to the shared one; both are what git uses; replacing the
    // shared folder is a change.
    #[test]
    fn linked_work_tree_binds_its_common_folder() {
        if crate::gitfacts::testgit::git_or_skip("linked_work_tree_binds_its_common_folder")
            .is_none()
        {
            return;
        }
        let fx = Fx::new();
        let home = fx.folder("home");
        let main = fx.folder("main");
        git(&home, &main, &["init", "-q"]);
        git(
            &home,
            &main,
            &["commit", "-q", "--allow-empty", "-m", "one"],
        );
        git(
            &home,
            &main,
            &["worktree", "add", "-q", "../wt", "-b", "side"],
        );
        let wt = fx.base.join("wt");
        let id = repository_identity(&wt).unwrap().unwrap();
        let (gd, cd) = git_says(&wt);
        assert_eq!(id.git_dir, gd);
        assert_eq!(id.common_dir(), cd);
        assert_eq!(cd, main.join(".git").to_str().unwrap());
        let s = fx.store();
        s.trust(&wt).unwrap();
        assert!(s.is_trusted(&wt).unwrap());
        // The main repository's git folder swapped for a copy: the private
        // folder is unchanged, the shared one is not.
        let copy = fx.base.join("copy.git");
        git(
            &home,
            &fx.base,
            &[
                "clone",
                "-q",
                "--bare",
                main.to_str().unwrap(),
                copy.to_str().unwrap(),
            ],
        );
        // Keep the work tree registration so git still accepts it.
        let wts = main.join(".git").join("worktrees");
        fs::rename(&wts, copy.join("worktrees")).unwrap();
        fs::rename(main.join(".git"), fx.base.join("gone.git")).unwrap();
        fs::rename(&copy, main.join(".git")).unwrap();
        assert_eq!(state_name(&s.check(&wt).unwrap()), "changed");
    }

    // Requirement (item 1): a .git file is read as git reads it (a name
    // ending in a space is kept); a submodule is bound to its folder in the
    // superproject's modules; both agree with git.
    #[test]
    fn gitfile_and_submodule_agree_with_git() {
        if crate::gitfacts::testgit::git_or_skip("gitfile_and_submodule_agree_with_git").is_none() {
            return;
        }
        let fx = Fx::new();
        let home = fx.folder("home");
        let work = fx.folder("work");
        let meta = fx.base.join("admin with trailing space ");
        git(
            &home,
            &work,
            &["init", "-q", "--separate-git-dir", meta.to_str().unwrap()],
        );
        let id = repository_identity(&work).unwrap().unwrap();
        assert_eq!(id.git_dir, git_says(&work).0);
        assert!(id.git_dir.ends_with(' '));
        assert!(id.common.is_none());

        let sub = fx.folder("sub");
        git(&home, &sub, &["init", "-q"]);
        git(&home, &sub, &["commit", "-q", "--allow-empty", "-m", "s"]);
        let sup = fx.folder("super");
        git(&home, &sup, &["init", "-q"]);
        git(
            &home,
            &sup,
            &["submodule", "add", "-q", sub.to_str().unwrap(), "lib"],
        );
        let lib = sup.join("lib");
        let id = repository_identity(&lib).unwrap().unwrap();
        let (gd, cd) = git_says(&lib);
        assert_eq!(id.git_dir, gd);
        assert_eq!(id.common_dir(), cd);
        assert!(id.git_dir.ends_with(".git/modules/lib"));
    }

    // Requirement (item 1): two projects in one repository share its git
    // folder but are trusted one by one; a moved repository is not trusted
    // at its new path; a sub-folder project follows the repository.
    #[test]
    fn two_projects_in_one_repository_and_a_moved_one() {
        let fx = Fx::new();
        let s = fx.store();
        let repo = fx.folder("repo");
        fake_git_dir(&repo.join(".git"));
        let a = fx.folder("repo/a");
        let b = fx.folder("repo/b");
        s.trust(&a).unwrap();
        assert!(s.is_trusted(&a).unwrap());
        assert!(!s.is_trusted(&b).unwrap());
        assert!(!s.is_trusted(&repo).unwrap());
        assert_eq!(
            repository_identity(&a).unwrap(),
            repository_identity(&b).unwrap()
        );
        fs::rename(&repo, fx.base.join("moved")).unwrap();
        assert!(!s.is_trusted(&fx.base.join("moved/a")).unwrap());
    }

    // Requirement (item 1): what git would not accept, or what could make
    // git use another folder, is refused, never bound: a .git folder that
    // is not a git folder (bad HEAD), a .git file naming nothing; a HEAD
    // that is a FIFO does not hang.
    #[test]
    fn unclear_repositories_fail_closed() {
        let fx = Fx::new();
        let outer = fx.folder("outer");
        fake_git_dir(&outer.join(".git"));
        let p = fx.folder("outer/p");
        fake_git_dir(&p.join(".git"));
        fs::write(p.join(".git/HEAD"), "garbage\n").unwrap();
        assert!(repository_identity(&p).is_err());
        assert!(resolve(&p).is_err());

        let q = fx.folder("outer/q");
        fs::write(q.join(".git"), "gitdir: ../nowhere\n").unwrap();
        assert!(repository_identity(&q).is_err());

        let r = fx.folder("outer/r");
        fake_git_dir(&r.join(".git"));
        fs::remove_file(r.join(".git/HEAD")).unwrap();
        let c = std::ffi::CString::new(r.join(".git/HEAD").to_str().unwrap()).unwrap();
        // SAFETY: mkfifo reads the NUL-terminated path, which outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(repository_identity(&r).is_err());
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

    // Review F4 (through the shared helper): a store that others can write,
    // or that is a symbolic link, is not believed; every check fails.
    #[test]
    fn a_store_others_could_have_written_is_refused() {
        let fx = Fx::new();
        let s = fx.store();
        let p = fx.folder("p");
        s.trust(&p).unwrap();
        fs::set_permissions(s.path(), fs::Permissions::from_mode(0o666)).unwrap();
        assert!(s.check(&p).is_err());
        fs::set_permissions(s.path(), fs::Permissions::from_mode(0o600)).unwrap();
        assert!(s.is_trusted(&p).unwrap());
        let real = fx.base.join("elsewhere.json");
        fs::rename(s.path(), &real).unwrap();
        std::os::unix::fs::symlink(&real, s.path()).unwrap();
        assert!(s.check(&p).is_err());
    }

    // Review GLM F8: a config folder that is a symbolic link to this user's
    // own private folder (home-manager, stow, a manual link) works as the
    // folder itself does; the owner and mode rules apply to the folder the
    // link resolves to.
    #[test]
    fn a_linked_config_folder_of_this_user_is_used() {
        let fx = Fx::new();
        let real = fx.base.join("real-config");
        fs::create_dir(&real).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
        let link = fx.base.join("config-link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let s = TrustStore::new(&link);
        let p = fx.folder("p");
        s.trust(&p).unwrap();
        assert!(s.is_trusted(&p).unwrap());
        assert!(real.join(FILE_NAME).is_file());
        assert!(s.forget(&p).unwrap());
    }

    // Review GLM F8: a config folder (linked or not) that other users can
    // write is refused, and the message says so (not "not this user's").
    #[test]
    fn a_config_folder_others_can_write_is_refused_with_the_reason() {
        let fx = Fx::new();
        let real = fx.base.join("real-config");
        fs::create_dir(&real).unwrap();
        let link = fx.base.join("config-link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let s = TrustStore::new(&link);
        let p = fx.folder("p");
        s.trust(&p).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o777)).unwrap();
        for e in [s.check(&p).unwrap_err(), s.trust(&p).unwrap_err()] {
            let msg = e.to_string();
            assert!(msg.contains("other users can write"), "{msg}");
            assert!(msg.contains(real.to_str().unwrap()), "{msg}");
        }
    }

    // GLM F9: a folder that cannot be resolved again at confirmation gives
    // its own error (why it cannot be read), not "not the one shown".
    #[test]
    fn a_folder_gone_at_confirmation_says_why() {
        let fx = Fx::new();
        let s = fx.store();
        let p = fx.folder("p");
        let shown = resolve(&p).unwrap();
        fs::remove_dir(&p).unwrap();
        let e = s.trust_shown(&shown).unwrap_err();
        assert!(
            matches!(&e, TrustError::Io { op: "resolve", source, .. } if source.kind() == io::ErrorKind::NotFound),
            "{e}"
        );
        assert!(s.list().unwrap().is_empty());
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
