//! Finding a deepsec workspace and its data root.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::error::WorkspaceError;

/// Config file names in the order deepsec checks them (cli.mjs
/// `CONFIG_FILENAMES`).
pub const CONFIG_FILENAMES: [&str; 4] = [
    "deepsec.config.ts",
    "deepsec.config.mjs",
    "deepsec.config.js",
    "deepsec.config.cjs",
];

/// The conventional workspace directory inside a repository.
pub const WORKSPACE_DIR_NAME: &str = ".deepsec";

/// A located deepsec workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// The directory deepsec must be run from: it holds the config file, and
    /// deepsec resolves its data root relative to its working directory.
    pub dir: PathBuf,
    /// The config file, or `None` for a `.deepsec/` directory that has
    /// data but no config file.
    pub config_file: Option<PathBuf>,
    /// `DEEPSEC_DATA_ROOT` (resolved against `dir` when relative), else
    /// `dir/data`. Holds one directory per project.
    pub data_root: PathBuf,
}

impl Workspace {
    /// The data directory of one project: `<data_root>/<project_id>`.
    pub fn project_data_dir(&self, project_id: &str) -> Result<PathBuf, WorkspaceError> {
        if !is_valid_project_id(project_id) {
            return Err(WorkspaceError::InvalidProjectId {
                id: project_id.to_string(),
            });
        }
        Ok(self.data_root.join(project_id))
    }
}

/// Finds the workspace for `start`, reading `DEEPSEC_DATA_ROOT` from the
/// process environment.
pub fn discover(start: &Path) -> Result<Workspace, WorkspaceError> {
    let env = std::env::var_os("DEEPSEC_DATA_ROOT");
    discover_with_data_root(start, env.as_deref())
}

/// Finds the workspace for `start` with an explicit `DEEPSEC_DATA_ROOT` value.
///
/// Search order: `start`, then each folder above it, nearest first; in each
/// folder
/// 1. a config file in the folder itself (deepsec's own upward search);
/// 2. its `.deepsec/` child when that holds a config file or a `data/`
///    directory (a repository's workspace, which deepsec's own search
///    misses). So a sub-folder of a repository finds the repository's
///    `.deepsec` (validation D8).
///
/// deepsec reads `DEEPSEC_DATA_ROOT || "data"` relative to its working
/// directory; an empty value counts as unset, as in JavaScript.
pub fn discover_with_data_root(
    start: &Path,
    data_root_env: Option<&OsStr>,
) -> Result<Workspace, WorkspaceError> {
    let start = absolute(start)?;
    let (dir, config_file) = start
        .ancestors()
        .find_map(|dir| {
            config_in(dir)
                .map(|config| (dir.to_path_buf(), Some(config)))
                .or_else(|| dot_deepsec_child(dir))
        })
        .ok_or(WorkspaceError::NotFound {
            start: start.clone(),
        })?;
    let data_root = match data_root_env.filter(|v| !v.is_empty()) {
        Some(value) => dir.join(value),
        None => dir.join("data"),
    };
    Ok(Workspace {
        dir,
        config_file,
        data_root,
    })
}

fn absolute(start: &Path) -> Result<PathBuf, WorkspaceError> {
    std::path::absolute(start).map_err(|source| WorkspaceError::Io {
        operation: "resolve start directory",
        path: start.to_path_buf(),
        source,
    })
}

fn config_in(dir: &Path) -> Option<PathBuf> {
    CONFIG_FILENAMES
        .iter()
        .map(|name| dir.join(name))
        .find(|candidate| candidate.exists())
}

fn dot_deepsec_child(start: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let dir = start.join(WORKSPACE_DIR_NAME);
    if !dir.is_dir() {
        return None;
    }
    match config_in(&dir) {
        Some(config) => Some((dir, Some(config))),
        None if dir.join("data").is_dir() => Some((dir, None)),
        None => None,
    }
}

/// deepsec's project id rule: `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$` (cli.mjs,
/// project registration), which also satisfies `assertSafeSegment`.
pub fn is_valid_project_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    // From a sub-folder of a repository (repo/src/app) the
    // repository's .deepsec is found, also when it has data but no config (validation D8).
    #[test]
    fn a_sub_folder_finds_the_repository_dot_deepsec() {
        let tmp = tempfile::TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(repo.join("src/app")).unwrap();
        std::fs::create_dir_all(repo.join(".deepsec/data")).unwrap();
        let ws = discover_with_data_root(&repo.join("src/app"), None).unwrap();
        assert_eq!(ws.dir, repo.join(".deepsec"));
        assert_eq!(ws.config_file, None);
        std::fs::write(repo.join(".deepsec/deepsec.config.ts"), "").unwrap();
        let ws = discover_with_data_root(&repo.join("src"), None).unwrap();
        assert_eq!(
            ws.config_file,
            Some(repo.join(".deepsec/deepsec.config.ts"))
        );
        // A nearer config wins over a farther .deepsec.
        std::fs::write(repo.join("src/deepsec.config.mjs"), "").unwrap();
        let ws = discover_with_data_root(&repo.join("src/app"), None).unwrap();
        assert_eq!(ws.dir, repo.join("src"));
    }
}
