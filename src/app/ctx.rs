//! What every screen may read: theme, sizes, the Pi config, the workspace
//! and the current project. Screens get it as &Ctx; they change it only by
//! returning actions.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use crate::cli::Format;
use crate::config::{Baseline, Config, LoadError};
use crate::ui::theme::Theme;
use crate::workspace::{ProjectSummary, Workspace};

/// The result of loading the Pi model catalog.
#[derive(Clone, Debug)]
pub enum PiState {
    Loaded(Arc<Config>),
    /// No Pi config at this folder.
    Missing {
        agent_dir: PathBuf,
    },
    /// A config exists but cannot be used.
    Failed {
        message: String,
    },
    /// The config is valid but offers no chat model (LoadError::NoModels).
    NoModels {
        agent_dir: PathBuf,
    },
}

impl PiState {
    pub fn from_load(agent_dir: &std::path::Path, r: Result<Config, LoadError>) -> Self {
        match r {
            Ok(c) => PiState::Loaded(Arc::new(c)),
            Err(e) if e.is_not_found() => PiState::Missing {
                agent_dir: agent_dir.to_path_buf(),
            },
            Err(LoadError::NoModels { agent_dir }) => PiState::NoModels { agent_dir },
            Err(e) => PiState::Failed {
                message: e.to_string(),
            },
        }
    }
}

pub struct Ctx {
    pub theme: Theme,
    /// Terminal size (columns, rows), updated on resize.
    pub size: (u16, u16),
    /// The folder deepsec-tui was started in. Relative paths the user types
    /// are resolved against it.
    pub start_dir: PathBuf,
    /// The Pi agent folder the catalog was read from; the child gets the
    /// same folder (PI_CODING_AGENT_DIR).
    pub agent_dir: PathBuf,
    pub pi: PiState,
    /// Where the bundled model catalog is read from (for reloads).
    pub baseline: Baseline,
    /// The workspace found from start_dir, if any.
    pub workspace: Option<Workspace>,
    pub projects: Vec<ProjectSummary>,
    /// The current project id.
    pub project: Option<String>,
    /// Script mode (--for): the review step prints instead of launching.
    pub script: Option<Format>,
    /// The deepsec program to start: the absolute path resolved once at
    /// start ([find_program]), or the bare name "deepsec" when it was not
    /// found then (looked up again, absolute PATH entries only, before
    /// each launch).
    pub program: OsString,
    /// PATH used to look the program up.
    pub path_env: Option<OsString>,
    /// Where presets.json lives. None: presets::default_dir() (the user
    /// config dir). Tests set their own folder (Ctx::for_tests does), so a
    /// test never touches the real store. The trust store of git hints
    /// (trusted.json) lives in the same folder (app::guidance::trust_dir).
    pub presets_dir: Option<PathBuf>,
    /// The tool's cache folder (recipe file lists, the pull-request
    /// comment). None: [cache_dir_from] the environment. Tests set their
    /// own folder (Ctx::for_tests does).
    pub cache_dir: Option<PathBuf>,
}

impl Ctx {
    /// A context for tests and for building screens without a terminal.
    pub fn for_tests() -> Self {
        Ctx {
            theme: Theme::neutral(),
            size: (120, 36),
            start_dir: PathBuf::from("/"),
            agent_dir: PathBuf::from("/nonexistent-agent-dir"),
            pi: PiState::Missing {
                agent_dir: PathBuf::from("/nonexistent-agent-dir"),
            },
            baseline: Baseline::None,
            workspace: None,
            projects: Vec::new(),
            project: None,
            script: None,
            program: OsString::from("deepsec"),
            path_env: None,
            presets_dir: Some(test_presets_dir()),
            cache_dir: Some(test_cache_dir()),
        }
    }

    /// DESIGN.md §4: list and detail side by side at 120 columns or more.
    pub fn wide(&self) -> bool {
        self.size.0 >= crate::ui::widgets::WIDE_COLS
    }

    /// The width prose may use in a pane of cells width (DESIGN.md §4:
    /// 100 cells above 160 columns).
    pub fn prose(&self, cells: usize) -> usize {
        crate::ui::text::prose_width(cells, self.size.0)
    }

    /// The presets folder: the injected one, else the user config dir.
    pub fn presets_dir(&self) -> Result<PathBuf, crate::presets::PresetError> {
        match &self.presets_dir {
            Some(d) => Ok(d.clone()),
            None => crate::presets::default_dir(),
        }
    }

