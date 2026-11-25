//! Stress proof for [crate::testprog::write_program] (the "Text file busy"
//! race of tests that write a script and run it). Ignored in the normal
//! suite because it forks for several seconds; run it with
//!
//!     cargo test --lib testprog_stress -- --ignored --nocapture
//!
//! Some threads fork children as the app does (own process group, another
//! folder, cleared environment), while the test writes a script and runs it
//! at once, first the naive way (`fs::write` then `chmod`), then through
//! the helper. The naive way must hit ETXTBSY at least once (else the stress
//! proves nothing on this machine) and the helper never.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const FORKERS: usize = 6;
const RUNS: usize = 3000;
const BUDGET: Duration = Duration::from_secs(30);

/// How many of the runs of a script written by write failed with ETXTBSY.
fn busy_runs(script: &Path, write: &dyn Fn(&Path), runs: usize) -> (usize, usize) {
    let start = Instant::now();
    let (mut done, mut busy) = (0, 0);
    while done < runs && start.elapsed() < BUDGET {
        done += 1;
        write(script);
        match Command::new(script).status() {
            Ok(s) => assert!(s.success(), "the script failed: {s}"),
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => busy += 1,
            Err(e) => panic!("running {}: {e}", script.display()),
        }
        std::fs::remove_file(script).unwrap();
    }
    (done, busy)
}

#[test]
#[ignore = "stress test, several seconds of forking; see the module docs for the command"]
fn a_written_program_never_meets_text_file_busy() {
    let tmp = tempfile::TempDir::new().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let forkers: Vec<_> = (0..FORKERS)
        .map(|k| {
            let dir = tmp.path().join(format!("f{k}"));
            std::fs::create_dir_all(&dir).unwrap();
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let mut c = Command::new("/bin/sh");
                    c.args(["-c", "true"])
                        .current_dir(&dir)
                        .env_clear()
                        .process_group(0);
                    if let Ok(mut child) = c.spawn() {
                        let _ = child.wait();
                    }
                }
            })
        })
        .collect();
    let body = "#!/bin/sh\nexit 0\n";
    let naive = |p: &Path| {
        std::fs::write(p, body).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let helper = |p: &Path| crate::testprog::write_program(p, body);
    let script = tmp.path().join("fake-deepsec");
    let (naive_runs, naive_busy) = busy_runs(&script, &naive, RUNS);
    let (helper_runs, helper_busy) = busy_runs(&script, &helper, RUNS);
    stop.store(true, Ordering::Relaxed);
    for f in forkers {
        f.join().unwrap();
    }
    eprintln!(
        "naive: {naive_busy} of {naive_runs} runs text-file-busy; helper: {helper_busy} of {helper_runs}"
    );
    assert!(
        naive_busy > 0,
        "the stress never made the naive way fail ({naive_runs} runs); it proves nothing here"
    );
    assert_eq!(helper_busy, 0, "the helper met text file busy");
}
