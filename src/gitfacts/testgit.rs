//! For tests that need a real git: [git_or_skip] answers the git on PATH
//! when it is new enough for the reader ([super::MIN_VERSION]), else prints
//! why the test is skipped and answers None. A machine without git gets a
//! green suite that says what it did not test, not a panic.

use std::path::PathBuf;
use std::process::Command;

/// Whether a git on PATH answers `git version` (any version: the
/// fixtures that only make a repository need no more); false, after a
/// line on stderr naming the test, otherwise.
pub(crate) fn any_git_or_skip(test: &str) -> bool {
    let ok = Command::new("git")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipped {test}: no git on PATH answers `git version`");
    }
    ok
}

/// The git on PATH (an absolute entry) when it is git
/// [super::MIN_VERSION] or newer; None, after a line on stderr naming
/// the test, otherwise.
pub(crate) fn git_or_skip(test: &str) -> Option<PathBuf> {
    let (major, minor) = super::MIN_VERSION;
    let Some(git) = super::runner::find_git(std::env::var_os("PATH").as_deref()) else {
        eprintln!("skipped {test}: git is not on PATH (git {major}.{minor} or newer is needed)");
        return None;
    };
    let line = Command::new(&git)
        .arg("version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    match super::runner::parse_version(&line) {
        Some(v) if v >= super::MIN_VERSION => Some(git),
        _ => {
            eprintln!(
                "skipped {test}: {} is {line:?}; git {major}.{minor} or newer is needed",
                git.display()
            );
            None
        }
    }
}
