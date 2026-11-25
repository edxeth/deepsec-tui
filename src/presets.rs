//! Saved presets store: the last-used settings per command and workspace, and named
//! presets per command. No UI.
//!
//! Storage is one JSON file, [`FILE_NAME`], in the user config directory
//! (`$XDG_CONFIG_HOME/deepsec-tui/`, else `$HOME/.config/deepsec-tui/`, see
//! [`default_dir`]). The directory is a parameter of [`PresetStore::load`] so tests can
//! use a temp directory.
//!
//! Invariants:
//! - The file carries `"version"`. Only [`FORMAT_VERSION`] is read. A file with a higher
//!   version, or one that does not parse, is never overwritten: loading fails with an
//!   error that names the file, and every write re-checks the file on disk first.
//! - Named presets are unique per (command, name). Last-used entries are unique per
//!   (command, workspace).
//! - Writes are atomic (temp file in the same directory, then rename) and the file has
//!   mode 0600 on Unix. Every mutating method writes the file before it changes memory,
//!   so a failed write leaves the in-memory store equal to the file.
//! - Every mutation is a read-modify-write of the file as it is at that moment, under an
//!   exclusive `flock` on [`LOCK_NAME`] in the same directory (Unix). Two store
//!   instances, threads or processes therefore never erase each other's writes; a
//!   mutation also brings the instance up to date with what others wrote. Taking the
//!   lock waits at most [`LOCK_WAIT`] (1 s), then fails with [`PresetError::Busy`].
//! - JSON fields this version does not know (from a newer minor writer) are kept on
//!   rewrite, at the top level and inside each entry.
//!
//! The store saves form values (field id -> raw text, as the form holds them; see
//! `crate::deepsec::Values`) without knowing what they mean. It never holds secrets
//! because the form holds none:
//! an `--ai-api-key-env` value is the name of an environment variable, not a key.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// File name of the store inside its directory.
pub const FILE_NAME: &str = "presets.json";
/// Name of the lock file next to [`FILE_NAME`]; see [`PresetStore`]'s mutation rule.
pub const LOCK_NAME: &str = ".presets.lock";
/// The longest a mutation waits for the lock before it gives up with
/// [`PresetError::Busy`] (review F22): non-blocking attempts every 10 ms for 1 s.
pub const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(1);
/// The only format version this code reads and writes.
pub const FORMAT_VERSION: u64 = 1;

/// Form values: field id -> raw text, as in the shared form contract.
pub type FormValues = BTreeMap<String, String>;

/// A Pi model choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: String,
    pub id: String,
}

/// What a run was configured with: the part shared by last-used entries and presets.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Settings {
    /// deepsec command name, for example `process`.
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    /// Thinking level as the UI chose it; `None` means deepsec default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default)]
    pub values: FormValues,
}

/// A named preset. Names are unique per command; presets are global (not per workspace).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    #[serde(flatten)]
    pub settings: Settings,
    /// Unix seconds.
    pub created_at: u64,
    /// Unix seconds.
    pub last_used_at: u64,
    /// Fields from a newer writer, kept on rewrite.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The settings last used for one command in one workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastUsed {
    /// Workspace (project) path exactly as the caller passed it.
    pub workspace: String,
    #[serde(flatten)]
    pub settings: Settings,
    /// Unix seconds.
    pub used_at: u64,
    /// Fields from a newer writer, kept on rewrite.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoreFile {
    version: u64,
    #[serde(default)]
    last_used: Vec<LastUsed>,
    #[serde(default)]
    presets: Vec<Preset>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl Default for StoreFile {
    fn default() -> Self {
        StoreFile {
            version: FORMAT_VERSION,
            last_used: Vec::new(),
            presets: Vec::new(),
            extra: Map::new(),
        }
    }
}

/// Errors from the preset store. Each names the file or the entry it is about.
#[derive(Debug)]
pub enum PresetError {
    /// Neither `XDG_CONFIG_HOME` (absolute) nor `HOME` is set.
    NoConfigDir,
    /// An I/O operation failed.
    Io {
        op: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// The file does not parse as a version-1 store. It was left untouched.
    Corrupt { path: PathBuf, detail: String },
    /// The file was written by a newer deepsec-tui. It was left untouched.
    TooNew { path: PathBuf, version: u64 },
    /// A preset name is empty or only whitespace.
    InvalidName,
    /// A preset with this name exists for this command and overwrite was not asked for.
    DuplicateName { command: String, name: String },
    /// No preset with this name exists for this command.
    NotFound { command: String, name: String },
    /// A workspace path that is not valid UTF-8 cannot be stored in JSON.
    NonUtf8Workspace(PathBuf),
    /// Another writer (a thread, or another deepsec-tui, perhaps stopped) held the
    /// lock file `path` for longer than [`LOCK_WAIT`]; nothing was written.
    Busy { path: PathBuf },
}

impl fmt::Display for PresetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PresetError::NoConfigDir => write!(
                f,
                "cannot locate the presets directory: neither XDG_CONFIG_HOME (absolute) nor HOME is set"
            ),
            PresetError::Io { op, path, source } => {
                write!(f, "{op} {}: {source}", path.display())
            }
            PresetError::Corrupt { path, detail } => write!(
                f,
                "presets file {} is not valid ({detail}); it was left untouched",
                path.display()
            ),
            PresetError::TooNew { path, version } => write!(
                f,
                "presets file {} has version {version}, newer than the supported version {FORMAT_VERSION}; it was left untouched (update deepsec-tui)",
                path.display()
            ),
            PresetError::InvalidName => write!(f, "preset name must not be empty"),
            PresetError::DuplicateName { command, name } => {
                write!(f, "a preset named {name:?} already exists for {command}")
            }
            PresetError::NotFound { command, name } => {
                write!(f, "no preset named {name:?} for {command}")
            }
            PresetError::NonUtf8Workspace(path) => write!(
                f,
                "workspace path {} is not valid UTF-8 and cannot be saved",
                path.display()
            ),
            PresetError::Busy { path } => write!(
                f,
                "the presets are being changed by another deepsec-tui (lock {} held for over {} ms); nothing was saved, try again",
                path.display(),
                LOCK_WAIT.as_millis()
            ),
        }
    }
}

