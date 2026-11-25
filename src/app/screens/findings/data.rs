//! What the findings browser shows, read off the UI thread: the findings
//! with their cleaned one-line texts, the files in error and the records
//! that could not be read (DESIGN.md §7, §8.11).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::ui::clean::{CleanText, clean_line};
use crate::workspace::{ErrorRecord, Finding, FindingsLoad, LoadWarning, Workspace, load_findings};

/// One finding and the cleaned texts the list draws and searches.
#[derive(Clone, Debug)]
pub struct Item {
    pub finding: Finding,
    pub title: CleanText,
    pub path: CleanText,
    pub slug: CleanText,
}

/// A record whose status is `error`.
#[derive(Clone, Debug)]
pub struct ErrorItem {
    pub path: CleanText,
    /// The run of the newest analysis entry, else the run of the last scan.
    pub run: Option<CleanText>,
    pub scanned_at: Option<CleanText>,
    pub candidates: usize,
}

/// A record file with load problems: unreadable (bad JSON, I/O) or read
/// with field problems (a finding skipped, a required field missing).
#[derive(Clone, Debug)]
pub struct BadRecord {
    /// The record file, relative to the project's files folder.
    pub path: CleanText,
    /// Every problem, one per line, cleaned (newlines kept).
    pub messages: Vec<CleanText>,
    pub unreadable: bool,
}

/// A value the filters panel can pick: the raw text the reader filter
/// compares, and its cleaned form for drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub raw: String,
    pub shown: CleanText,
}

#[derive(Clone, Debug, Default)]
pub struct Data {
    pub items: Vec<Item>,
    pub errors: Vec<ErrorItem>,
    pub bad: Vec<BadRecord>,
    /// Vulnerability types and agents present in the findings, sorted.
    pub slugs: Vec<Choice>,
    pub agents: Vec<Choice>,
}

impl Data {
    pub fn unreadable(&self) -> usize {
        self.bad.iter().filter(|b| b.unreadable).count()
    }

    pub fn with_problems(&self) -> usize {
        self.bad.iter().filter(|b| !b.unreadable).count()
    }
}

/// Messages of the loading job.
pub enum LoadMsg {
    /// How many record files the project has (sent before reading them).
    Total(usize),
    Done(Result<Data, String>),
}

/// The number of record files under the project's files folder.
pub fn count_records(ws: &Workspace, project: &str) -> usize {
    fn walk(dir: &Path) -> usize {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        entries
            .flatten()
            .map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => walk(&e.path()),
                Ok(_) if e.file_name().to_string_lossy().ends_with(".json") => 1,
                _ => 0,
            })
            .sum()
    }
    ws.project_data_dir(project)
        .map(|d| walk(&d.join("files")))
        .unwrap_or(0)
}

/// Read and clean everything the screen shows. Runs on a job thread.
pub fn load(ws: &Workspace, project: &str, ascii: bool) -> Result<Data, String> {
    let files_dir = ws
        .project_data_dir(project)
        .map_err(|e| e.to_string())?
        .join("files");
    let loaded = load_findings(ws, project).map_err(|e| e.to_string())?;
    Ok(build(loaded, &files_dir, ascii))
}

/// The reader's file-level problems: the record was not read at all (I/O,
/// bad JSON, a FIFO, a link outside the data folder, too big, too deep).
/// A warning about a record that was read starts with the field it names,
/// for example `findings[2].title: missing required field`; anything else
/// is file-level (validation 2 defect 6: a FIFO and an outside link were
/// counted as read).
fn is_file_level(w: &LoadWarning) -> bool {
    let Some((field, _)) = w.message.split_once(": ") else {
        return true;
    };
    field.is_empty()
        || !field
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '[' | ']'))
}

pub fn build(loaded: FindingsLoad, files_dir: &Path, ascii: bool) -> Data {
    let c = |s: &str| clean_line(s, ascii);
    let items: Vec<Item> = loaded
        .findings
        .into_iter()
        .map(|f| Item {
            title: c(&f.title),
            path: c(&f.file_path),
            slug: c(&f.vuln_slug),
            finding: f,
        })
        .collect();
    let errors = loaded
        .error_records
        .iter()
        .map(|e: &ErrorRecord| ErrorItem {
            path: c(&e.file_path),
            run: e
                .last_analysis
                .as_ref()
                .and_then(|a| a.run_id.as_deref())
                .or(e.last_scanned_run_id.as_deref())
                .map(c),
            scanned_at: e.last_scanned_at.as_deref().map(c),
            candidates: e.candidate_count,
        })
        .collect();
    let mut by_path: BTreeMap<PathBuf, BadRecord> = BTreeMap::new();
    for w in &loaded.warnings {
        let rel = w.path.strip_prefix(files_dir).unwrap_or(&w.path);
        let entry = by_path.entry(w.path.clone()).or_insert_with(|| BadRecord {
            path: c(&rel.to_string_lossy()),
            messages: Vec::new(),
            unreadable: false,
        });
        entry.unreadable |= is_file_level(w);
        entry
            .messages
            .push(crate::ui::clean::clean(&w.message, ascii));
    }
    let mut bad: Vec<BadRecord> = by_path.into_values().collect();
    // Unreadable records first: they can hide whole files of findings.
    bad.sort_by_key(|b| !b.unreadable);
    let choices = |raw: Vec<&str>| {
        let mut v: Vec<Choice> = raw
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(|s| Choice {
                raw: s.to_string(),
                shown: c(s),
            })
            .collect();
        v.sort_by(|a, b| a.raw.cmp(&b.raw));
        v.dedup();
        v
    };
    let slugs = choices(items.iter().map(|i| i.finding.vuln_slug.as_str()).collect());
    let agents = choices(
        items
            .iter()
            .filter_map(|i| i.finding.agent_type())
            .collect(),
    );
    Data {
        items,
        errors,
        bad,
        slugs,
        agents,
    }
}

/// 4212 -> "4,212".
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
