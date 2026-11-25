//! Run times on screen: one short form, in local time, for Home, the
//! Project picker and Past runs (validation 2 defect 4: the same run was
//! shown in UTC on Home and in local time in Past runs).
//!
//! The formatting takes the UTC offset as an argument, so tests pass a zone
//! instead of setting `TZ` for the whole test process.

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (year, month 1..=12, day) of a day count since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Seconds since the epoch of an ISO 8601 time with Z or an offset
/// (deepsec writes toISOString(), always Z).
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |a: usize, z: usize| -> Option<i64> {
        let part = s.get(a..z)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, se) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    let offset = match b.get(i) {
        Some(b'Z' | b'z') if i + 1 == b.len() => 0,
        Some(&sign @ (b'+' | b'-')) if b.len() == i + 6 && b[i + 3] == b':' => {
            let o = num(i + 1, i + 3)? * 3600 + num(i + 4, i + 6)? * 60;
            if sign == b'+' { o } else { -o }
        }
        _ => return None,
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se - offset)
}

/// 'Nov 24 13:15' of an instant in the zone `offset` seconds east of UTC.
pub fn short_at(secs: i64, offset: i64) -> String {
    let t = secs + offset;
    let (_, m, d) = civil_from_days(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    let mon = MONTHS[usize::try_from(m - 1).unwrap_or(0)];
    format!("{mon} {d} {:02}:{:02}", s / 3600, (s % 3600) / 60)
}

/// The local zone's offset east of UTC at an instant, from the C library
/// (it follows `TZ` and /etc/localtime).
pub fn local_offset(secs: i64) -> Option<i64> {
    let t = libc::time_t::try_from(secs).ok()?;
    // SAFETY: tm is plain data; localtime_r reads t and writes only into tm,
    // and is thread-safe.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    #[allow(
        clippy::useless_conversion,
        reason = "tm_gmtoff is a c_long: i64 on 64-bit targets, i32 on 32-bit ones"
    )]
    (!r.is_null()).then(|| i64::from(tm.tm_gmtoff))
}

/// 'Nov 24 13:15' in local time. None when the C library cannot convert
/// the instant (out of range).
pub fn short_local(secs: i64) -> Option<String> {
    local_offset(secs).map(|o| short_at(secs, o))
}

/// A recorded ISO time as 'Nov 24 13:15' in local time; text that is not
/// such a time is returned as it is (the caller cleans it).
pub fn iso_short_local(iso: &str) -> String {
    parse_iso(iso)
        .and_then(short_local)
        .unwrap_or_else(|| iso.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Times are read as UTC instants (reference: date -u -d <iso> +%s).
    #[test]
    fn iso_times_give_utc_seconds() {
        assert_eq!(parse_iso("2026-11-24T13:15:02.123Z"), Some(1_795_526_102));
        assert_eq!(parse_iso("2024-02-29T23:59:59Z"), Some(1_709_251_199));
        assert_eq!(parse_iso("2000-01-01T00:00:00+02:00"), Some(946_677_600));
        assert_eq!(parse_iso("2026-11-24 13:15"), None);
        assert_eq!(parse_iso("yesterday"), None);
        assert_eq!(parse_iso("2026-13-24T13:15:02Z"), None);
    }

    // The same instant in the given zone. References:
    // `TZ=Asia/Tokyo date -d 2026-01-07T00:00:00Z` (Jan 7 09:00),
    // `TZ=America/New_York date -d 2026-01-07T00:00:00Z` (Jan 6 19:00),
    // `TZ=Europe/Zagreb date -d 2024-02-29T23:30:00Z` (Mar 1 00:30; validation 2 defect 4).
    #[test]
    fn short_form_is_in_the_given_zone() {
        let t = parse_iso("2026-01-07T00:00:00Z").unwrap();
        assert_eq!(short_at(t, 0), "Jan 7 00:00");
        assert_eq!(short_at(t, 9 * 3600), "Jan 7 09:00");
        assert_eq!(short_at(t, -5 * 3600), "Jan 6 19:00");
        let leap = parse_iso("2024-02-29T23:30:00Z").unwrap();
        assert_eq!(short_at(leap, 3600), "Mar 1 00:30");
        assert_eq!(short_at(leap, 0), "Feb 29 23:30");
        let ny = parse_iso("1999-12-31T23:59:00Z").unwrap();
        assert_eq!(short_at(ny, 60), "Jan 1 00:00");
    }

    // The days arithmetic round-trips over a wide range (inverse functions).
    #[test]
    fn civil_days_round_trip() {
        for z in (-800_000..800_000).step_by(997) {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z, "{y}-{m}-{d}");
        }
    }
}
