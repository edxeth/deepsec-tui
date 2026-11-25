//! Pure filtering and sorting of findings.

use std::cmp::Ordering;

use super::model::{Finding, Severity, Verdict};

/// One accepted verdict state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VerdictMatch {
    /// The finding has no `revalidation`.
    NotRevalidated,
    /// The finding's verdict equals this value (`Other` matches its text).
    Is(Verdict),
}

/// A conjunction of optional predicates. `None` or an empty list means
/// "no constraint". Lists are any-of.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FindingFilter {
    /// Keep findings at least this severe (rank at most this one's rank;
    /// see [`Severity::rank`]). Unknown severities rank after LOW.
    pub min_severity: Option<Severity>,
    /// Keep findings whose severity is one of these.
    pub severities: Vec<Severity>,
    /// Keep findings whose verdict state is one of these.
    pub verdicts: Vec<VerdictMatch>,
    /// Keep findings whose `vulnSlug` is one of these (exact).
    pub slugs: Vec<String>,
    /// Keep findings whose file path is this path or lies under it, by whole
    /// path segments (`src` matches `src/a.rs`, not `srcx/a.rs`). A
    /// trailing `/` is ignored; an empty prefix matches everything.
    pub path_prefix: Option<String>,
    /// Keep findings produced by this agent type (exact, e.g. `pi`).
    pub agent: Option<String>,
    /// Case-insensitive substring search over title, file path and slug.
    /// Blank text matches everything.
    pub text: Option<String>,
}

impl FindingFilter {
    /// Whether one finding passes every predicate.
    pub fn matches(&self, finding: &Finding) -> bool {
        self.min_severity
            .as_ref()
            .is_none_or(|min| finding.severity.rank() <= min.rank())
            && (self.severities.is_empty() || self.severities.contains(&finding.severity))
            && (self.verdicts.is_empty()
                || self.verdicts.iter().any(|v| verdict_matches(v, finding)))
            && (self.slugs.is_empty() || self.slugs.contains(&finding.vuln_slug))
            && self
                .path_prefix
                .as_deref()
                .is_none_or(|p| path_has_prefix(&finding.file_path, p))
            && self
                .agent
                .as_deref()
                .is_none_or(|a| finding.agent_type() == Some(a))
            && self
                .text
                .as_deref()
                .is_none_or(|t| text_matches(finding, t))
    }
}

fn verdict_matches(want: &VerdictMatch, finding: &Finding) -> bool {
    match want {
        VerdictMatch::NotRevalidated => finding.revalidation.is_none(),
        VerdictMatch::Is(v) => finding.verdict() == Some(v),
    }
}

/// Segment-aware prefix test on `/`-separated paths.
pub fn path_has_prefix(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return true;
    }
    match path.strip_prefix(prefix) {
        Some(rest) => rest.is_empty() || rest.starts_with('/'),
        None => false,
    }
}

fn text_matches(finding: &Finding, text: &str) -> bool {
    let needle = text.trim().to_lowercase();
    needle.is_empty()
        || [&finding.title, &finding.file_path, &finding.vuln_slug]
            .iter()
            .any(|field| field.to_lowercase().contains(&needle))
}

/// The findings that pass `filter`, in their original order. The findings
/// screen filters its own rows with [`FindingFilter::matches`]; the property
/// tests check the filter through this function.
pub fn filter_findings<'a>(findings: &'a [Finding], filter: &FindingFilter) -> Vec<&'a Finding> {
    findings.iter().filter(|f| filter.matches(f)).collect()
}

/// Sort keys for findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    /// Most severe first, then by path and line.
    Severity,
    /// By file path, then first line number, then severity.
    Path,
    /// Newest discovery first (`discovered_at`); findings without a date last.
    Date,
}

/// Sorts in place. `reverse` flips the primary key only; findings without a
/// date stay last under [`SortKey::Date`] either way. The sort is stable and
/// ties end on (file path, position in file), so the order is deterministic.
pub fn sort_findings(findings: &mut [&Finding], key: SortKey, reverse: bool) {
    findings.sort_by(|a, b| compare(a, b, key, reverse));
}

fn location(x: &Finding) -> (&str, Option<u64>, usize) {
    (
        &x.file_path,
        x.line_numbers.first().copied(),
        x.index_in_file,
    )
}

fn compare(a: &Finding, b: &Finding, key: SortKey, reverse: bool) -> Ordering {
    let flip = |o: Ordering| if reverse { o.reverse() } else { o };
    match key {
        SortKey::Severity => flip(a.severity.rank().cmp(&b.severity.rank()))
            .then_with(|| a.severity.as_str().cmp(b.severity.as_str()))
            .then_with(|| location(a).cmp(&location(b))),
        SortKey::Path => flip(
            a.file_path
                .cmp(&b.file_path)
                .then_with(|| a.line_numbers.first().cmp(&b.line_numbers.first())),
        )
        .then_with(|| a.severity.rank().cmp(&b.severity.rank()))
        .then_with(|| a.index_in_file.cmp(&b.index_in_file)),
        SortKey::Date => match (a.discovered_at(), b.discovered_at()) {
            (Some(x), Some(y)) => flip(y.cmp(x)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then_with(|| location(a).cmp(&location(b))),
    }
}