    /// The cache folder: the injected one, else `$XDG_CACHE_HOME/deepsec-tui`
    /// (absolute only), else `$HOME/.cache/deepsec-tui`.
    pub fn cache_dir(&self) -> Result<PathBuf, String> {
        match &self.cache_dir {
            Some(d) => Ok(d.clone()),
            None => cache_dir_from(std::env::var_os("XDG_CACHE_HOME"), std::env::var_os("HOME"))
                .ok_or_else(|| {
                    "XDG_CACHE_HOME is not an absolute folder and HOME is not an absolute folder (unset or relative), so deepsec-tui has no cache folder".to_string()
                }),
        }
    }

    pub fn config(&self) -> Option<&Config> {
        match &self.pi {
            PiState::Loaded(c) => Some(c),
            _ => None,
        }
    }

    pub fn project_summary(&self) -> Option<&ProjectSummary> {
        let id = self.project.as_deref()?;
        self.projects.iter().find(|p| p.id == id)
    }

    /// Whether the program can be found (an absolute path, or in an
    /// absolute PATH entry).
    pub fn program_found(&self) -> bool {
        program_exists(&self.program, self.path_env.as_deref())
    }

    /// The program a launch starts, as an absolute path (audit finding 1):
    /// ctx.program when it is a path, else the PATH lookup of the name. A
    /// relative entry is reported against the start folder and the
    /// workspace folder (where the child runs).
    pub fn program_lookup(&self) -> ProgramLookup {
        let p = std::path::Path::new(&self.program);
        if self.program.as_encoded_bytes().contains(&b'/') {
            return if !p.is_absolute() {
                ProgramLookup::Missing
            } else if is_executable(p) {
                ProgramLookup::Found(p.to_path_buf())
            } else if is_plain_file(p) {
                ProgramLookup::NotExecutable(p.to_path_buf())
            } else {
                ProgramLookup::Missing
            };
        }
        let mut bases: Vec<&std::path::Path> = vec![&self.start_dir];
        if let Some(w) = &self.workspace {
            bases.push(&w.dir);
        }
        find_program(&self.program, self.path_env.as_deref(), &bases)
    }
}

/// Where a program was found on PATH (security audit finding 1).
///
/// Only absolute PATH entries count. A relative entry (`.`, `bin`) or an
/// empty one (a leading, trailing or doubled `:`) is resolved by the
/// system against the working folder of the child, which for deepsec is
/// the workspace: a `deepsec` planted there would run instead of the
/// installed one. Such entries are skipped, and reported when only they
/// hold the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramLookup {
    /// An executable file in the first absolute entry that has one.
    Found(PathBuf),
    /// No absolute entry has it; these relative or empty entries, as
    /// written in PATH (`""` for an empty one), hold it when taken against
    /// one of the folders the lookup was given.
    OnlyRelative(Vec<String>),
    /// No absolute entry has an executable one, but this absolute entry
    /// holds a file of that name without an execute bit (the shell skips
    /// it too).
    NotExecutable(PathBuf),
    Missing,
}

impl ProgramLookup {
    /// Why nothing can start, with the fix; None when found.
    pub fn problem(&self) -> Option<String> {
        match self {
            ProgramLookup::Found(_) => None,
            ProgramLookup::Missing => Some(
                "deepsec is not in any folder on your PATH, so nothing was started. Install it: npm install -g deepsec.".into(),
            ),
            ProgramLookup::NotExecutable(p) => Some(format!(
                "deepsec at {} is not executable, so nothing was started. Make it executable (chmod +x {}) or install deepsec again: npm install -g deepsec.",
                p.display(),
                p.display()
            )),
            ProgramLookup::OnlyRelative(entries) => {
                let shown: Vec<String> = entries
                    .iter()
                    .map(|e| {
                        if e.is_empty() {
                            "an empty entry (a leading, trailing or doubled :)".to_string()
                        } else {
                            format!("the relative entry {e}")
                        }
                    })
                    .collect();
                Some(format!(
                    "deepsec was found only through {} in PATH. Such an entry points into whatever folder deepsec runs in, so deepsec-tui does not use it and started nothing. Put the folder that holds deepsec on PATH as an absolute path (or install deepsec: npm install -g deepsec), and remove relative and empty entries from PATH.",
                    shown.join(" and ")
                ))
            }
        }
    }
}

