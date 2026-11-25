//! Which folder a file list is made against: the one place that decides
//! it ([list_root]).

use super::*;

/// The code folder deepsec resolves the file list of `project` against;
/// the one place that decides it, for the guidance, the recipes and the
/// launch.
///
/// deepsec 2.3.16 picks the root of a direct-mode run in
/// resolveProjectIdForDirect (cli.mjs 74063-74081): with a project id and
/// no `--root`, a project declared in the config gets
/// `path.resolve(configDir, declared.root)` and any other one
/// `path.resolve(configDir)` (the workspace folder, not the code folder);
/// with `--root` it is `path.resolve(rootOverride)` for both. So a
/// file-list run always passes the folder this returns as `--root`: the
/// folder the list was made against and the folder deepsec reads it in
/// are then the same by construction.
///
/// The folder is the declared `root` (resolved against the config file's
/// folder) for a declared project, which is what deepsec uses without
/// `--root`, else `rootPath` of project.json (written by deepsec's
/// ensureProject, 48039-48055). An error says why the folder cannot be
/// shown: the config names the project with a root that is not plain text,
/// the config cannot be read to tell whether the project is declared, or
/// the project has no code folder.
pub fn list_root(ws: &Workspace, project: &str) -> Result<PathBuf, String> {
    /// The largest workspace config read.
    const CONFIG_MAX: u64 = 1024 * 1024;
    if let Some(config) = &ws.config_file {
        // Bounded and never waiting on a FIFO: this runs on the interface
        // thread too (a request is made there).
        let text = crate::privfile::read_regular(config, CONFIG_MAX)
            .and_then(|b| {
                String::from_utf8(b)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })
            .map_err(|e| {
                format!(
                    "the workspace config {} cannot be read ({e})",
                    config.display()
                )
            })?;
        let scan = workspace::scan_config_projects(&text);
        let config_dir = config.parent().unwrap_or(&ws.dir);
        match scan.projects.iter().find(|p| p.id == project) {
            Some(d) => {
                return match &d.root {
                    Some(r) => Ok(resolve(&resolve(&ws.dir, config_dir), Path::new(r))),
                    None => Err(format!(
                        "the workspace config gives project {project:?} a root that is not plain text, so deepsec-tui cannot tell which folder deepsec reads"
                    )),
                };
            }
            None if !scan.problems.is_empty() => {
                return Err(format!(
                    "the workspace config cannot be read well enough to tell whether it declares project {project:?} ({})",
                    scan.problems.join("; ")
                ));
            }
            None => {}
        }
    }
    let path = ws
        .project_data_dir(project)
        .map_err(|e| e.to_string())?
        .join("project.json");
    let bytes = workspace::read_record(&ws.data_root, &path).map_err(|e| {
        format!(
            "the project's code folder cannot be read from {} ({e})",
            path.display()
        )
    })?;
    let v: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("{} is not valid JSON ({e})", path.display()))?;
    match v.get("rootPath").and_then(serde_json::Value::as_str) {
        Some(r) if !r.is_empty() => Ok(resolve(&ws.dir, Path::new(r))),
        _ => Err(format!(
            "{} names no code folder (rootPath)",
            path.display()
        )),
    }
}

/// The code folder a guidance request names for `project`: [list_root]
/// (the folder deepsec reads and the git sets are made against), else the
/// folder the project summary names (`summary_root`, project.json's
/// rootPath), so that trust and the git facts can say why that one is not
/// used (review round 2, Astra F2: Home, its project picker and
/// [Request::new] all ask this one function).
pub fn request_root(
    ws: &Workspace,
    project: &str,
    summary_root: Option<PathBuf>,
) -> Option<PathBuf> {
    list_root(ws, project).ok().or(summary_root)
}

/// `path.resolve(base, p)` of Node: `p` against `base` (made absolute
/// against the current folder), with `.` and `..` taken out by text.
pub(super) fn resolve(base: &Path, p: &Path) -> PathBuf {
    use std::path::Component;
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else if base.is_absolute() {
        base.join(p)
    } else {
        std::env::current_dir()
            .unwrap_or_default()
            .join(base)
            .join(p)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether two folders are the same: equal after [resolve], or the same
/// folder on disk.
pub(super) fn same_folder(a: &Path, b: &Path) -> bool {
    let (la, lb) = (resolve(Path::new("/"), a), resolve(Path::new("/"), b));
    la == lb
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

/// The root the git sets are computed against, checked against
/// [list_root]: the request's code folder when deepsec would read a list in
/// the same folder, else why not.
pub(super) fn checked_root<'a>(
    ws: &Workspace,
    id: &str,
    root: &'a Path,
) -> Result<&'a Path, String> {
    let deepsec_root = list_root(ws, id)?;
    if same_folder(&deepsec_root, root) {
        Ok(root)
    } else {
        Err(format!(
            "deepsec reads the files of project {id:?} below {}, not below {}",
            deepsec_root.display(),
            root.display()
        ))
    }
}
