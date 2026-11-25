//! Listing the projects of a workspace.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::config_scan::scan_config_projects;
use super::discovery::{Workspace, is_valid_project_id};
use super::error::WorkspaceError;
use super::json::Fields;
use super::model::LoadWarning;
use super::read::{DataReader, json_error};

/// One project of the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub id: String,
    /// Source root: `project.json` `rootPath`, else the config `root`
    /// resolved against the config file's directory.
    pub root_path: Option<PathBuf>,
    pub created_at: Option<String>,
    pub github_url: Option<String>,
    /// `<data_root>/<id>/project.json` exists. deepsec writes it on the first
    /// scan or registration; without it the project is "not scanned yet".
    pub has_project_json: bool,
    /// The id appears in the config file's `projects` list.
    pub declared_in_config: bool,
    /// Number of `files/**/*.json` records (counted, not parsed).
    pub file_record_count: usize,
    /// Number of `runs/*.json` records (counted, not parsed).
    pub run_count: usize,
}

impl ProjectSummary {
    /// Declared in the config but never scanned or registered.
    pub fn not_scanned_yet(&self) -> bool {
        !self.has_project_json
    }
}

/// Result of [`list_projects`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectList {
    /// Sorted by id.
    pub projects: Vec<ProjectSummary>,
    pub warnings: Vec<LoadWarning>,
}

/// Lists projects from `<data_root>/*/project.json` (what deepsec's
/// `export` and `metrics` do), plus ids that appear only in the config
/// file's `projects` list. The config is read as text, never evaluated.
pub fn list_projects(ws: &Workspace) -> Result<ProjectList, WorkspaceError> {
    let mut warnings = Vec::new();
    let mut by_id: BTreeMap<String, ProjectSummary> = BTreeMap::new();

    let reader = DataReader::new(&ws.data_root);
    match fs::read_dir(&ws.data_root) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                let project_json = entry.path().join("project.json");
                // symlink_metadata: a dangling or hostile link still counts as
                // present, and the reader decides (audit 3).
                if !is_dir || fs::symlink_metadata(&project_json).is_err() {
                    continue;
                }
                let dir_name = entry.file_name().to_string_lossy().into_owned();
                let mut summary = blank(&dir_name);
                summary.has_project_json = true;
                // A folder name that is not a project id is listed (so
                // the user sees it) but nothing is read through it, and it is
                // never joined into a path; deepsec refuses such an id too (audit 3).
                if !is_valid_project_id(&dir_name) {
                    warnings.push(LoadWarning {
                        path: entry.path(),
                        message:
                            "folder name is not a valid deepsec project id; its files are not read"
                                .to_string(),
                    });
                    by_id.insert(dir_name, summary);
                    continue;
                }
                read_project_json(
                    &reader,
                    &project_json,
                    &dir_name,
                    &mut summary,
                    &mut warnings,
                );
                by_id.insert(dir_name, summary);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(WorkspaceError::Io {
                operation: "read data root",
                path: ws.data_root.clone(),
                source,
            });
        }
    }

    if let Some(config) = &ws.config_file {
        match fs::read_to_string(config) {
            Ok(text) => {
                let scan = scan_config_projects(&text);
                for problem in scan.problems {
                    warnings.push(LoadWarning {
                        path: config.clone(),
                        message: problem,
                    });
                }
                let config_dir = config.parent().unwrap_or(&ws.dir);
                for declared in scan.projects {
                    if !is_valid_project_id(&declared.id) {
                        warnings.push(LoadWarning {
                            path: config.clone(),
                            message: format!(
                                "project id {:?} is not a valid deepsec id; skipped",
                                declared.id
                            ),
                        });
                        continue;
                    }
                    let summary = by_id
                        .entry(declared.id.clone())
                        .or_insert_with(|| blank(&declared.id));
                    summary.declared_in_config = true;
                    if summary.root_path.is_none() {
                        summary.root_path = declared.root.map(|r| config_dir.join(r));
                    }
                }
            }
            Err(e) => warnings.push(LoadWarning {
                path: config.clone(),
                message: format!("cannot read config file: {e}"),
            }),
        }
    }

    for summary in by_id.values_mut() {
        if !is_valid_project_id(&summary.id) {
            continue;
        }
        let dir = ws.data_root.join(&summary.id);
        summary.file_record_count = count_json_files(&dir.join("files"), true);
        summary.run_count = count_json_files(&dir.join("runs"), false);
    }

    Ok(ProjectList {
        projects: by_id.into_values().collect(),
        warnings,
    })
}

fn blank(id: &str) -> ProjectSummary {
    ProjectSummary {
        id: id.to_string(),
        root_path: None,
        created_at: None,
        github_url: None,
        has_project_json: false,
        declared_in_config: false,
        file_record_count: 0,
        run_count: 0,
    }
}

fn read_project_json(
    reader: &DataReader,
    path: &Path,
    dir_name: &str,
    summary: &mut ProjectSummary,
    warnings: &mut Vec<LoadWarning>,
) {
    let value = match reader.read(path).and_then(|bytes| {
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| format!("cannot parse: {}", json_error(&e)))
    }) {
        Ok(v) => v,
        Err(message) => {
            warnings.push(LoadWarning {
                path: path.to_path_buf(),
                message,
            });
            return;
        }
    };
    let Some(obj) = value.as_object() else {
        warnings.push(LoadWarning {
            path: path.to_path_buf(),
            message: "expected a JSON object".to_string(),
        });
        return;
    };
    let mut f = Fields::new(obj, String::new(), path, warnings);
    if let Some(id) = f.string("projectId", true)
        && id != dir_name
    {
        f.warn(
            "projectId",
            &format!("{id:?} differs from the directory name {dir_name:?}"),
        );
    }
    summary.root_path = f.string("rootPath", true).map(PathBuf::from);
    summary.created_at = f.string("createdAt", false);
    summary.github_url = f.string("githubUrl", false);
}

/// Counts `*.json` files, without parsing them.
fn count_json_files(dir: &Path, recursive: bool) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if recursive {
                count += count_json_files(&entry.path(), true);
            }
        } else if entry.file_name().to_string_lossy().ends_with(".json") {
            count += 1;
        }
    }
    count
}