impl std::error::Error for PresetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PresetError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Whether [`PresetStore::save_named`] may replace a preset with the same name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overwrite {
    No,
    Yes,
}

/// The presets directory from the process environment; see [`config_dir_from`].
pub fn default_dir() -> Result<PathBuf, PresetError> {
    config_dir_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
    .ok_or(PresetError::NoConfigDir)
}

/// `$XDG_CONFIG_HOME/deepsec-tui` when it is set to an absolute path (the XDG spec says
/// to ignore a relative one), else `$HOME/.config/deepsec-tui`.
pub fn config_dir_from(
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    let xdg = xdg_config_home
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let base = match xdg {
        Some(p) => p,
        None => PathBuf::from(home.filter(|h| !h.is_empty())?).join(".config"),
    };
    Some(base.join("deepsec-tui"))
}

/// Current time in Unix seconds, for the `now` arguments.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Split `values` into the fields whose id is in `known_ids` and those that are not
/// (stale ids from an older deepsec). The caller keeps the first and tells the user
/// about the second.
pub fn prune<S: AsRef<str>>(values: FormValues, known_ids: &[S]) -> (FormValues, FormValues) {
    values
        .into_iter()
        .partition(|(id, _)| known_ids.iter().any(|k| k.as_ref() == id))
}

/// The loaded store bound to its directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetStore {
    dir: PathBuf,
    data: StoreFile,
}

impl PresetStore {
    /// Load `dir/presets.json`. A missing file (or directory) is an empty store; nothing
    /// is created until the first write.
    pub fn load(dir: &Path) -> Result<Self, PresetError> {
        let path = dir.join(FILE_NAME);
        let data = read_store(&path)?.unwrap_or_default();
        Ok(PresetStore {
            dir: dir.to_path_buf(),
            data,
        })
    }

    /// Full path of the store file.
    pub fn path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    /// Settings last used for `command` in `workspace`.
    pub fn last_used(&self, command: &str, workspace: &Path) -> Option<&LastUsed> {
        let ws = workspace.to_str()?;
        self.data
            .last_used
            .iter()
            .find(|e| e.settings.command == command && e.workspace == ws)
    }

    /// Record `settings` as last used for its command in `workspace`, replacing the
    /// previous entry for that pair, and write the file.
    pub fn save_last_used(
        &mut self,
        workspace: &Path,
        settings: Settings,
        now: u64,
    ) -> Result<(), PresetError> {
        let ws = workspace
            .to_str()
            .ok_or_else(|| PresetError::NonUtf8Workspace(workspace.to_path_buf()))?
            .to_string();
        self.mutate(move |next| {
            match next
                .last_used
                .iter_mut()
                .find(|e| e.settings.command == settings.command && e.workspace == ws)
            {
                Some(entry) => {
                    entry.settings = settings;
                    entry.used_at = now;
                }
                None => next.last_used.push(LastUsed {
                    workspace: ws,
                    settings,
                    used_at: now,
                    extra: Map::new(),
                }),
            }
            Ok(true)
        })
    }

