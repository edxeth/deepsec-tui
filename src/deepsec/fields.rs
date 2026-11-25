//! Field specs (one per deepsec flag or positional) and the check of one raw
//! value against its kind. Rules between fields live in `rules.rs`.

/// Largest integer JavaScript's `parseInt` keeps exactly
/// (`Number.MAX_SAFE_INTEGER`). deepsec parses integer flags with
/// `parseInt` (cli.mjs 85816-86048), so a larger value would silently lose
/// digits.
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// How the value reaches deepsec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg {
    /// `--<id>` followed by the value (or alone, for toggles).
    Flag,
    /// A positional argument, emitted after `--` in table order.
    Positional,
}

/// Whether the UI shows the field up front or behind "advanced".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Common,
    Advanced,
}

/// Extra checks for free text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRule {
    /// Any non-empty single line.
    Plain,
    /// One word: non-empty, no spaces (model names, run ids, providers).
    Word,
    /// deepsec project id: `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`
    /// (cli.mjs PROJECT_ID_RE, before validateProjectId at 74082).
    ProjectId,
    /// A git revision such as `HEAD~1` or `origin/main`. deepsec passes it
    /// straight to `git diff --name-only --diff-filter=AMRC <ref>`
    /// (cli.mjs resolveFiles, 78855), so a leading `-` would become a git
    /// option.
    GitRef,
    /// Environment variable name: `^[A-Za-z_][A-Za-z0-9_]*$`.
    EnvName,
    /// An http:// or https:// address without spaces.
    Url,
    /// `name[:scheme]` with scheme `bearer` or `raw`
    /// (cli.mjs modelRouteFromCli, 85410-85414).
    CredentialHeader,
}

/// What each entry of a comma list must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListItem {
    /// A slug: no spaces inside.
    Slug,
    /// A deepsec project id (see [`TextRule::ProjectId`]).
    ProjectId,
    /// A file path relative to the project.
    Path,
}

/// What each line of a repeatable field must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineRule {
    /// `NAME=VALUE` with a non-empty name (cli.mjs parseAiHeaders, 73807-73820).
    NameEqualsValue,
}

/// The kind of value a field takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Whole number in `min..=max`, digits only.
    Integer { min: u64, max: u64 },
    /// Amount of US dollars, more than 0, fractions allowed (`0.5`).
    /// deepsec: parsePositiveNumber (cli.mjs 85795-85799).
    Usd,
    /// One of a fixed list. The list order is the order to show.
    Choice(&'static [&'static str]),
    /// On when the value is `"true"`; off when the key is missing.
    Toggle,
    /// Free text with extra checks.
    Text(TextRule),
    /// A file or folder path. `-` alone is refused (deepsec would read
    /// standard input or write a file literally named `-`).
    Path,
    /// Comma-separated list. deepsec trims entries (cli.mjs parseCsv, 79142).
    List(ListItem),
    /// A flag whose value is optional (`--reinvestigate [n]`): `"true"`
    /// emits the flag alone, a whole number emits it with that number.
    OptionalInteger { min: u64, max: u64 },
    /// One value per line, each emitted as its own `--flag value` pair.
    Repeatable(LineRule),
    /// `<number><ms|s|m|h>` more than zero, e.g. `30s`, `1.5h`
    /// (cli.mjs parseDuration, 85800-85805).
    Duration,
    /// ISO 8601 date or date-time, e.g. `2026-11-24` or
    /// `2026-11-24T08:00:00Z` (cli.mjs exportCommand, 74379).
    Timestamp,
}

/// One user-settable deepsec flag or positional.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldSpec {
    /// Field id: the long flag without dashes, or `arg:<name>`.
    pub id: &'static str,
    pub arg: Arg,
    /// Short name in plain words.
    pub label: &'static str,
    /// One line in plain words.
    pub help: &'static str,
    pub kind: Kind,
    /// What deepsec does when the field is left empty, as display text.
    pub default: &'static str,
    pub level: Level,
    /// The command cannot run without it.
    pub required: bool,
    /// Example values the UI may offer (the user may type others).
    pub suggestions: &'static [&'static str],
}

impl FieldSpec {
    /// The long flag (`--concurrency`), or `None` for a positional.
    pub fn flag(&self) -> Option<String> {
        match self.arg {
            Arg::Flag => Some(format!("--{}", self.id)),
            Arg::Positional => None,
        }
    }

