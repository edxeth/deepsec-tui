//! Parsers for git's NUL-separated output. Pure; no git is run here.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// The git mode of a submodule (gitlink) entry.
pub const GITLINK: u32 = 0o160000;

/// One record of `--raw -z` diff output (diff-index, diff-files, diff-tree)
/// without rename detection: `:<old mode> <new mode> <old oid> <new oid>
/// <status>\0<path>\0`. A rename or copy record (`R`/`C` with a score)
/// carries two paths; `path` is then the new one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawEntry {
    pub old_mode: u32,
    pub new_mode: u32,
    pub old_oid: String,
    pub new_oid: String,
    /// The status letter: A, C, D, M, R, T, U or X.
    pub status: u8,
    /// Raw path bytes as git printed them (relative to where git ran, with
    /// --relative).
    pub path: Vec<u8>,
}

/// Parse `--raw -z` output. Err names the first record that does not parse.
pub fn raw_diff(out: &[u8]) -> Result<Vec<RawEntry>, String> {
    let mut fields = out.split(|b| *b == 0);
    let mut entries = Vec::new();
    while let Some(head) = fields.next() {
        if head.is_empty() {
            // The output ends with a NUL, so the last split piece is empty.
            if fields.next().is_none() {
                break;
            }
            return Err("empty record".into());
        }
        let text = std::str::from_utf8(head).map_err(|_| "record head is not ASCII".to_string())?;
        let text = text
            .strip_prefix(':')
            .ok_or_else(|| format!("record {text:?} does not start with ':'"))?;
        let parts: Vec<&str> = text.split(' ').collect();
        let [om, nm, oo, no, st] = parts[..] else {
            return Err(format!("record {text:?} does not have five fields"));
        };
        let mode = |m: &str| {
            u32::from_str_radix(m, 8).map_err(|_| format!("bad mode {m:?} in record {text:?}"))
        };
        let status = *st
            .as_bytes()
            .first()
            .ok_or_else(|| format!("no status in record {text:?}"))?;
        let mut path = fields
            .next()
            .ok_or_else(|| format!("record {text:?} has no path"))?
            .to_vec();
        if matches!(status, b'R' | b'C') {
            path = fields
                .next()
                .ok_or_else(|| format!("record {text:?} has no second path"))?
                .to_vec();
        }
        if path.is_empty() {
            return Err(format!("record {text:?} has an empty path"));
        }
        entries.push(RawEntry {
            old_mode: mode(om)?,
            new_mode: mode(nm)?,
            old_oid: oo.to_string(),
            new_oid: no.to_string(),
            status,
            path,
        });
    }
    Ok(entries)
}

/// The non-empty items of NUL-terminated output (ls-files -z).
pub fn nul_items(out: &[u8]) -> Vec<Vec<u8>> {
    out.split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

/// `ls-files -z --stage` records: `<mode> <oid> <stage>\t<path>\0` -> (mode, path).
pub fn staged_index(out: &[u8]) -> Result<Vec<(u32, Vec<u8>)>, String> {
    nul_items(out)
        .into_iter()
        .map(|item| {
            let tab = item
                .iter()
                .position(|b| *b == b'\t')
                .ok_or_else(|| "ls-files record without a tab".to_string())?;
            let head = std::str::from_utf8(&item[..tab]).map_err(|_| "bad record".to_string())?;
            let mode = head
                .split(' ')
                .next()
                .and_then(|m| u32::from_str_radix(m, 8).ok())
                .ok_or_else(|| format!("bad ls-files record {head:?}"))?;
            Ok((mode, item[tab + 1..].to_vec()))
        })
        .collect()
}

/// A value printed on one line: the output without exactly one trailing
/// newline. Inner newlines (possible in a path) are kept.
pub fn one_line(out: &[u8]) -> &[u8] {
    out.strip_suffix(b"\n").unwrap_or(out)
}

/// The records of `git worktree list --porcelain -z`: one attribute per
/// NUL-terminated item, a record ended by an empty item. Each record starts
/// with `worktree <path>`; `branch <ref>`, `detached`, `bare` and
/// `prunable[ <reason>]` are kept; `HEAD`, `locked` and attributes a
/// later git adds are skipped.
pub fn worktrees(out: &[u8]) -> Result<Vec<super::Worktree>, String> {
    let mut list = Vec::new();
    let mut cur: Option<super::Worktree> = None;
    let mut items: Vec<&[u8]> = out.split(|b| *b == 0).collect();
    // The output ends in NUL: the last split piece is empty.
    if items.last().is_some_and(|i| i.is_empty()) {
        items.pop();
    }
    for item in items {
        if item.is_empty() {
            list.extend(cur.take());
            continue;
        }
        let (key, value) = match item.iter().position(|b| *b == b' ') {
            Some(i) => (&item[..i], Some(&item[i + 1..])),
            None => (item, None),
        };
        if key == b"worktree" {
            let path = value
                .filter(|v| !v.is_empty())
                .ok_or("a worktree without a path")?;
            list.extend(cur.take());
            cur = Some(super::Worktree {
                path: path_of(path),
                branch: None,
                detached: false,
                bare: false,
                prunable: None,
            });
            continue;
        }
        let Some(w) = cur.as_mut() else {
            return Err(format!(
                "{} before the first worktree",
                String::from_utf8_lossy(item)
            ));
        };
        match key {
            b"branch" => w.branch = value.map(os_of),
            b"detached" => w.detached = true,
            b"bare" => w.bare = true,
            b"prunable" => {
                w.prunable = Some(String::from_utf8_lossy(value.unwrap_or_default()).into_owned());
            }
            _ => {}
        }
    }
    list.extend(cur);
    Ok(list)
}

/// Raw bytes as a path (Unix: any bytes but NUL).
pub fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsString::from_vec(bytes.to_vec()))
}

