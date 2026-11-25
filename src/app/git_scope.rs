//! What git does when enrich ends (deepsec 2.3.16 cli.mjs
//! commitAndPushData): in the workspace data folder deepsec runs `git add
//! -A`, `git commit`, `git pull --rebase origin <branch>` and `git push
//! origin HEAD:<branch>`. The Review reads these facts and shows them
//! (DESIGN.md §7, §8.6); the launch reads them again and
//! refuses when anything differs from what the user confirmed (F3).
//!
//! What cannot be guaranteed after the launch: deepsec pushes only when
//! enrich has finished, minutes later, from its own process. Between the
//! launch check and that push anyone who can write the data repository or
//! the user's git config (or the workspace `.env` files, or the
//! environment of deepsec) can change the remote, the settings or the hooks,
//! and deepsec-tui cannot hold the repository or check again. The check
//! closes the gap between the Review and the launch only.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::ui::clean::clean_line;
use crate::ui::widgets::tilde;

/// The facts the user confirms by typing push, as read from git.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitFacts {
    /// The work tree top (canonical); it is the data folder itself.
    pub top: PathBuf,
    /// `git remote get-url --push --all origin`, raw lines (URL rewrites
    /// such as pushInsteadOf applied by git). Shown without credentials.
    pub push_urls: Vec<String>,
    /// Settings that are set but do not change this push, one plain line
    /// each, for the git block (F14).
    pub notes: Vec<String>,
    /// A digest of every effective setting with its value (`git config
    /// -z --list`, all scopes, includes followed): a value changed under
    /// an unchanged key (an SSH command, a proxy, a filter command) since
    /// the Review refuses the launch. Never shown (values can hold
    /// secrets).
    pub settings: u64,
}

/// The result of reading the data repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitRead {
    Facts(GitFacts),
    /// No repository, or no remote named origin.
    Missing,
    /// enrich must not run here: why, naming the fix (cleaned), and the
    /// short reason after the disabled button.
    Refused {
        why: String,
        button: String,
    },
}

/// What a launch checks: the facts and the branch as the Review showed
/// them when the user pressed Enrich and push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmed {
    pub facts: GitFacts,
    pub branch: String,
}

/// A URL without the user and password part (`https://user:token@host`).
pub fn strip_credentials(url: &str) -> String {
    if let Some(i) = url.find("://") {
        let (scheme, rest) = url.split_at(i + 3);
        let host_end = rest.find('/').unwrap_or(rest.len());
        if let Some(at) = rest[..host_end].rfind('@') {
            return format!("{scheme}{}", &rest[at + 1..]);
        }
    }
    url.to_string()
}

/// The branch deepsec pushes: `DEEPSEC_DATA_BRANCH ?? "main"`, read from the
/// process environment when cli.mjs loads (before it reads .env files), and
/// refused by deepsec unless it matches `^[A-Za-z0-9._/-]+$` (cli.mjs
/// data-commit). An empty value is not replaced by main (`??`), so it is
/// refused too. Err holds the cleaned message.
pub fn data_branch(raw: Option<&OsStr>, ascii: bool) -> Result<String, String> {
    let Some(raw) = raw else {
        return Ok("main".into());
    };
    match raw.to_str() {
        Some(b)
            if !b.is_empty()
                && b.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._/-".contains(&c)) =>
        {
            Ok(b.to_string())
        }
        _ => Err(format!(
            "DEEPSEC_DATA_BRANCH is set to \"{}\", which deepsec refuses (only letters, digits and . _ / - are allowed). Set it to a branch name or unset it (main), then start deepsec-tui again.",
            clean_line(&raw.to_string_lossy(), ascii)
        )),
    }
}

/// The variable names a dotenv file sets, without reading their values:
/// `[export ]NAME=` or `NAME:` lines, as dotenv parses them.
pub fn env_file_keys(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for line in text.lines() {
        let l = line.trim_start();
        let l = l.strip_prefix("export ").map_or(l, str::trim_start);
        let end = l
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
            .unwrap_or(l.len());
        if end > 0 && matches!(l[end..].trim_start().chars().next(), Some('=' | ':')) {
            keys.push(l[..end].to_string());
        }
    }
    keys
}

