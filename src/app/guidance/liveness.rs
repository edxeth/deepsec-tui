//! Whether a recorded run lives, for the advice and Past runs.

use super::*;

/// deepsec takes back the file lock of a run that is not known to be
/// dead once the lock is this old (STALE_LOCK_MS, cli.mjs 72702).
pub const STALE_LOCK_SECS: i64 = 60 * 60;

/// Whether a recorded run lives, for the advice: its process here is
/// checked ([run_life]); a run recorded on another machine cannot be, so
/// it follows deepsec's rule for taking its files back
/// (isReclaimableLock, cli.mjs 72702-72718): it is [Life::ElsewhereOld]
/// once the newest file stamp it holds is [STALE_LOCK_SECS] old, or, when
/// it holds none, once its record is that old. That does not say it
/// stopped (the stamp is taken once, 72801-72827); the advice says so.
/// Without the file records (`summary` None) it stays [Life::Elsewhere].
/// `now`: seconds since the epoch.
pub fn life_of(r: &RunRecord, summary: Option<&workspace::FileSummary>, now: i64) -> Life {
    match run_life(r.pid, r.hostname.as_deref()) {
        RunLife::Alive => Life::Alive,
        RunLife::Dead => Life::Dead,
        RunLife::Elsewhere(_) => {
            let Some(s) = summary else {
                return Life::Elsewhere;
            };
            let last = s
                .newest_lock_by_run
                .get(&r.run_id)
                .copied()
                .or_else(|| r.created_at.as_deref().and_then(crate::ui::time::parse_iso));
            match last {
                Some(t) if now - t >= STALE_LOCK_SECS => Life::ElsewhereOld,
                _ => Life::Elsewhere,
            }
        }
    }
}

/// Seconds since the epoch now.
pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}