    /// The choice that means the same as leaving the field empty, for a choice
    /// field whose default is one of its values: the default text is that value,
    /// alone or followed by ` (` and an explanation (`LOW (everything)`). A form
    /// never sets this value: it would emit a flag that changes nothing
    /// (validation D7).
    pub fn default_choice(&self) -> Option<&'static str> {
        let Kind::Choice(opts) = self.kind else {
            return None;
        };
        let d = self.default;
        opts.iter()
            .copied()
            .find(|o| d == *o || d.strip_prefix(*o).is_some_and(|r| r.starts_with(" (")))
    }

    /// How a choice value reads in the form (DESIGN.md §9 wording tables). The
    /// value itself, as deepsec takes it, is unchanged. Severity values read as
    /// words: `Critical and up` for a lowest severity (`min-severity`), `High
    /// bug` for an exact one (`only-severity`, triage `severity`). `Low` as a
    /// lowest severity reads `Low`: it leaves nothing out.
    pub fn choice_text(&self, value: &str) -> String {
        let word = match value {
            "CRITICAL" => "Critical",
            "HIGH" => "High",
            "MEDIUM" => "Medium",
            "HIGH_BUG" => "High bug",
            "BUG" => "Bug",
            "LOW" => "Low",
            _ => return value.to_string(),
        };
        let is_severity = matches!(self.id, "min-severity" | "only-severity" | "severity");
        if !is_severity {
            value.to_string()
        } else if self.id == "min-severity" && value != "LOW" {
            format!("{word} and up")
        } else {
            word.to_string()
        }
    }

    /// Check one raw value against this field's kind. The error text is in
    /// plain words and does not repeat the label.
    pub fn check(&self, raw: &str) -> Result<(), String> {
        check_value(self.kind, raw)
    }
}

pub(crate) const fn flag(
    id: &'static str,
    label: &'static str,
    help: &'static str,
    kind: Kind,
    default: &'static str,
    level: Level,
) -> FieldSpec {
    FieldSpec {
        id,
        arg: Arg::Flag,
        label,
        help,
        kind,
        default,
        level,
        required: false,
        suggestions: &[],
    }
}

/// Integer kind starting at 1 with the JavaScript-safe upper bound.
pub(crate) const POSITIVE: Kind = Kind::Integer {
    min: 1,
    max: MAX_SAFE_INTEGER,
};

fn check_value(kind: Kind, raw: &str) -> Result<(), String> {
    if raw.contains('\0') {
        return Err("contains a hidden null character; remove it".into());
    }
    if raw.is_empty() {
        return Err("is empty; type a value or clear the field to use the default".into());
    }
    // No control character reaches argv, the shown command line or
    // script output. Line breaks are left to the checks below (a list of lines
    // uses \n as its separator; every other kind says "single line") (audit 2 and 4).
    if let Some(c) = raw
        .chars()
        .find(|c| is_control_char(*c) && !matches!(c, '\n' | '\r'))
    {
        return Err(format!(
            "contains a control character (U+{:04X}) that a terminal could act on; remove it",
            c as u32
        ));
    }
    let single_line = || {
        if raw.contains('\n') || raw.contains('\r') {
            Err("must be a single line".to_string())
        } else {
            Ok(())
        }
    };
    match kind {
        Kind::Integer { min, max } => check_integer(raw, min, max),
        Kind::OptionalInteger { min, max } => {
            if raw == "true" {
                Ok(())
            } else {
                check_integer(raw, min, max).map_err(|e| {
                    format!("{e} (or switch it on without a number to cover everything)")
                })
            }
        }
        Kind::Usd => check_usd(raw),
        Kind::Choice(list) => {
            if list.contains(&raw) {
                Ok(())
            } else {
                Err(format!(
                    "must be one of: {} (got \"{raw}\")",
                    list.join(", ")
                ))
            }
        }
        Kind::Toggle => {
            if raw == "true" {
                Ok(())
            } else {
                Err(format!(
                    "is a switch: it is on when set to \"true\" and off when cleared (got \"{raw}\")"
                ))
            }
        }
        Kind::Text(rule) => {
            single_line()?;
            check_text(rule, raw)
        }
        Kind::Path => {
            single_line()?;
            if raw == "-" {
                Err("\"-\" alone is not supported here; give a file path (write ./- for a file named -)".into())
            } else {
                Ok(())
            }
        }
        Kind::List(item) => {
            single_line()?;
            check_list(item, raw)
        }
        Kind::Repeatable(rule) => check_lines(rule, raw),
        Kind::Duration => {
            single_line()?;
            check_duration(raw)
        }
        Kind::Timestamp => {
            single_line()?;
            check_timestamp(raw)
        }
    }
}