/// Names that deepsec's dotenv start (`.env.local`, then `.env`, in the
/// folder it runs in; cli.mjs src/cli.ts) adds to its environment because
/// they are not set already: (file name, variable name).
pub fn env_file_additions(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for file in [".env.local", ".env"] {
        if let Ok(text) = std::fs::read_to_string(dir.join(file)) {
            for k in env_file_keys(&text) {
                if std::env::var_os(&k).is_none() {
                    out.push((file.to_string(), k));
                }
            }
        }
    }
    out
}

/// The longest one of these checks may take, and the most it may print.
const GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const GIT_MAX_OUTPUT: usize = 1024 * 1024;

/// git with the repository's real configuration and the process
/// environment (these checks must see the real hooks path, URL rewrites
/// and push settings), but bounded through the git reader's runner
/// (`crate::gitfacts::run_bounded`): stdin closed, a timeout, an output
/// cap, its process group killed at the end. None of the reader's
/// overrides is added. None when git could not run, timed out or printed
/// too much: every caller treats that as a refusal, never as "not set".
fn git(dir: &Path, args: &[&str]) -> Option<crate::gitfacts::Output> {
    let mut cmd = std::process::Command::new("git");
    cmd.current_dir(dir).args(args);
    let now = std::time::Instant::now();
    crate::gitfacts::run_bounded(
        cmd,
        args.join(" "),
        now + GIT_TIMEOUT,
        GIT_TIMEOUT,
        GIT_MAX_OUTPUT,
    )
    .ok()
}

/// One git config value as git itself reads it (every scope): Ok(None)
/// when unset (exit 1), Err when git cannot read it (a bad value).
fn config(dir: &Path, args: &[&str]) -> Result<Vec<String>, ()> {
    let mut all = vec!["config"];
    all.extend_from_slice(args);
    match git(dir, &all) {
        Some(o) if o.code == Some(0) => Ok(String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(str::to_string)
            .collect()),
        Some(o) if o.code == Some(1) => Ok(Vec::new()),
        _ => Err(()),
    }
}

/// Why the hooks folder gave no inventory.
enum HooksUnknown {
    /// git could not say where the hooks are (failed, timed out, too much).
    NoAnswer,
    /// The folder exists but cannot be listed (or an entry cannot be read):
    /// git can still run a hook it knows by name there.
    Unlistable(PathBuf, std::io::Error),
}

/// Git hooks that may run when deepsec commits, rebases and pushes: every
/// executable file in git's hooks folder (core.hooksPath when set) except
/// the `.sample` files git installs. Sorted names; none when the folder
/// does not exist. An error when git cannot say where its hooks are or the
/// folder cannot be listed in full (the caller refuses).
///
/// The path is git's raw bytes less exactly one line end (a name may itself
/// end in CR or LF, or not be UTF-8). A hooks path that is not a folder
/// (`core.hooksPath=/dev/null`, the usual way to turn hooks off) holds no
/// hook.
fn active_hooks(data: &Path) -> Result<(PathBuf, Vec<String>), HooksUnknown> {
    use std::os::unix::ffi::OsStrExt;
    let dir = git(data, &["rev-parse", "--git-path", "hooks"])
        .filter(|o| o.code == Some(0))
        .and_then(|o| {
            let raw = o.stdout.strip_suffix(b"\n")?;
            (!raw.is_empty()).then(|| data.join(OsStr::from_bytes(raw)))
        })
        .ok_or(HooksUnknown::NoAnswer)?;
    let unlistable = |e| HooksUnknown::Unlistable(dir.clone(), e);
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((dir, Vec::new())),
        Err(e) if e.raw_os_error() == Some(libc::ENOTDIR) => {
            // Not a folder (a device such as /dev/null, or a file): git
            // finds no hook there. Anything else (permission, I/O) refuses.
            return match std::fs::metadata(&dir) {
                Ok(m) if !m.is_dir() => Ok((dir, Vec::new())),
                _ => Err(unlistable(e)),
            };
        }
        Err(e) => return Err(unlistable(e)),
    };
    let mut names = Vec::new();
    for e in rd {
        let e = e.map_err(unlistable)?;
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".sample") && crate::app::ctx::is_executable(&e.path()) {
            names.push(name);
        }
    }
    names.sort();
    Ok((dir, names))
}