/// Raw bytes as an OsString (ref names may hold any byte but a few).
pub fn os_of(bytes: &[u8]) -> OsString {
    OsString::from_vec(bytes.to_vec())
}

/// A list of files from git, cut to a length: the first entries in git's
/// order (sorted by path bytes), and how many more there are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileSet {
    /// Paths relative to the project root, raw bytes from git. Only files
    /// inside the project folder; never deleted ones; never submodules.
    pub files: Vec<PathBuf>,
    /// How many more files there are beyond [FileSet::files] ("and n more").
    pub more: usize,
    /// Files deleted in this set: left out of the list, counted here.
    pub deleted: usize,
}

impl FileSet {
    /// Every file in the set, listed or not.
    pub fn total(&self) -> usize {
        self.files.len() + self.more
    }
}

/// Collects paths in order, dropping repeats of the previous path (an
/// unmerged path appears once per stage) and cutting at max.
pub struct Collect {
    set: FileSet,
    max: usize,
    last: Option<Vec<u8>>,
}

impl Collect {
    pub fn new(max: usize) -> Self {
        Collect {
            set: FileSet::default(),
            max,
            last: None,
        }
    }

    pub fn file(&mut self, path: &[u8]) {
        if self.last.as_deref() == Some(path) {
            return;
        }
        self.last = Some(path.to_vec());
        if self.set.files.len() < self.max {
            self.set.files.push(path_of(path));
        } else {
            self.set.more += 1;
        }
    }

    pub fn deleted(&mut self) {
        self.set.deleted += 1;
    }

    pub fn finish(self) -> FileSet {
        self.set
    }
}

