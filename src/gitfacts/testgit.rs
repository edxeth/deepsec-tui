//! For tests that need a real git: [git_or_skip] answers the git on PATH
//! when it is new enough for the reader ([super::MIN_VERSION]), else prints
//! why the test is skipped and answers None. A machine without git gets a
//! green suite that says what it did not test, not a panic.

use std::path::PathBuf;
use std::process::Command;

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

/// Write an executable script at path without this process ever holding it
/// open for writing (a child writes it), so a later exec of it cannot fail
/// with "Text file busy" when another thread forks meanwhile.
pub(crate) fn write_program(path: &std::path::Path, body: &str) {
    use std::io::Write;
    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("start /bin/sh to write a test program");
    child
        .stdin
        .take()
        .expect("piped")
        .write_all(body.as_bytes())
        .expect("write the test program");
    let status = child.wait().expect("wait for /bin/sh");
    assert!(status.success(), "writing {} failed", path.display());
}