    /// Named presets for `command`, sorted by name.
    pub fn list(&self, command: &str) -> Vec<&Preset> {
        let mut out: Vec<&Preset> = self
            .data
            .presets
            .iter()
            .filter(|p| p.settings.command == command)
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// The preset `name` for `command`.
    pub fn get(&self, command: &str, name: &str) -> Option<&Preset> {
        self.data
            .position(command, name)
            .map(|i| &self.data.presets[i])
    }

    /// Save `settings` as preset `name` for `settings.command` and write the file.
    /// The name is stored exactly as given and must not be blank. An existing preset with
    /// the same name is replaced only with [`Overwrite::Yes`]; it keeps its `created_at`.
    pub fn save_named(
        &mut self,
        name: &str,
        settings: Settings,
        overwrite: Overwrite,
        now: u64,
    ) -> Result<(), PresetError> {
        check_name(name)?;
        self.mutate(move |next| {
            match next.position(&settings.command, name) {
                Some(_) if overwrite == Overwrite::No => {
                    return Err(PresetError::DuplicateName {
                        command: settings.command,
                        name: name.to_string(),
                    });
                }
                Some(i) => {
                    let p = &mut next.presets[i];
                    p.settings = settings;
                    p.last_used_at = now;
                }
                None => next.presets.push(Preset {
                    name: name.to_string(),
                    settings,
                    created_at: now,
                    last_used_at: now,
                    extra: Map::new(),
                }),
            }
            Ok(true)
        })
    }

    /// Rename preset `old` of `command` to `new` and write the file. `new` must not be
    /// blank and must not name another preset of the same command.
    pub fn rename(&mut self, command: &str, old: &str, new: &str) -> Result<(), PresetError> {
        check_name(new)?;
        self.mutate(|next| {
            let i = next.require(command, old)?;
            if old == new {
                return Ok(false);
            }
            if next.position(command, new).is_some() {
                return Err(PresetError::DuplicateName {
                    command: command.to_string(),
                    name: new.to_string(),
                });
            }
            next.presets[i].name = new.to_string();
            Ok(true)
        })
    }

    /// Delete preset `name` of `command` and write the file.
    pub fn delete(&mut self, command: &str, name: &str) -> Result<(), PresetError> {
        self.mutate(|next| {
            let i = next.require(command, name)?;
            next.presets.remove(i);
            Ok(true)
        })
    }

    /// Set the last-used time of preset `name` of `command` (when the user applies it)
    /// and write the file.
    pub fn touch(&mut self, command: &str, name: &str, now: u64) -> Result<(), PresetError> {
        self.mutate(|next| {
            let i = next.require(command, name)?;
            next.presets[i].last_used_at = now;
            Ok(true)
        })
    }

    /// Remove the values of the fields in `ids` from every named preset and last-used
    /// entry, and write the file when anything was removed. For values that must not
    /// stay in the file (the caller decides which; the store does not know what a field
    /// means). Returns whether anything was removed.
    pub fn drop_values(&mut self, ids: &[&str]) -> Result<bool, PresetError> {
        let mut removed = false;
        self.mutate(|next| {
            for s in next
                .presets
                .iter_mut()
                .map(|p| &mut p.settings)
                .chain(next.last_used.iter_mut().map(|e| &mut e.settings))
            {
                for id in ids {
                    removed |= s.values.remove(*id).is_some();
                }
            }
            Ok(removed)
        })?;
        Ok(removed)
    }

    /// The one way the file changes (review F1: no lost updates). Under an exclusive
    /// advisory lock on [`LOCK_NAME`] in the store directory: read the file as it is
    /// now, apply `op` to that, write the result atomically, and adopt it in memory.
    /// Another store instance, thread or process that mutates the same directory
    /// waits for the lock, so its read sees this write and no write is lost. The wait
    /// is at most [`LOCK_WAIT`]; then the mutation fails with [`PresetError::Busy`]
    /// and writes nothing (review F22).
    /// When `op` refuses, or reports that it changed nothing (`Ok(false)`), nothing is
    /// written and memory takes the file as read.
    fn mutate<F>(&mut self, op: F) -> Result<(), PresetError>
    where
        F: FnOnce(&mut StoreFile) -> Result<bool, PresetError>,
    {
        let path = self.path();
        let _lock = DirLock::acquire(&self.dir)?;
        // Never overwrite a file that another writer turned into something we cannot read.
        let current = read_store(&path)?.unwrap_or_default();
        let mut next = current.clone();
        match op(&mut next) {
            Ok(true) => {}
            Ok(false) => {
                self.data = current;
                return Ok(());
            }
            Err(e) => {
                self.data = current;
                return Err(e);
            }
        }
        let mut text = serde_json::to_string_pretty(&next).map_err(|e| PresetError::Corrupt {
            path: path.clone(),
            detail: format!("serialize: {e}"),
        })?;
        text.push('\n');
        write_atomic(&self.dir, &path, text.as_bytes())?;
        self.data = next;
        Ok(())
    }
}

impl StoreFile {
    fn position(&self, command: &str, name: &str) -> Option<usize> {
        self.presets
            .iter()
            .position(|p| p.settings.command == command && p.name == name)
    }

    fn require(&self, command: &str, name: &str) -> Result<usize, PresetError> {
        self.position(command, name)
            .ok_or_else(|| PresetError::NotFound {
                command: command.to_string(),
                name: name.to_string(),
            })
    }
}

/// An exclusive `flock` on [`LOCK_NAME`] in the store directory, held until drop.
/// The lock file stays in place (deleting it would let two writers lock two
/// different files); it is empty and has mode 0600.
struct DirLock {
    #[cfg(unix)]
    _file: fs::File,
}

impl DirLock {
    #[cfg(unix)]
    fn acquire(dir: &Path) -> Result<DirLock, PresetError> {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        let path = dir.join(LOCK_NAME);
        let io_err = |op: &'static str, p: &Path| {
            let p = p.to_path_buf();
            move |source| PresetError::Io {
                op,
                path: p,
                source,
            }
        };
        create_dir(dir).map_err(io_err("create directory", dir))?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(io_err("open lock file", &path))?;
        // Never wait without bound (the caller can be the interface
        // thread, and the holder can be a stopped deepsec-tui): non-blocking attempts
        // until LOCK_WAIT has passed, then Busy (review F22).
        let deadline = std::time::Instant::now() + LOCK_WAIT;
        loop {
            // SAFETY: flock on a file descriptor this function owns; no memory is passed.
            let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if r == 0 {
                break;
            }
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(code) if code == libc::EWOULDBLOCK => {
                    if std::time::Instant::now() >= deadline {
                        return Err(PresetError::Busy { path });
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                _ => return Err(io_err("lock", &path)(e)),
            }
        }
        // Closing the file (drop) releases the lock.
        Ok(DirLock { _file: file })
    }