/// C0 controls, DEL and C1 controls.
pub(crate) fn is_control_char(c: char) -> bool {
    let n = c as u32;
    n < 0x20 || n == 0x7F || (0x80..=0x9F).contains(&n)
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn check_integer(raw: &str, min: u64, max: u64) -> Result<(), String> {
    if !all_digits(raw) {
        if raw.contains('.') && raw.replacen('.', "", 1).bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("must be a whole number; \"{raw}\" has a fraction"));
        }
        return Err(format!("must be a whole number such as 4 (got \"{raw}\")"));
    }
    let Ok(n) = raw.parse::<u64>() else {
        return Err(format!("is too large; the largest allowed is {max}"));
    };
    if n < min {
        return Err(format!("must be at least {min} (got {raw})"));
    }
    if n > max {
        return Err(format!("is too large; the largest allowed is {max}"));
    }
    Ok(())
}

fn check_usd(raw: &str) -> Result<(), String> {
    let bad = || {
        Err(format!(
            "must be an amount in US dollars such as 5 or 0.50 (got \"{raw}\")"
        ))
    };
    let (whole, frac) = match raw.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (raw, None),
    };
    let whole_ok = whole.is_empty() || all_digits(whole);
    let frac_ok = frac.is_none_or(all_digits);
    if !whole_ok || !frac_ok || (whole.is_empty() && frac.is_none()) {
        return bad();
    }
    if whole.is_empty() && frac.is_some_and(str::is_empty) {
        return bad();
    }
    match raw.parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => Ok(()),
        Ok(v) if v.is_finite() => {
            Err("must be more than 0; leave it empty for no spending limit".into())
        }
        _ => Err("is too large".into()),
    }
}

fn check_text(rule: TextRule, raw: &str) -> Result<(), String> {
    let no_space = || {
        if raw.chars().any(char::is_whitespace) {
            Err("must not contain spaces".to_string())
        } else {
            Ok(())
        }
    };
    match rule {
        TextRule::Plain => Ok(()),
        TextRule::Word => no_space(),
        TextRule::ProjectId => check_project_id(raw),
        TextRule::GitRef => {
            no_space()?;
            if raw.starts_with('-') {
                Err("must not start with \"-\" (git would read it as an option)".into())
            } else {
                Ok(())
            }
        }
        TextRule::EnvName => {
            let mut chars = raw.chars();
            let first_ok = chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
            if first_ok && chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
                Ok(())
            } else {
                Err(format!(
                    "must be the name of an environment variable, such as MY_API_KEY (letters, digits, _; got \"{raw}\")"
                ))
            }
        }
        TextRule::Url => {
            no_space()?;
            let rest = raw
                .strip_prefix("https://")
                .or_else(|| raw.strip_prefix("http://"));
            // The authority ends at the first /, ? or #; an @ in it means
            // user[:password]@, which Node's fetch refuses and which would put a
            // credential into the presets file.
            let authority = rest.map(|r| r.split(['/', '?', '#']).next().unwrap_or_default());
            if authority.is_some_and(|a| a.contains('@')) {
                return Err(
                    "must not contain a user name or password (user:password@); use the API key variable setting instead".into(),
                );
            }
            match rest {
                Some(r) if !r.is_empty() => Ok(()),
                _ => Err(format!(
                    "must start with https:// or http:// (got \"{raw}\")"
                )),
            }
        }
        TextRule::CredentialHeader => {
            no_space()?;
            let mut parts = raw.split(':');
            let name = parts.next().unwrap_or_default();
            let scheme = parts.next();
            if name.is_empty() {
                return Err(
                    "needs a header name before the colon, such as Authorization:bearer".into(),
                );
            }
            if parts.next().is_some() {
                return Err("may contain only one colon: name or name:bearer or name:raw".into());
            }
            match scheme {
                None | Some("bearer") | Some("raw") => Ok(()),
                Some(s) => Err(format!(
                    "scheme after the colon must be bearer or raw (got \"{s}\")"
                )),
            }
        }
    }
}

fn check_project_id(id: &str) -> Result<(), String> {
    let mut chars = id.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if first_ok && rest_ok && id.len() <= 64 {
        Ok(())
    } else {
        Err(format!(
            "must be a project id: letters, digits, '.', '_' or '-', up to 64 characters, starting with a letter or digit (got \"{id}\")"
        ))
    }
}