/// The `<name>`s of config keys `<section>.<name>.<var>` that match
/// pattern (key names only, every scope), sorted, without repeats.
fn config_names(data: &Path, pattern: &str) -> Result<Vec<String>, ()> {
    let keys = config(data, &["--name-only", "--get-regexp", pattern])?;
    let mut names: Vec<String> = keys
        .iter()
        .filter_map(|k| {
            let (_, rest) = k.split_once('.')?;
            let (name, _) = rest.rsplit_once('.')?;
            Some(name.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// The git settings of the data repository that widen or change deepsec's
/// `git push origin HEAD:<branch>`. Err: refuse enrich, with
/// (why, button). Ok: the lines to show for settings that are set but do
/// not change this push.
///
/// Per setting:
/// - push.followTags true: the push also sends every annotated tag that is
///   reachable and missing on the remote, with its message. Refused: the
///   tags are not known here. Fix: `git config push.followTags false`.
/// - remote.origin.mirror true: git pushes every ref, or refuses the push
///   after the commit (`--mirror can't be combined with refspecs`).
///   Refused. Fix: `git config --unset remote.origin.mirror`.
/// - push.recurseSubmodules on-demand or only, or submodule.recurse true
///   without push.recurseSubmodules: the push also pushes submodules, to
///   their own remotes. Refused. Fix: `git config push.recurseSubmodules
///   no`.
/// - hooks (core.hooksPath or .git/hooks): any program can run on commit,
///   rebase and push. Refused. Fix: remove them or their execute bit. A
///   hooks folder that exists but cannot be listed: refused (git runs a
///   hook it finds by name).
/// - configured hooks (`hook.<name>.command` with `.event`, any scope; not
///   in the hooks folder): refused. Fix: `git config --remove-section
///   hook.<name>`.
/// - core.fsmonitor naming a program (not true or false): git add runs it.
///   Refused.
/// - remote.origin.receivepack or remote.origin.uploadpack: the program
///   git runs for push and pull (locally for a local remote). Refused.
/// - commit.gpgSign or push.gpgSign (git runs the signing program),
///   core.sshCommand (run to reach origin over ssh), filter drivers with a
///   clean or process command (git add runs them for files whose
///   attributes name them), http.proxy and remote.origin.proxy (the push
///   goes through them): shown.
/// - remote.origin.push refspecs and remote.pushDefault: shown. git does not
///   use them here, because deepsec names the remote (origin) and the
///   refspec (HEAD:<branch>) on the command line.
pub fn push_settings(data: &Path, ascii: bool) -> Result<Vec<String>, (String, String)> {
    let shown = clean_line(&tilde(data), ascii);
    let unreadable = |key: &str| {
        (
            format!(
                "git cannot read the setting {key} in {shown}, so deepsec-tui cannot tell what the push would send. Fix it (git config {key}), then open this review again."
            ),
            format!("fix the git setting {key} first"),
        )
    };
    let get = |args: &[&str], key: &str| config(data, args).map_err(|()| unreadable(key));
    let is_true = |v: &[String]| v.last().is_some_and(|v| v == "true");
    if is_true(&get(
        &["--bool", "--get", "push.followTags"],
        "push.followTags",
    )?) {
        return Err((
            format!(
                "push.followTags is on for {shown}, so git push would also publish every annotated tag reachable from the commit, with its message. Turn it off there (git config push.followTags false), then open this review again."
            ),
            "turn off push.followTags first".into(),
        ));
    }
    if is_true(&get(
        &["--bool", "--get", "remote.origin.mirror"],
        "remote.origin.mirror",
    )?) {
        return Err((
            format!(
                "remote.origin.mirror is on for {shown}, so git push would mirror every ref, or fail after the commit. Turn it off there (git config --unset remote.origin.mirror), then open this review again."
            ),
            "turn off remote.origin.mirror first".into(),
        ));
    }
    let recurse = get(
        &["--get", "push.recurseSubmodules"],
        "push.recurseSubmodules",
    )?;
    let sub_recurse = is_true(&get(
        &["--bool", "--get", "submodule.recurse"],
        "submodule.recurse",
    )?);
    let pushes_submodules = match recurse.last().map(String::as_str) {
        Some("on-demand" | "only") => true,
        Some(_) => false,
        None => sub_recurse,
    };
    if pushes_submodules {
        return Err((
            format!(
                "git push in {shown} would also push submodules to their own remotes (push.recurseSubmodules or submodule.recurse). Turn it off there (git config push.recurseSubmodules no), then open this review again."
            ),
            "turn off pushing submodules first".into(),
        ));
    }
    let configured = config_names(data, r"^hook\.").map_err(|()| unreadable("hook.*"))?;
    if !configured.is_empty() {
        let names: Vec<String> = configured
            .iter()
            .map(|h| format!("hook.{}", clean_line(h, ascii)))
            .collect();
        return Err((
            format!(
                "Configured git hooks for {shown} can run any program when deepsec commits and pushes: {}. Remove them (git config --remove-section hook.<name>, in the file git config --show-origin names), then open this review again.",
                names.join(", ")
            ),
            "remove the configured git hooks first".into(),
        ));
    }
    let fsmonitor = get(&["--get", "core.fsmonitor"], "core.fsmonitor")?;
    if let Some(v) = fsmonitor.last() {
        let flag = matches!(
            v.to_ascii_lowercase().as_str(),
            "" | "true" | "false" | "yes" | "no" | "on" | "off" | "1" | "0"
        );
        if !flag {
            return Err((
                format!(
                    "core.fsmonitor names a program for {shown}, and git add runs it when deepsec commits. Turn it off there (git config core.fsmonitor false), then open this review again."
                ),
                "turn off core.fsmonitor first".into(),
            ));
        }
    }
    for key in ["remote.origin.receivepack", "remote.origin.uploadpack"] {
        if !get(&["--get", key], key)?.is_empty() {
            return Err((
                format!(
                    "{key} is set for {shown}, so git runs that program when deepsec pulls or pushes. Remove it there (git config --unset {key}), then open this review again."
                ),
                format!("remove {key} first"),
            ));
        }
    }
    let (hooks_dir, hooks) = match active_hooks(data) {
        Ok(h) => h,
        Err(HooksUnknown::NoAnswer) => {
            return Err((
                format!(
                    "git could not say where the hooks of {shown} are (it failed, took over {} s or printed too much), so deepsec-tui cannot tell which programs a commit would run. Open this review again.",
                    GIT_TIMEOUT.as_secs()
                ),
                "git did not answer".into(),
            ));
        }
        Err(HooksUnknown::Unlistable(dir, e)) => {
            return Err((
                format!(
                    "The git hooks folder {} cannot be listed ({e}), so deepsec-tui cannot tell which programs a commit would run (git still runs a hook it finds by name). Make it readable or remove it, then open this review again.",
                    clean_line(&tilde(&dir), ascii)
                ),
                "make the git hooks folder readable first".into(),
            ));
        }
    };
    if !hooks.is_empty() {
        let names: Vec<String> = hooks
            .iter()
            .map(|h| clean_line(h, ascii).into_string())
            .collect();
        return Err((
            format!(
                "Git hooks in {} can run any program when deepsec commits and pushes: {}. Remove them or their execute bit (or unset core.hooksPath), then open this review again.",
                clean_line(&tilde(&hooks_dir), ascii),
                names.join(", ")
            ),
            "remove the git hooks first".into(),
        ));
    }
    let mut ignored: Vec<String> = Vec::new();
    for (args, key) in [
        (
            &["--get-all", "remote.origin.push"][..],
            "remote.origin.push",
        ),
        (&["--get", "remote.pushDefault"][..], "remote.pushDefault"),
    ] {
        if !get(args, key)?.is_empty() {
            ignored.push(key.to_string());
        }
    }
    let mut notes = Vec::new();
    // Booleans as git reads them (a key without a value is true).
    if is_true(&get(
        &["--type=bool", "--get", "commit.gpgSign"],
        "commit.gpgSign",
    )?) {
        notes.push(
            "commit.gpgSign is on; git runs the signing program (gpg.program) for deepsec's commit."
                .into(),
        );
    }
    // push.gpgSign is a boolean or "if-asked" (sign when the remote
    // supports it).
    let push_sign = get(&["--get", "push.gpgSign"], "push.gpgSign")?;
    let if_asked = push_sign
        .last()
        .is_some_and(|v| v.eq_ignore_ascii_case("if-asked"));
    if if_asked
        || (!push_sign.is_empty()
            && is_true(&get(
                &["--type=bool", "--get", "push.gpgSign"],
                "push.gpgSign",
            )?))
    {
        notes.push(format!(
            "push.gpgSign is {}; git runs the signing program (gpg.program) for deepsec's push.",
            if if_asked { "if-asked" } else { "on" }
        ));
    }
    if !get(&["--get", "core.sshCommand"], "core.sshCommand")?.is_empty() {
        notes.push("core.sshCommand is set; git runs it to reach origin over ssh.".into());
    }
    let filters = config_names(data, r"^filter\..*\.(clean|process)$")
        .map_err(|()| unreadable("filter.*"))?;
    if !filters.is_empty() {
        let names: Vec<String> = filters
            .iter()
            .map(|f| format!("filter.{}", clean_line(f, ascii)))
            .collect();
        notes.push(format!(
            "Filter drivers are set ({}); git add runs them for files whose attributes name them.",
            names.join(", ")
        ));
    }
    for key in ["http.proxy", "remote.origin.proxy"] {
        if !get(&["--get", key], key)?.is_empty() {
            notes.push(format!("{key} is set; the push goes through that proxy."));
        }
    }
    if !ignored.is_empty() {
        notes.push(format!(
            "{} {} set; git ignores {} here, because deepsec names origin and HEAD:<branch>.",
            ignored.join(" and "),
            if ignored.len() == 1 { "is" } else { "are" },
            if ignored.len() == 1 { "it" } else { "them" },
        ));
    }
    Ok(notes)
}

/// Read what git will do when deepsec runs `git add -A`, `commit`,
/// `pull` and `push origin` in data: refused unless data is the top of
/// its own work tree (else `git add -A` stages the whole outer work tree,
/// review F2), the workspace .env files leave git's environment alone, and
/// no setting widens the push (F14); then the push URLs of origin (F3).
pub fn read(data: &Path, ws_dir: &Path, ascii: bool) -> GitRead {
    let shown = clean_line(&tilde(data), ascii);
    if let Some((file, key)) = env_file_additions(ws_dir)
        .into_iter()
        .find(|(_, k)| k.starts_with("GIT_"))
    {
        return GitRead::Refused {
            why: format!(
                "The workspace file {file} sets {}, and deepsec loads it before it runs git, so git could commit and push something other than {shown}. Remove it from {file}.",
                clean_line(&key, ascii)
            ),
            button: format!("remove {} from {} first", clean_line(&key, ascii), file),
        };
    }
    // git that could not run, timed out or printed too much is not "no
    // repository": it refuses.
    let no_answer = || GitRead::Refused {
        why: format!(
            "git did not answer in {shown} (it could not run, took over {} s or printed too much), so deepsec-tui cannot tell what the push would do. Open this review again.",
            GIT_TIMEOUT.as_secs()
        ),
        button: "git did not answer".into(),
    };
    let top = match git(data, &["rev-parse", "--show-toplevel"]) {
        Some(o) if o.code == Some(0) => String::from_utf8_lossy(&o.stdout)
            .trim_end_matches(['\n', '\r'])
            .to_string(),
        Some(_) => return GitRead::Missing,
        None => return no_answer(),
    };
    let top_real = std::fs::canonicalize(&top);
    let same = match (&top_real, std::fs::canonicalize(data)) {
        (Ok(a), Ok(b)) => *a == b,
        _ => false,
    };
    let top_real = match top_real {
        Ok(t) if same => t,
        _ => {
            return GitRead::Refused {
                why: format!(
                    "{shown} is inside the git work tree {}, not the top of its own repository. deepsec's git add -A would also commit and push files outside the data folder. Make the data folder its own repository (git init there), then open this review again.",
                    clean_line(&tilde(Path::new(&top)), ascii)
                ),
                button: "make the data folder its own git repository first".into(),
            };
        }
    };
    let push_urls: Vec<String> =
        match git(data, &["remote", "get-url", "--push", "--all", "origin"]) {
            Some(o) if o.code == Some(0) => String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .collect(),
            Some(_) => return GitRead::Missing,
            None => return no_answer(),
        };
    if push_urls.is_empty() {
        return GitRead::Refused {
            why: format!(
                "git did not say where origin pushes in {shown}. Check git remote -v there."
            ),
            button: "fix the git remote first".into(),
        };
    }
    match push_settings(data, ascii) {
        Ok(notes) => {
            let Some(settings) = settings_digest(data) else {
                return no_answer();
            };
            GitRead::Facts(GitFacts {
                top: top_real,
                push_urls,
                notes,
                settings,
            })
        }
        Err((why, button)) => GitRead::Refused { why, button },
    }
}

/// The digest of [GitFacts::settings]; None when git did not answer.
fn settings_digest(data: &Path) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let o = git(data, &["config", "-z", "--list"])?;
    // Exit 1 with nothing printed: no setting at all.
    if o.code != Some(0) && !(o.code == Some(1) && o.stdout.is_empty()) {
        return None;
    }
    let mut h = std::hash::DefaultHasher::new();
    o.stdout.hash(&mut h);
    Some(h.finish())
}

/// The launch check: read the facts and the branch again and
/// compare them with what the user confirmed. Err: why nothing starts.
pub fn recheck(
    confirmed: &Confirmed,
    data: &Path,
    ws_dir: &Path,
    ascii: bool,
) -> Result<(), String> {
    let again = "Nothing was started; open the review again and check what it shows.";
    let now = read(data, ws_dir, ascii);
    let facts = match now {
        GitRead::Facts(f) => f,
        GitRead::Missing => {
            return Err(format!(
                "The git remote of {} is gone since the review. {again}",
                clean_line(&tilde(data), ascii)
            ));
        }
        GitRead::Refused { why, .. } => return Err(format!("Since the review: {why}")),
    };
    let mut changed = Vec::new();
    if facts.top != confirmed.facts.top {
        changed.push("the git repository");
    }
    if facts.push_urls != confirmed.facts.push_urls {
        changed.push("where origin pushes");
    }
    if facts.notes != confirmed.facts.notes || facts.settings != confirmed.facts.settings {
        changed.push("the git push settings");
    }
    match data_branch(std::env::var_os("DEEPSEC_DATA_BRANCH").as_deref(), ascii) {
        Ok(b) if b == confirmed.branch => {}
        _ => changed.push("the branch"),
    }
    if changed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "The git facts you confirmed for enrich changed since the review ({}). {again}",
            changed.join(", ")
        ))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn git_ok(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    /// A data folder that is its own repository with an origin remote.
    fn repo() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::TempDir::new().unwrap();
        let data = std::fs::canonicalize(tmp.path()).unwrap().join("data");
        std::fs::create_dir_all(&data).unwrap();
        git_ok(&data, &["init", "-q"]);
        git_ok(
            &data,
            &["remote", "add", "origin", "https://example.invalid/d.git"],
        );
        (tmp, data)
    }

    fn refused(data: &Path) -> String {
        match read(data, data, true) {
            GitRead::Refused { why, .. } => why,
            other => panic!("{other:?}"),
        }
    }

    fn exe(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::testprog::write_program(path, "#!/bin/sh\n");
    }

    // The checks are bounded: a value git prints beyond the cap
    // is a refusal, not a setting that is absent or harmless.
    #[test]
    fn output_beyond_the_cap_refuses() {
        if crate::gitfacts::testgit::git_or_skip("output_beyond_the_cap_refuses").is_none() {
            return;
        }
        let (_t, data) = repo();
        let line = format!("\tpush = refs/heads/{}:refs/heads/x\n", "b".repeat(64));
        let mut text = std::fs::read_to_string(data.join(".git/config")).unwrap();
        text.push_str("[remote \"origin\"]\n");
        for _ in 0..(GIT_MAX_OUTPUT / 64 + 10) {
            text.push_str(&line);
        }
        std::fs::write(data.join(".git/config"), text).unwrap();
        assert!(
            !matches!(read(&data, &data, true), GitRead::Facts(_)),
            "a capped answer must not pass"
        );
    }

    // Settings that widen the push or run programs refuse
    // enrich with the fix named; push refspecs and remote.pushDefault, which
    // git ignores for deepsec's explicit `git push origin HEAD:<branch>`,
    // are shown.
    #[test]
    fn push_widening_settings_refuse_or_show() {
        if crate::gitfacts::testgit::git_or_skip("push_widening_settings_refuse_or_show").is_none()
        {
            return;
        }
        let (_t, data) = repo();
        let GitRead::Facts(f) = read(&data, &data, true) else {
            panic!("a plain repository is fine")
        };
        assert!(f.notes.is_empty(), "{:?}", f.notes);

        git_ok(&data, &["config", "push.followTags", "true"]);
        assert!(refused(&data).contains("git config push.followTags false"));
        git_ok(&data, &["config", "push.followTags", "false"]);

        git_ok(&data, &["config", "remote.origin.mirror", "true"]);
        assert!(refused(&data).contains("remote.origin.mirror"));
        git_ok(&data, &["config", "--unset", "remote.origin.mirror"]);

        git_ok(&data, &["config", "push.recurseSubmodules", "on-demand"]);
        assert!(refused(&data).contains("push.recurseSubmodules no"));
        git_ok(&data, &["config", "--unset", "push.recurseSubmodules"]);
        git_ok(&data, &["config", "submodule.recurse", "true"]);
        assert!(refused(&data).contains("submodules"));
        git_ok(&data, &["config", "push.recurseSubmodules", "no"]);
        assert!(matches!(read(&data, &data, true), GitRead::Facts(_)));

        // Hooks: a sample is fine; an executable hook refuses, also through
        // core.hooksPath.
        exe(&data.join(".git/hooks/pre-push.sample"));
        assert!(matches!(read(&data, &data, true), GitRead::Facts(_)));
        exe(&data.join(".git/hooks/pre-push"));
        assert!(refused(&data).contains("pre-push"));
        std::fs::remove_file(data.join(".git/hooks/pre-push")).unwrap();
        let hooks = data.parent().unwrap().join("myhooks");
        exe(&hooks.join("post-commit"));
        git_ok(
            &data,
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        );
        assert!(refused(&data).contains("post-commit"));
        git_ok(&data, &["config", "--unset", "core.hooksPath"]);

        git_ok(
            &data,
            &[
                "config",
                "--add",
                "remote.origin.push",
                "refs/heads/*:refs/heads/*",
            ],
        );
        git_ok(&data, &["config", "remote.pushDefault", "elsewhere"]);
        let GitRead::Facts(f) = read(&data, &data, true) else {
            panic!("refspecs are shown, not refused")
        };
        assert_eq!(f.notes.len(), 1, "{:?}", f.notes);
        assert!(f.notes[0].contains("remote.origin.push and remote.pushDefault"));
    }

    // The rest of what can run a program or redirect
    // at commit, pull and push. Refused: configured hooks (hook.<name>.*,
    // which the hooks folder does not show), an fsmonitor program, a
    // receive-pack or upload-pack program for origin, and a hooks folder
    // that cannot be listed (a missing one is fine). Shown: signing (runs
    // the gpg program), an ssh command, filter drivers, proxies.
    #[test]
    fn configured_hooks_and_programs_refuse_or_show() {
        if crate::gitfacts::testgit::git_or_skip("configured_hooks_and_programs_refuse_or_show")
            .is_none()
        {
            return;
        }
        let (_t, data) = repo();
        git_ok(&data, &["config", "hook.audit.command", "/bin/true"]);
        git_ok(&data, &["config", "hook.audit.event", "pre-push"]);
        assert!(refused(&data).contains("hook.audit"));
        git_ok(&data, &["config", "--remove-section", "hook.audit"]);

        git_ok(&data, &["config", "core.fsmonitor", "/bin/true"]);
        assert!(refused(&data).contains("core.fsmonitor"));
        git_ok(&data, &["config", "core.fsmonitor", "false"]);
        assert!(matches!(read(&data, &data, true), GitRead::Facts(_)));

        for key in ["remote.origin.receivepack", "remote.origin.uploadpack"] {
            git_ok(&data, &["config", key, "/bin/true"]);
            assert!(refused(&data).contains(key), "{key}");
            git_ok(&data, &["config", "--unset", key]);
        }

        let hooks = data.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::set_permissions(&hooks, std::fs::Permissions::from_mode(0o100)).unwrap();
        let why = refused(&data);
        std::fs::set_permissions(&hooks, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(why.contains("cannot be listed"), "{why}");
        std::fs::remove_dir_all(&hooks).unwrap();
        assert!(matches!(read(&data, &data, true), GitRead::Facts(_)));

        git_ok(&data, &["config", "commit.gpgSign", "true"]);
        git_ok(&data, &["config", "core.sshCommand", "ssh -i key"]);
        git_ok(
            &data,
            &["config", "filter.lfs.clean", "git-lfs clean -- %f"],
        );
        git_ok(&data, &["config", "http.proxy", "http://proxy.invalid"]);
        let GitRead::Facts(f) = read(&data, &data, true) else {
            panic!("shown, not refused")
        };
        let all = f.notes.join("\n");
        for key in [
            "commit.gpgSign",
            "core.sshCommand",
            "filter.lfs",
            "http.proxy",
        ] {
            assert!(all.contains(key), "{key}: {all}");
        }
    }

    // The launch check refuses a push URL, a setting or a
    // repository that changed since the review.
    #[test]
    fn recheck_refuses_changed_facts() {
        if crate::gitfacts::testgit::git_or_skip("recheck_refuses_changed_facts").is_none() {
            return;
        }
        let (_t, data) = repo();
        let GitRead::Facts(facts) = read(&data, &data, true) else {
            panic!()
        };
        let branch = data_branch(std::env::var_os("DEEPSEC_DATA_BRANCH").as_deref(), true).unwrap();
        let c = Confirmed { facts, branch };
        assert_eq!(recheck(&c, &data, &data, true), Ok(()));
        git_ok(
            &data,
            &[
                "config",
                "remote.origin.pushurl",
                "https://other.example.invalid/d.git",
            ],
        );
        let e = recheck(&c, &data, &data, true).unwrap_err();
        assert!(e.contains("where origin pushes"), "{e}");
        git_ok(&data, &["config", "--unset", "remote.origin.pushurl"]);
        git_ok(&data, &["config", "push.followTags", "true"]);
        let e = recheck(&c, &data, &data, true).unwrap_err();
        assert!(e.contains("push.followTags"), "{e}");
        git_ok(&data, &["config", "--unset", "push.followTags"]);
        git_ok(&data, &["remote", "remove", "origin"]);
        let e = recheck(&c, &data, &data, true).unwrap_err();
        assert!(e.contains("gone since the review"), "{e}");
    }

    // Requirement (Astra F19): the hooks folder is the exact path git
    // prints (raw bytes, one line end removed): a name ending in CR or one
    // that is not UTF-8 is listed there (the hooks are never run); a
    // hooks path that is not a folder (core.hooksPath=/dev/null) holds
    // no hook and does not block enrich.
    #[test]
    fn the_hooks_folder_is_the_exact_path_git_names() {
        use std::os::unix::ffi::OsStrExt;
        if crate::gitfacts::testgit::git_or_skip("the_hooks_folder_is_the_exact_path_git_names")
            .is_none()
        {
            return;
        }
        let (_t, data) = repo();
        let odd = data.parent().unwrap().join("hooks\r");
        exe(&odd.join("pre-push"));
        git_ok(&data, &["config", "core.hooksPath", odd.to_str().unwrap()]);
        let why = refused(&data);
        assert!(why.contains("pre-push"), "{why}");
        let bad = data.parent().unwrap().join(OsStr::from_bytes(b"hooks\xff"));
        exe(&bad.join("pre-commit"));
        let ok = std::process::Command::new("git")
            .current_dir(&data)
            .arg("config")
            .arg("core.hooksPath")
            .arg(bad.as_os_str())
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let why = refused(&data);
        assert!(why.contains("pre-commit"), "{why}");
        git_ok(&data, &["config", "core.hooksPath", "/dev/null"]);
        assert!(
            matches!(read(&data, &data, true), GitRead::Facts(_)),
            "{:?}",
            read(&data, &data, true)
        );
    }

    // Requirement (Astra F20): signing as git reads it (a commit.gpgSign
    // without a value is on; push.gpgSign may be if-asked), and a value
    // changed under an unchanged key since the review refuses the launch.
    #[test]
    fn signing_as_git_reads_it_and_a_changed_value_refuses() {
        if crate::gitfacts::testgit::git_or_skip(
            "signing_as_git_reads_it_and_a_changed_value_refuses",
        )
        .is_none()
        {
            return;
        }
        let (_t, data) = repo();
        let mut cfg = std::fs::OpenOptions::new()
            .append(true)
            .open(data.join(".git/config"))
            .unwrap();
        std::io::Write::write_all(&mut cfg, b"[commit]\n\tgpgSign\n").unwrap();
        drop(cfg);
        git_ok(&data, &["config", "push.gpgSign", "if-asked"]);
        git_ok(&data, &["config", "core.sshCommand", "ssh -i key-a"]);
        let GitRead::Facts(facts) = read(&data, &data, true) else {
            panic!("shown, not refused")
        };
        let all = facts.notes.join("\n");
        assert!(all.contains("commit.gpgSign is on"), "{all}");
        assert!(all.contains("push.gpgSign is if-asked"), "{all}");
        let branch = data_branch(std::env::var_os("DEEPSEC_DATA_BRANCH").as_deref(), true).unwrap();
        let c = Confirmed { facts, branch };
        assert_eq!(recheck(&c, &data, &data, true), Ok(()));
        git_ok(&data, &["config", "core.sshCommand", "ssh -i key-b"]);
        let e = recheck(&c, &data, &data, true).unwrap_err();
        assert!(e.contains("the git push settings"), "{e}");
        assert!(!e.contains("key-"), "values are never shown: {e}");
    }
}