    #[cfg(not(unix))]
    fn acquire(dir: &Path) -> Result<DirLock, PresetError> {
        // No advisory lock on this platform: writes stay atomic, but two writers at
        // the same moment can still lose one update.
        create_dir(dir).map_err(|source| PresetError::Io {
            op: "create directory",
            path: dir.to_path_buf(),
            source,
        })?;
        Ok(DirLock {})
    }
}

fn check_name(name: &str) -> Result<(), PresetError> {
    if name.trim().is_empty() {
        Err(PresetError::InvalidName)
    } else {
        Ok(())
    }
}

/// Parse the file at `path`. `Ok(None)` when it does not exist.
fn read_store(path: &Path) -> Result<Option<StoreFile>, PresetError> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            return Err(PresetError::Corrupt {
                path: path.to_path_buf(),
                detail: "not UTF-8".to_string(),
            });
        }
        Err(source) => {
            return Err(PresetError::Io {
                op: "read",
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let corrupt = |detail: String| PresetError::Corrupt {
        path: path.to_path_buf(),
        detail,
    };
    let value: Value = serde_json::from_str(&text).map_err(|e| corrupt(e.to_string()))?;
    let version = value
        .get("version")
        .ok_or_else(|| corrupt("no \"version\" field".to_string()))?
        .as_u64()
        .ok_or_else(|| corrupt("\"version\" is not a non-negative integer".to_string()))?;
    if version > FORMAT_VERSION {
        return Err(PresetError::TooNew {
            path: path.to_path_buf(),
            version,
        });
    }
    if version != FORMAT_VERSION {
        return Err(corrupt(format!("unsupported version {version}")));
    }
    let data: StoreFile = serde_json::from_value(value).map_err(|e| corrupt(e.to_string()))?;
    check_unique(&data).map_err(corrupt)?;
    Ok(Some(data))
}

fn check_unique(data: &StoreFile) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for p in &data.presets {
        if !seen.insert((&p.settings.command, &p.name)) {
            return Err(format!(
                "duplicate preset {:?} for {}",
                p.name, p.settings.command
            ));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for e in &data.last_used {
        if !seen.insert((&e.settings.command, &e.workspace)) {
            return Err(format!(
                "duplicate last-used entry for {} in {}",
                e.settings.command, e.workspace
            ));
        }
    }
    Ok(())
}

/// Write `bytes` to a fresh temp file in `dir`, then rename it over `path`.
fn write_atomic(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), PresetError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let io_err = |op: &'static str, p: &Path| {
        let p = p.to_path_buf();
        move |source| PresetError::Io {
            op,
            path: p,
            source,
        }
    };
    create_dir(dir).map_err(io_err("create directory", dir))?;
    let tmp = dir.join(format!(
        ".{FILE_NAME}.tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = open_new_private(&tmp).map_err(io_err("create", &tmp))?;
        file.write_all(bytes).map_err(io_err("write", &tmp))?;
        file.sync_all().map_err(io_err("sync", &tmp))?;
        drop(file);
        fs::rename(&tmp, path).map_err(io_err("rename into place", path))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(io_err("sync directory", dir))?;
    Ok(())
}

#[cfg(unix)]
fn create_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_new_private(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_new_private(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn settings(command: &str, pairs: &[(&str, &str)]) -> Settings {
        Settings {
            command: command.to_string(),
            model: Some(ModelRef {
                provider: "anthropic".to_string(),
                id: "claude-x".to_string(),
            }),
            thinking: Some("high".to_string()),
            values: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    // Behavior: no presets file (or no directory) loads as an empty store and creates nothing.
    #[test]
    fn missing_file_is_empty_store() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("deepsec-tui");
        let store = PresetStore::load(&dir).unwrap();
        assert!(store.list("process").is_empty());
        assert!(store.last_used("process", Path::new("/p")).is_none());
        assert!(!dir.exists());
    }

    // Behavior: what is saved (named presets and last-used) is what a fresh load returns.
    #[test]
    fn save_then_load_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = PresetStore::load(tmp.path()).unwrap();
        store
            .save_named(
                "fast",
                settings("process", &[("concurrency", "4")]),
                Overwrite::No,
                10,
            )
            .unwrap();
        store
            .save_last_used(
                Path::new("/w/a"),
                settings("scan", &[("only-slugs", "a\nb")]),
                11,
            )
            .unwrap();
        let loaded = PresetStore::load(tmp.path()).unwrap();
        assert_eq!(loaded, store);
        let p = loaded.get("process", "fast").unwrap();
        assert_eq!(p.settings.values["concurrency"], "4");
        assert_eq!((p.created_at, p.last_used_at), (10, 10));
        let lu = loaded.last_used("scan", Path::new("/w/a")).unwrap();
        assert_eq!(lu.settings.values["only-slugs"], "a\nb");
        assert_eq!(lu.used_at, 11);
    }

    // Behavior: a file that does not parse is reported with its path and is not overwritten.
    #[test]
    fn corrupt_file_is_reported_and_left_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(FILE_NAME);
        fs::write(&path, "{ not json").unwrap();
        let err = PresetStore::load(tmp.path()).unwrap_err();
        assert!(matches!(err, PresetError::Corrupt { .. }), "{err:?}");
        assert!(
            err.to_string().contains(&path.display().to_string()),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
    }

    // Behavior: a file from a newer writer is reported with path and version, not overwritten.
    #[test]
    fn higher_version_is_reported_and_left_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(FILE_NAME);
        let body = r#"{"version": 2, "presets": "new shape"}"#;
        fs::write(&path, body).unwrap();
        let err = PresetStore::load(tmp.path()).unwrap_err();
        assert!(
            matches!(err, PresetError::TooNew { version: 2, .. }),
            "{err:?}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains(&path.display().to_string()) && msg.contains("version 2"),
            "{msg}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
    }

    // Behavior: a write refuses to replace a file that became unreadable (newer version)
    // after this store was loaded.
    #[test]
    fn write_does_not_overwrite_newer_file_written_meanwhile() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = PresetStore::load(tmp.path()).unwrap();
        let path = tmp.path().join(FILE_NAME);
        let body = r#"{"version": 3}"#;
        fs::write(&path, body).unwrap();
        let err = store
            .save_named("x", settings("process", &[]), Overwrite::No, 1)
            .unwrap_err();
        assert!(
            matches!(err, PresetError::TooNew { version: 3, .. }),
            "{err:?}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        assert!(
            store.list("process").is_empty(),
            "memory must match the file"
        );
    }

    // Behavior: atomic write leaves no temp file: only presets.json (mode 0600) and the
    // empty lock file of the read-modify-write rule (mode 0600) are in the directory.
    #[test]
    fn atomic_write_leaves_no_temp_file_and_private_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cfg").join("deepsec-tui");
        let mut store = PresetStore::load(&dir).unwrap();
        store
            .save_named("a", settings("process", &[]), Overwrite::No, 1)
            .unwrap();
        store
            .save_last_used(Path::new("/w"), settings("process", &[]), 2)
            .unwrap();
        assert_eq!(
            file_names(&dir),
            vec![LOCK_NAME.to_string(), FILE_NAME.to_string()]
        );
        #[cfg(unix)]
        for name in [FILE_NAME, LOCK_NAME] {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join(name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
    }

    // Behavior: last-used is kept per (command, workspace) and apart from named presets.
    #[test]
    fn last_used_is_separate_per_workspace_and_command() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = PresetStore::load(tmp.path()).unwrap();
        let (a, b) = (Path::new("/proj/a"), Path::new("/proj/b"));
        store
            .save_last_used(a, settings("process", &[("concurrency", "1")]), 1)
            .unwrap();
        store
            .save_last_used(b, settings("process", &[("concurrency", "2")]), 2)
            .unwrap();
        store
            .save_last_used(a, settings("scan", &[("concurrency", "3")]), 3)
            .unwrap();
        store
            .save_last_used(a, settings("process", &[("concurrency", "5")]), 4)
            .unwrap();
        let store = PresetStore::load(tmp.path()).unwrap();
        let get = |cmd: &str, ws: &Path| {
            store.last_used(cmd, ws).unwrap().settings.values["concurrency"].clone()
        };
        assert_eq!(get("process", a), "5");
        assert_eq!(get("process", b), "2");
        assert_eq!(get("scan", a), "3");
        assert!(store.last_used("scan", b).is_none());
        assert!(
            store.list("process").is_empty(),
            "last-used must not appear as a preset"
        );
    }

    // Behavior: names are non-blank and unique per command; replacing needs Overwrite::Yes
    // and keeps created_at; the same name under another command is allowed.
    #[test]
    fn duplicate_name_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = PresetStore::load(tmp.path()).unwrap();
        assert!(matches!(
            store.save_named("", settings("process", &[]), Overwrite::No, 1),
            Err(PresetError::InvalidName)
        ));
        assert!(matches!(
            store.save_named(" \t", settings("process", &[]), Overwrite::Yes, 1),
            Err(PresetError::InvalidName)
        ));
        store
            .save_named("n", settings("process", &[("a", "1")]), Overwrite::No, 1)
            .unwrap();
        let err = store
            .save_named("n", settings("process", &[("a", "2")]), Overwrite::No, 2)
            .unwrap_err();
        assert!(matches!(err, PresetError::DuplicateName { .. }), "{err:?}");
        assert_eq!(store.get("process", "n").unwrap().settings.values["a"], "1");
        store
            .save_named("n", settings("scan", &[]), Overwrite::No, 3)
            .unwrap();
        store
            .save_named("n", settings("process", &[("a", "2")]), Overwrite::Yes, 4)
            .unwrap();
        let store = PresetStore::load(tmp.path()).unwrap();
        let p = store.get("process", "n").unwrap();
        assert_eq!(p.settings.values["a"], "2");
        assert_eq!((p.created_at, p.last_used_at), (1, 4));
        assert_eq!(store.list("process").len(), 1);
        assert_eq!(store.list("scan").len(), 1);
    }

    // Behavior: rename moves a preset to a free non-blank name; delete removes it; both
    // report a missing preset; rename onto an existing name is refused.
    #[test]
    fn rename_and_delete() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = PresetStore::load(tmp.path()).unwrap();
        store
            .save_named("a", settings("process", &[]), Overwrite::No, 1)
            .unwrap();
        store
            .save_named("b", settings("process", &[]), Overwrite::No, 1)
            .unwrap();
        assert!(matches!(
            store.rename("process", "a", "b"),
            Err(PresetError::DuplicateName { .. })
        ));
        assert!(matches!(
            store.rename("process", "a", ""),
            Err(PresetError::InvalidName)
        ));
        assert!(matches!(
            store.rename("process", "zz", "c"),
            Err(PresetError::NotFound { .. })
        ));
        store.rename("process", "a", "c").unwrap();
        store.delete("process", "b").unwrap();
        assert!(matches!(
            store.delete("process", "b"),
            Err(PresetError::NotFound { .. })
        ));
        let store = PresetStore::load(tmp.path()).unwrap();
        let names: Vec<&str> = store
            .list("process")
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["c"]);
    }

    // Behavior: touch updates a preset's last-used time only.
    #[test]
    fn touch_updates_last_used_time() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = PresetStore::load(tmp.path()).unwrap();
        store
            .save_named("a", settings("process", &[]), Overwrite::No, 1)
            .unwrap();
        store.touch("process", "a", 9).unwrap();
        let store = PresetStore::load(tmp.path()).unwrap();
        let p = store.get("process", "a").unwrap();
        assert_eq!((p.created_at, p.last_used_at), (1, 9));
    }

    // Behavior: JSON fields unknown to this version survive a rewrite, top level and per entry.
    #[test]
    fn unknown_fields_are_kept_on_rewrite() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(FILE_NAME);
        let body = r#"{
          "version": 1,
          "future_top": {"x": [1, 2]},
          "presets": [{"name": "p", "command": "process", "values": {}, "created_at": 1,
                       "last_used_at": 1, "future_preset": true}],
          "last_used": [{"workspace": "/w", "command": "scan", "values": {}, "used_at": 1,
                         "future_lu": "y"}]
        }"#;
        fs::write(&path, body).unwrap();
        let mut store = PresetStore::load(tmp.path()).unwrap();
        store
            .save_named("q", settings("process", &[]), Overwrite::No, 2)
            .unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["future_top"], serde_json::json!({"x": [1, 2]}));
        assert_eq!(v["presets"][0]["future_preset"], Value::Bool(true));
        assert_eq!(v["last_used"][0]["future_lu"], Value::String("y".into()));
        assert_eq!(v["version"], 1);
    }

    // Behavior: a hand-edited file with a duplicate preset name is reported as corrupt.
    #[test]
    fn duplicate_entries_in_file_are_corrupt() {
        let tmp = tempfile::tempdir().unwrap();
        let p = r#"{"name": "p", "command": "process", "values": {}, "created_at": 1, "last_used_at": 1}"#;
        fs::write(
            tmp.path().join(FILE_NAME),
            format!(r#"{{"version": 1, "presets": [{p}, {p}]}}"#),
        )
        .unwrap();
        let err = PresetStore::load(tmp.path()).unwrap_err();
        assert!(matches!(err, PresetError::Corrupt { .. }), "{err:?}");
    }

    // Behavior: prune keeps known field ids and returns the stale ones with their values.
    #[test]
    fn prune_splits_known_and_stale_ids() {
        let values: FormValues = [
            ("concurrency", "4"),
            ("old-flag", "x"),
            ("arg:workspace", "w"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let (kept, dropped) = prune(values, &["concurrency", "arg:workspace", "unused"]);
        assert_eq!(
            kept.keys().collect::<Vec<_>>(),
            vec!["arg:workspace", "concurrency"]
        );
        assert_eq!(
            dropped.into_iter().collect::<Vec<_>>(),
            vec![("old-flag".to_string(), "x".to_string())]
        );
    }

    // Behavior: the config dir follows XDG_CONFIG_HOME (absolute only), else HOME/.config.
    #[test]
    fn config_dir_resolution() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            config_dir_from(os("/x"), os("/h")),
            Some(PathBuf::from("/x/deepsec-tui"))
        );
        assert_eq!(
            config_dir_from(os("rel"), os("/h")),
            Some(PathBuf::from("/h/.config/deepsec-tui"))
        );
        assert_eq!(
            config_dir_from(os(""), os("/h")),
            Some(PathBuf::from("/h/.config/deepsec-tui"))
        );
        assert_eq!(
            config_dir_from(None, os("/h")),
            Some(PathBuf::from("/h/.config/deepsec-tui"))
        );
        assert_eq!(config_dir_from(None, None), None);
    }

    /// Text that includes control characters, newlines, quotes, unicode and the empty string.
    fn any_text() -> impl Strategy<Value = String> {
        prop_oneof![
            Just(String::new()),
            "(?s).{0,12}",
            "[\\n\\r\\t\"\\\\\\x00é😀 a-z]{0,8}",
        ]
    }

    fn non_blank_name() -> impl Strategy<Value = String> {
        any_text().prop_filter("name must not be blank", |s| !s.trim().is_empty())
    }

    fn any_settings() -> impl Strategy<Value = Settings> {
        (
            prop_oneof![
                Just("process".to_string()),
                Just("scan".to_string()),
                any_text()
            ],
            proptest::option::of((any_text(), any_text())),
            proptest::option::of(any_text()),
            proptest::collection::btree_map(any_text(), any_text(), 0..4),
        )
            .prop_map(|(command, model, thinking, values)| Settings {
                command,
                model: model.map(|(provider, id)| ModelRef { provider, id }),
                thinking,
                values,
            })
    }

    proptest! {
        // Invariant: after any sequence of saves, loading the file returns the same store.
        #[test]
        fn save_then_load_returns_same_store(
            named in proptest::collection::vec((non_blank_name(), any_settings(), any::<u64>()), 0..6),
            last in proptest::collection::vec((any_text(), any_settings(), any::<u64>()), 0..6),
        ) {
            let tmp = tempfile::tempdir().unwrap();
            let mut store = PresetStore::load(tmp.path()).unwrap();
            for (name, s, now) in named {
                store.save_named(&name, s, Overwrite::Yes, now).unwrap();
            }
            for (ws, s, now) in last {
                store.save_last_used(Path::new(&ws), s, now).unwrap();
            }
            let loaded = PresetStore::load(tmp.path()).unwrap();
            prop_assert_eq!(loaded, store);
        }
    }

    // drop_values removes the named values from every entry and leaves the
    // rest; a store without them is not rewritten (review F9).
    #[test]
    fn drop_values_removes_named_values_everywhere() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = PresetStore::load(tmp.path()).unwrap();
        let s = settings("process", &[("ai-header", "A=b"), ("limit", "3")]);
        store.save_named("n", s.clone(), Overwrite::No, 1).unwrap();
        store.save_last_used(Path::new("/w"), s, 1).unwrap();
        let mut other = PresetStore::load(tmp.path()).unwrap();
        assert!(other.drop_values(&["ai-header"]).unwrap());
        let text = fs::read_to_string(tmp.path().join(FILE_NAME)).unwrap();
        assert!(
            !text.contains("ai-header") && text.contains("limit"),
            "{text}"
        );
        let before = fs::metadata(tmp.path().join(FILE_NAME))
            .unwrap()
            .modified()
            .unwrap();
        assert!(!store.drop_values(&["ai-header"]).unwrap());
        let after = fs::metadata(tmp.path().join(FILE_NAME))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(before, after);
    }

    // ---- concurrent writers (review F1: lost updates) ----

    /// One operation on one of two store handles.
    #[derive(Debug, Clone)]
    enum StoreOp {
        Save {
            h: usize,
            name: String,
            cmd: String,
            v: String,
            overwrite: bool,
            now: u64,
        },
        Last {
            h: usize,
            ws: String,
            cmd: String,
            v: String,
            now: u64,
        },
        Rename {
            h: usize,
            cmd: String,
            old: String,
            new: String,
        },
        Delete {
            h: usize,
            cmd: String,
            name: String,
        },
        Touch {
            h: usize,
            cmd: String,
            name: String,
            now: u64,
        },
    }

    fn op_strategy() -> impl Strategy<Value = StoreOp> {
        let h = 0..2usize;
        let name = prop_oneof![Just("a"), Just("b"), Just("c")].prop_map(String::from);
        let cmd = prop_oneof![Just("process"), Just("scan")].prop_map(String::from);
        let ws = prop_oneof![Just("/w/1"), Just("/w/2")].prop_map(String::from);
        let v = "[a-z0-9]{0,3}";
        let now = 0..100u64;
        prop_oneof![
            (
                h.clone(),
                name.clone(),
                cmd.clone(),
                v,
                any::<bool>(),
                now.clone()
            )
                .prop_map(|(h, name, cmd, v, overwrite, now)| StoreOp::Save {
                    h,
                    name,
                    cmd,
                    v,
                    overwrite,
                    now
                }),
            (h.clone(), ws, cmd.clone(), v, now.clone())
                .prop_map(|(h, ws, cmd, v, now)| StoreOp::Last { h, ws, cmd, v, now }),
            (h.clone(), cmd.clone(), name.clone(), name.clone())
                .prop_map(|(h, cmd, old, new)| StoreOp::Rename { h, cmd, old, new }),
            (h.clone(), cmd.clone(), name.clone()).prop_map(|(h, cmd, name)| StoreOp::Delete {
                h,
                cmd,
                name
            }),
            (h, cmd, name, now).prop_map(|(h, cmd, name, now)| StoreOp::Touch {
                h,
                cmd,
                name,
                now
            }),
        ]
    }

    /// What the file must hold: every successful operation applied in order.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct Model {
        /// (command, name) -> (value of "k", created_at, last_used_at)
        presets: BTreeMap<(String, String), (String, u64, u64)>,
        /// (command, workspace) -> (value of "k", used_at)
        last: BTreeMap<(String, String), (String, u64)>,
    }

    impl Model {
        /// Apply op; Ok(()) when the store must succeed, Err(()) when it must refuse.
        fn apply(&mut self, op: &StoreOp) -> Result<(), ()> {
            match op.clone() {
                StoreOp::Save {
                    name,
                    cmd,
                    v,
                    overwrite,
                    now,
                    ..
                } => match self.presets.get_mut(&(cmd.clone(), name.clone())) {
                    Some(_) if !overwrite => return Err(()),
                    Some(p) => {
                        p.0 = v;
                        p.2 = now;
                    }
                    None => {
                        self.presets.insert((cmd, name), (v, now, now));
                    }
                },
                StoreOp::Last {
                    ws, cmd, v, now, ..
                } => {
                    self.last.insert((cmd, ws), (v, now));
                }
                StoreOp::Rename { cmd, old, new, .. } => {
                    let Some(p) = self.presets.get(&(cmd.clone(), old.clone())).cloned() else {
                        return Err(());
                    };
                    if old != new {
                        if self.presets.contains_key(&(cmd.clone(), new.clone())) {
                            return Err(());
                        }
                        self.presets.remove(&(cmd.clone(), old));
                        self.presets.insert((cmd, new), p);
                    }
                }
                StoreOp::Delete { cmd, name, .. } => {
                    self.presets.remove(&(cmd, name)).ok_or(())?;
                }
                StoreOp::Touch { cmd, name, now, .. } => {
                    self.presets.get_mut(&(cmd, name)).ok_or(())?.2 = now;
                }
            }
            Ok(())
        }

        fn of_store(store: &PresetStore) -> Model {
            let mut m = Model::default();
            for p in &store.data.presets {
                m.presets.insert(
                    (p.settings.command.clone(), p.name.clone()),
                    (
                        p.settings.values.get("k").cloned().unwrap_or_default(),
                        p.created_at,
                        p.last_used_at,
                    ),
                );
            }
            for e in &store.data.last_used {
                m.last.insert(
                    (e.settings.command.clone(), e.workspace.clone()),
                    (
                        e.settings.values.get("k").cloned().unwrap_or_default(),
                        e.used_at,
                    ),
                );
            }
            m
        }
    }

    fn run_op(store: &mut PresetStore, op: &StoreOp) -> Result<(), PresetError> {
        let s = |cmd: &str, v: &str| settings(cmd, &[("k", v)]);
        match op {
            StoreOp::Save {
                name,
                cmd,
                v,
                overwrite,
                now,
                ..
            } => {
                let o = if *overwrite {
                    Overwrite::Yes
                } else {
                    Overwrite::No
                };
                store.save_named(name, s(cmd, v), o, *now)
            }
            StoreOp::Last {
                ws, cmd, v, now, ..
            } => store.save_last_used(Path::new(ws), s(cmd, v), *now),
            StoreOp::Rename { cmd, old, new, .. } => store.rename(cmd, old, new),
            StoreOp::Delete { cmd, name, .. } => store.delete(cmd, name),
            StoreOp::Touch { cmd, name, now, .. } => store.touch(cmd, name, *now),
        }
    }

    fn handle_of(op: &StoreOp) -> usize {
        match op {
            StoreOp::Save { h, .. }
            | StoreOp::Last { h, .. }
            | StoreOp::Rename { h, .. }
            | StoreOp::Delete { h, .. }
            | StoreOp::Touch { h, .. } => *h,
        }
    }

    proptest! {
        // Any interleaving of operations from two store handles ends in a file
        // that holds the effect of every successful operation, and each handle succeeds
        // or refuses exactly as if it had read the file just before its operation (review F1).
        #[test]
        fn two_handles_never_erase_each_others_writes(
            ops in proptest::collection::vec(op_strategy(), 1..24),
        ) {
            let tmp = tempfile::tempdir().unwrap();
            let mut handles = [
                PresetStore::load(tmp.path()).unwrap(),
                PresetStore::load(tmp.path()).unwrap(),
            ];
            let mut model = Model::default();
            for op in &ops {
                let want = model.apply(op);
                let got = run_op(&mut handles[handle_of(op)], op);
                prop_assert_eq!(want.is_ok(), got.is_ok(), "{:?}: {:?}", op, got);
                // The handle that wrote now holds the file as it is.
                prop_assert_eq!(&Model::of_store(&handles[handle_of(op)]), &model);
            }
            let on_disk = PresetStore::load(tmp.path()).unwrap();
            prop_assert_eq!(Model::of_store(&on_disk), model);
        }
    }

    // A lock held elsewhere (a stopped or hung deepsec-tui) does not block a
    // write without bound: it gives up after LOCK_WAIT with the typed Busy error, and
    // the file is left as it was (review F22).
    #[cfg(unix)]
    #[test]
    fn a_held_lock_gives_busy_within_the_bound() {
        use std::os::unix::io::AsRawFd;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let mut store = PresetStore::load(&dir).unwrap();
        store
            .save_named("before", settings("process", &[]), Overwrite::No, 1)
            .unwrap();
        let holder = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(LOCK_NAME))
            .unwrap();
        // SAFETY: flock on a descriptor this test owns.
        assert_eq!(unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let r = store.save_named("blocked", settings("process", &[]), Overwrite::No, 2);
            let _ = tx.send(r.map(|_| ()));
        });
        let got = rx
            .recv_timeout(LOCK_WAIT + std::time::Duration::from_secs(3))
            .expect("the write blocked on the held lock without bound");
        assert!(matches!(got, Err(PresetError::Busy { .. })), "{got:?}");
        assert!(started.elapsed() >= LOCK_WAIT);
        drop(holder);
        let names: Vec<String> = PresetStore::load(&dir)
            .unwrap()
            .list("process")
            .iter()
            .map(|p| p.name.clone())
            .collect();
        assert_eq!(names, vec!["before".to_string()]);
    }

    // Two threads, each with its own handle, write at the same time; every
    // write survives (the lock serializes read-modify-write; review F1).
    #[test]
    fn two_threads_keep_every_write() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let workers: Vec<_> = (0..2)
            .map(|t| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let mut store = PresetStore::load(&dir).unwrap();
                    for i in 0..25 {
                        store
                            .save_named(
                                &format!("t{t}-{i}"),
                                settings("process", &[]),
                                Overwrite::No,
                                i,
                            )
                            .unwrap();
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
        assert_eq!(PresetStore::load(&dir).unwrap().list("process").len(), 50);
    }

    /// Env var that turns [`child_writer`] into a writer process for
    /// [`two_processes_keep_every_write`].
    const CHILD_DIR_ENV: &str = "DEEPSEC_TUI_PRESETS_CHILD_DIR";

    // Helper, not a check of its own: with CHILD_DIR_ENV set it saves 25 presets named
    // after CHILD_TAG; without it, it does nothing.
    #[test]
    fn child_writer() {
        let Some(dir) = std::env::var_os(CHILD_DIR_ENV) else {
            return;
        };
        let tag = std::env::var("DEEPSEC_TUI_PRESETS_CHILD_TAG").unwrap();
        let mut store = PresetStore::load(Path::new(&dir)).unwrap();
        for i in 0..25 {
            store
                .save_named(
                    &format!("{tag}-{i}"),
                    settings("process", &[]),
                    Overwrite::No,
                    i,
                )
                .unwrap();
        }
    }

    // Two processes with their own store write at the same time; every write
    // survives (review F1).
    #[test]
    fn two_processes_keep_every_write() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = std::env::current_exe().unwrap();
        let children: Vec<_> = ["p0", "p1"]
            .iter()
            .map(|tag| {
                std::process::Command::new(&exe)
                    .args([
                        "--exact",
                        "presets::tests::child_writer",
                        "--test-threads=1",
                    ])
                    .env(CHILD_DIR_ENV, tmp.path())
                    .env("DEEPSEC_TUI_PRESETS_CHILD_TAG", tag)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut c in children {
            assert!(c.wait().unwrap().success());
        }
        assert_eq!(
            PresetStore::load(tmp.path()).unwrap().list("process").len(),
            50
        );
    }
}