fn check_list(item: ListItem, raw: &str) -> Result<(), String> {
    for (i, entry) in raw.split(',').enumerate() {
        let entry = entry.trim();
        if entry.is_empty() {
            return Err(format!("entry {} is empty; remove the extra comma", i + 1));
        }
        match item {
            ListItem::Slug => {
                if entry.chars().any(char::is_whitespace) {
                    return Err(format!(
                        "entry \"{entry}\" contains a space; separate entries with commas"
                    ));
                }
            }
            ListItem::ProjectId => check_project_id(entry)?,
            ListItem::Path => {}
        }
    }
    Ok(())
}

fn check_lines(rule: LineRule, raw: &str) -> Result<(), String> {
    for (i, line) in raw.split('\n').enumerate() {
        let n = i + 1;
        if line.contains('\r') {
            return Err(format!("line {n} contains a carriage return; remove it"));
        }
        match rule {
            LineRule::NameEqualsValue => {
                let Some((name, _value)) = line.split_once('=') else {
                    return Err(format!(
                        "line {n} must look like NAME=VALUE (got \"{line}\")"
                    ));
                };
                let name = name.trim();
                if name.is_empty() {
                    return Err(format!("line {n} needs a name before \"=\""));
                }
                if name.chars().any(char::is_whitespace) {
                    return Err(format!(
                        "line {n}: the name \"{name}\" must not contain spaces"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_duration(raw: &str) -> Result<(), String> {
    let bad = || {
        Err(format!(
            "must look like 500ms, 30s, 10m or 2h (got \"{raw}\")"
        ))
    };
    let unit_at = raw.find(|c: char| !(c.is_ascii_digit() || c == '.'));
    let Some(at) = unit_at else { return bad() };
    let (number, unit) = raw.split_at(at);
    if !matches!(unit, "ms" | "s" | "m" | "h") {
        return bad();
    }
    let ok_number = match number.split_once('.') {
        Some((w, f)) => all_digits(w) && all_digits(f),
        None => all_digits(number),
    };
    if !ok_number {
        return bad();
    }
    if number.bytes().all(|b| b == b'0' || b == b'.') {
        return Err("must be more than zero; leave it empty for no time limit".into());
    }
    Ok(())
}

/// Strict ISO 8601 subset that JavaScript's `Date.parse` reads the same way
/// everywhere: `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM[:SS[.fff]][Z|+HH:MM|-HH:MM]`.
fn check_timestamp(raw: &str) -> Result<(), String> {
    let bad = || {
        Err(format!(
            "must be a date like 2026-11-24 or a date and time like 2026-11-24T08:00:00Z (got \"{raw}\")"
        ))
    };
    let num = |s: &str| -> Option<u32> { all_digits(s).then(|| s.parse().ok()).flatten() };
    let (date, time) = match raw.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (raw, None),
    };
    let d: Vec<&str> = date.split('-').collect();
    if d.len() != 3 || d[0].len() != 4 || d[1].len() != 2 || d[2].len() != 2 {
        return bad();
    }
    let (Some(year), Some(month), Some(day)) = (num(d[0]), num(d[1]), num(d[2])) else {
        return bad();
    };
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return Err(format!("is not a real calendar date (got \"{raw}\")"));
    }
    let Some(time) = time else { return Ok(()) };
    // Split off the zone suffix.
    let (clock, zone) = if let Some(c) = time.strip_suffix('Z') {
        (c, None)
    } else if let Some(at) = time.rfind(['+', '-']) {
        (&time[..at], Some(&time[at + 1..]))
    } else {
        (time, None)
    };
    if let Some(z) = zone {
        let parts: Vec<&str> = z.split(':').collect();
        if parts.len() != 2 || parts[0].len() != 2 || parts[1].len() != 2 {
            return bad();
        }
        match (num(parts[0]), num(parts[1])) {
            (Some(h), Some(m)) if h <= 23 && m <= 59 => {}
            _ => return bad(),
        }
    }
    let (hms, frac) = match clock.split_once('.') {
        Some((a, f)) => (a, Some(f)),
        None => (clock, None),
    };
    if frac.is_some_and(|f| !all_digits(f)) {
        return bad();
    }
    let t: Vec<&str> = hms.split(':').collect();
    if !(t.len() == 2 || t.len() == 3) || t.iter().any(|p| p.len() != 2) {
        return bad();
    }
    if frac.is_some() && t.len() != 3 {
        return bad();
    }
    let limits = [23, 59, 59];
    for (part, limit) in t.iter().zip(limits) {
        match num(part) {
            Some(v) if v <= limit => {}
            _ => return Err(format!("has a time that does not exist (got \"{raw}\")")),
        }
    }
    Ok(())
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) => {
            29
        }
        _ => 28,
    }
}