/// The file set of a diff: deleted entries counted, submodule entries
/// skipped, everything else listed.
pub fn diff_set(entries: &[RawEntry], max: usize) -> FileSet {
    let mut c = Collect::new(max);
    for e in entries {
        if e.status == b'D' {
            if e.old_mode != GITLINK {
                c.deleted();
            }
        } else if e.new_mode != GITLINK && !(e.new_mode == 0 && e.old_mode == GITLINK) {
            c.file(&e.path);
        }
    }
    c.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn encode(e: &RawEntry) -> Vec<u8> {
        let mut v = format!(
            ":{:06o} {:06o} {} {} {}",
            e.old_mode, e.new_mode, e.old_oid, e.new_oid, e.status as char
        )
        .into_bytes();
        v.push(0);
        v.extend_from_slice(&e.path);
        v.push(0);
        v
    }

    fn entry() -> impl Strategy<Value = RawEntry> {
        let modes = prop::sample::select(vec![0u32, 0o100644, 0o100755, 0o120000, GITLINK]);
        (
            modes.clone(),
            modes,
            "[0-9a-f]{40}",
            "[0-9a-f]{40}",
            prop::sample::select(b"ADMTUX".to_vec()),
            prop::collection::vec(1u8..=255, 1..40),
        )
            .prop_map(
                |(old_mode, new_mode, old_oid, new_oid, status, path)| RawEntry {
                    old_mode,
                    new_mode,
                    old_oid,
                    new_oid,
                    status,
                    path,
                },
            )
    }

    proptest! {
        // Requirement: any path bytes (spaces, newlines, non-UTF-8; only NUL
        // is impossible) come back unchanged from NUL-separated raw output.
        #[test]
        fn raw_diff_round_trips_any_path(entries in prop::collection::vec(entry(), 0..20)) {
            let out: Vec<u8> = entries.iter().flat_map(encode).collect();
            prop_assert_eq!(raw_diff(&out).unwrap(), entries);
        }

        // Requirement: the cap never loses a file: listed + more equals the
        // non-deleted, non-submodule entries, deleted ones are only counted,
        // and the list never exceeds the cap.
        #[test]
        fn file_set_counts_every_entry(entries in prop::collection::vec(entry(), 0..30), max in 0usize..10) {
            // Distinct paths, so no entry is a repeat of the previous one.
            let mut seen = std::collections::BTreeSet::new();
            let entries: Vec<RawEntry> = entries.into_iter().filter(|e| seen.insert(e.path.clone())).collect();
            let set = diff_set(&entries, max);
            let deleted = entries.iter().filter(|e| e.status == b'D' && e.old_mode != GITLINK).count();
            let listed = entries
                .iter()
                .filter(|e| e.status != b'D' && e.new_mode != GITLINK && !(e.new_mode == 0 && e.old_mode == GITLINK))
                .count();
            prop_assert_eq!(set.deleted, deleted);
            prop_assert_eq!(set.total(), listed);
            prop_assert!(set.files.len() <= max);
        }
    }

    fn worktree() -> impl Strategy<Value = super::super::Worktree> {
        (
            prop::collection::vec(1u8..=255, 1..30),
            prop::option::of(prop::collection::vec(1u8..=255, 1..20)),
            any::<bool>(),
            any::<bool>(),
            prop::option::of("[a-z ]{0,10}"),
        )
            .prop_map(|(p, b, detached, bare, prunable)| super::super::Worktree {
                path: path_of(&p),
                branch: b.map(|b| os_of(&b)),
                detached,
                bare,
                prunable,
            })
    }

    /// One record as `git worktree list --porcelain -z` prints it, with the
    /// HEAD and locked lines the parser skips.
    fn encode_worktree(w: &super::super::Worktree) -> Vec<u8> {
        use std::os::unix::ffi::OsStrExt;
        let mut v = b"worktree ".to_vec();
        v.extend_from_slice(w.path.as_os_str().as_bytes());
        v.push(0);
        v.extend_from_slice(b"HEAD 0123456789abcdef0123456789abcdef01234567\0");
        if w.bare {
            v.extend_from_slice(b"bare\0");
        }
        if let Some(b) = &w.branch {
            v.extend_from_slice(b"branch ");
            v.extend_from_slice(b.as_bytes());
            v.push(0);
        }
        if w.detached {
            v.extend_from_slice(b"detached\0");
        }
        v.extend_from_slice(b"locked some reason\0");
        match w.prunable.as_deref() {
            Some("") => v.extend_from_slice(b"prunable\0"),
            Some(p) => {
                v.extend_from_slice(b"prunable ");
                v.extend_from_slice(p.as_bytes());
                v.push(0);
            }
            None => {}
        }
        v.push(0);
        v
    }

    proptest! {
        // Requirement (worktree recipe): every record of `git worktree list
        // --porcelain -z` comes back with its path and branch bytes unchanged
        // (spaces, newlines, non-UTF-8; only NUL is impossible), its bare,
        // detached and prunable marks, and unknown lines skipped.
        #[test]
        fn worktrees_round_trip_any_path(list in prop::collection::vec(worktree(), 0..6)) {
            let out: Vec<u8> = list.iter().flat_map(encode_worktree).collect();
            prop_assert_eq!(worktrees(&out).unwrap(), list);
        }
    }

    // Requirement: a value on one line loses only its final newline, so a
    // path that ends in a newline keeps it.
    #[test]
    fn one_line_strips_exactly_one_newline() {
        assert_eq!(one_line(b"/a/b\n"), b"/a/b");
        assert_eq!(one_line(b"/a/b\n\n"), b"/a/b\n");
        assert_eq!(one_line(b""), b"");
    }
}
