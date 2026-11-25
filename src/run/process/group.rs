//! The members of a monitored child's process group, for the stop
//! (end_groups) and the reaping of the leader (Shared).
//!
//! Linux reads `/proc/<pid>/stat`; elsewhere the group cannot be listed
//! (macOS has proc_listpids, which deepsec-tui does not use) and both
//! functions return None, which the callers say.

/// One process as `/proc/<pid>/stat` describes it.
#[cfg(target_os = "linux")]
struct Proc {
    pid: u32,
    ppid: u32,
    pgrp: u32,
    /// Ended, not yet reaped (`Z`) or being removed (`X`).
    dead: bool,
}

/// Every process this user can see (others are skipped).
#[cfg(target_os = "linux")]
fn processes() -> Option<Vec<Proc>> {
    let dir = std::fs::read_dir("/proc").ok()?;
    let mut out = Vec::new();
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        // A process that ended since the listing has no file any more.
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        if let Some(p) = parse_stat(pid, &stat) {
            out.push(p);
        }
    }
    Some(out)
}

/// `pid (comm) state ppid pgrp ...`; comm may hold spaces and parentheses,
/// so the fields after it start at the last ')'.
#[cfg(target_os = "linux")]
fn parse_stat(pid: u32, stat: &str) -> Option<Proc> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut f = rest.split_ascii_whitespace();
    let state = f.next()?;
    let ppid = f.next()?.parse().ok()?;
    let pgrp = f.next()?.parse().ok()?;
    Some(Proc {
        pid,
        ppid,
        pgrp,
        dead: matches!(state, "Z" | "X" | "x"),
    })
}

/// The running members of process group `pgid` (a zombie is not running).
#[cfg(target_os = "linux")]
pub(super) fn members(pgid: u32) -> Option<Vec<u32>> {
    Some(
        processes()?
            .into_iter()
            .filter(|p| p.pgrp == pgid && !p.dead)
            .map(|p| p.pid)
            .collect(),
    )
}

/// Running descendants of `pid` that are in another process group than
/// `pid`'s own (it leads the group, so the group id is `pid`).
#[cfg(target_os = "linux")]
pub(super) fn outside(pid: u32) -> Option<Vec<u32>> {
    let all = processes()?;
    let mut found = vec![pid];
    let mut i = 0;
    while let Some(&parent) = found.get(i) {
        found.extend(
            all.iter()
                .filter(|p| p.ppid == parent && p.pid != parent)
                .map(|p| p.pid),
        );
        i += 1;
    }
    Some(
        all.iter()
            .filter(|p| found.contains(&p.pid) && p.pgrp != pid && !p.dead)
            .map(|p| p.pid)
            .collect(),
    )
}

#[cfg(not(target_os = "linux"))]
pub(super) fn members(_pgid: u32) -> Option<Vec<u32>> {
    None
}

#[cfg(not(target_os = "linux"))]
pub(super) fn outside(_pid: u32) -> Option<Vec<u32>> {
    None
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    // /proc/<pid>/stat: a command name with spaces and a ')' does not move
    // the fields after it.
    #[test]
    fn stat_fields_follow_the_last_parenthesis() {
        let p = parse_stat(7, "7 (a) b (c)) S 3 9 9 0 -1").unwrap();
        assert_eq!((p.pid, p.ppid, p.pgrp, p.dead), (7, 3, 9, false));
        assert!(parse_stat(8, "8 (z) Z 1 8 8").unwrap().dead);
        assert!(parse_stat(8, "8 (z").is_none());
    }
}