/// A regular file (after symlinks) with an execute bit.
pub fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A regular file (after symlinks), executable or not.
fn is_plain_file(path: &std::path::Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// Looks name up in the absolute entries of path_env (see
/// [ProgramLookup]); bases are the folders a relative entry is checked
/// against, only to report one.
pub fn find_program(
    name: &std::ffi::OsStr,
    path_env: Option<&std::ffi::OsStr>,
    bases: &[&std::path::Path],
) -> ProgramLookup {
    let Some(path_env) = path_env else {
        return ProgramLookup::Missing;
    };
    let mut relative: Vec<String> = Vec::new();
    let mut not_executable: Option<PathBuf> = None;
    for dir in std::env::split_paths(path_env) {
        if dir.is_absolute() {
            let bin = dir.join(name);
            if is_executable(&bin) {
                return ProgramLookup::Found(bin);
            }
            if not_executable.is_none() && is_plain_file(&bin) {
                not_executable = Some(bin);
            }
        } else if bases
            .iter()
            .any(|b| is_executable(&b.join(&dir).join(name)))
        {
            let shown = dir.to_string_lossy().into_owned();
            if !relative.contains(&shown) {
                relative.push(shown);
            }
        }
    }
    if let Some(bin) = not_executable {
        ProgramLookup::NotExecutable(bin)
    } else if relative.is_empty() {
        ProgramLookup::Missing
    } else {
        ProgramLookup::OnlyRelative(relative)
    }
}

/// `$XDG_CACHE_HOME/deepsec-tui` when it is an absolute path (the XDG spec
/// says to ignore a relative one), else `$HOME/.cache/deepsec-tui`.
pub fn cache_dir_from(xdg_cache_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let xdg = xdg_cache_home
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let base = match xdg {
        Some(p) => p,
        // A relative HOME would put the cache in the current folder
        // (review F4): no cache folder then.
        None => Some(PathBuf::from(home?))
            .filter(|h| h.is_absolute())?
            .join(".cache"),
    };
    Some(base.join("deepsec-tui"))
}

#[cfg(test)]
mod cache_dir_tests {
    use super::*;

    // Review F4: a relative HOME or XDG_CACHE_HOME never places the cache
    // (list files, comments) in the current folder.
    #[test]
    fn a_relative_home_gives_no_cache_dir() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(cache_dir_from(None, os("rel")), None);
        assert_eq!(cache_dir_from(os("x"), os(".")), None);
        assert_eq!(
            cache_dir_from(os("x"), os("/h")),
            Some(PathBuf::from("/h/.cache/deepsec-tui"))
        );
    }
}

/// A fresh cache folder name under the system temp dir for one test
/// context; created only when something is written there.
fn test_cache_dir() -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "deepsec-tui-test-cache-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ))
}

/// A fresh folder name under the system temp dir for one test context; it
/// is created only when something is saved there.
fn test_presets_dir() -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "deepsec-tui-test-presets-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ))
}

/// Whether a launch can find the program: a name with a slash must be an
/// absolute path to an executable; a bare name must be in an absolute PATH
/// entry (relative and empty entries are skipped, see [ProgramLookup]).
pub fn program_exists(program: &std::ffi::OsStr, path_env: Option<&std::ffi::OsStr>) -> bool {
    let p = std::path::Path::new(program);
    if program.as_encoded_bytes().contains(&b'/') {
        return p.is_absolute() && is_executable(p);
    }
    matches!(
        find_program(program, path_env, &[]),
        ProgramLookup::Found(_)
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn exe(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();
        crate::testprog::write_program(&dir.join("deepsec"), "#!/bin/sh\n");
    }

    // '.', empty and relative PATH entries never supply
    // the program; only an absolute entry does, and the result is absolute (audit finding 1).
    #[test]
    fn lookup_skips_relative_and_empty_path_entries() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        exe(&ws);
        exe(&ws.join("bin"));
        let name = std::ffi::OsStr::new("deepsec");
        for path in [".", ":", "./:", "/nonexistent:.:/nonexistent", "bin"] {
            let found = find_program(name, Some(std::ffi::OsStr::new(path)), &[&ws]);
            assert!(
                matches!(found, ProgramLookup::OnlyRelative(_)),
                "{path}: {found:?}"
            );
            assert!(found.problem().unwrap().contains("absolute path"));
            assert!(!program_exists(name, Some(std::ffi::OsStr::new(path))));
        }
        let installed = tmp.path().join("installed");
        exe(&installed);
        let path = std::env::join_paths([std::path::Path::new("."), &installed]).unwrap();
        assert_eq!(
            find_program(name, Some(&path), &[&ws]),
            ProgramLookup::Found(installed.join("deepsec"))
        );
        assert!(!program_exists(std::ffi::OsStr::new("./deepsec"), None));
    }
}
