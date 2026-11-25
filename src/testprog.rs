//! Test fixture: executable scripts that a test can run at once.
//!
//! A script written with `std::fs::write` is open for writing in this
//! process for a moment. A child that another test thread forks in that
//! moment inherits the descriptor until it calls exec, and an exec of the
//! script meanwhile fails with "Text file busy" (ETXTBSY). Closing the file
//! or renaming it does not help: the forked child still holds the same
//! file. [write_program] therefore lets a child process write the script,
//! so this process never holds it open for writing and no fork of it can
//! inherit such a descriptor. `src/testprog_stress.rs` proves both halves.
//!
//! Shared with the pseudo-terminal tests through `#[path]` in tests/pty.rs.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Write body to path as an executable (0755) script. A child shell writes
/// it to a temporary name next to path and renames it over path, so a
/// program that still runs an earlier script at path keeps its own copy.
pub fn write_program(path: &Path, body: &str) {
    let mut child = Command::new("/bin/sh")
        .args([
            "-c",
            "cat > \"$1.new\" && chmod 755 \"$1.new\" && mv -f \"$1.new\" \"$1\"",
            "sh",
        ])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("start /bin/sh to write a test program");
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin
        .write_all(body.as_bytes())
        .expect("write the test program");
    drop(stdin);
    let status = child.wait().expect("wait for /bin/sh");
    assert!(
        status.success(),
        "writing {} failed: {status}",
        path.display()
    );
}
