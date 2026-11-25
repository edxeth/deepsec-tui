//! Filter, search and sort state of the findings browser (DESIGN.md §8.8).
//! The reader's [FindingFilter] and [sort_findings] do the work; this file
//! adds the 'open' check result (as deepsec export defines resolved), the
//! smart-case search over the cleaned texts, and the words for each state.

use crate::app::screens::models::smart_match;
use crate::workspace::{
    Finding, FindingFilter, Severity, SortKey, Verdict, VerdictMatch, sort_findings,
};

use super::data::{Choice, Data};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SevFilter {
    Any,
    AtLeast(Severity),
    Exactly(Severity),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckFilter {
    /// Not resolved: everything but fixed, false positive, accepted risk
    /// and duplicate (deepsec export without --include-resolved).
    Open,
    Any,
    Is(VerdictMatch),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filters {
    pub severity: SevFilter,
    pub check: CheckFilter,
    pub slug: Option<String>,
    pub path: Option<String>,
    pub agent: Option<String>,
    pub sort: SortKey,
    pub search: String,
}

impl Default for Filters {
    /// DESIGN.md §8.8: check result 'open', sorted by severity then path.
    fn default() -> Self {
        Filters {
            severity: SevFilter::Any,
            check: CheckFilter::Open,
            slug: None,
            path: None,
            agent: None,
            sort: SortKey::Severity,
            search: String::new(),
        }
    }
}

/// Resolved verdicts, as deepsec export leaves them out (cli.mjs 74447).
pub fn is_resolved(f: &Finding) -> bool {
    matches!(
        f.verdict(),
        Some(Verdict::Fixed | Verdict::FalsePositive | Verdict::AcceptedRisk | Verdict::Duplicate)
    )
}

pub const SEVERITIES: [Severity; 6] = [
    Severity::Critical,
    Severity::High,
    Severity::Medium,
    Severity::HighBug,
    Severity::Bug,
    Severity::Low,
];

pub fn severity_name(s: &Severity) -> &'static str {
    match s {
        Severity::Critical => "Critical",
        Severity::High => "High",
        Severity::Medium => "Medium",
        Severity::HighBug => "High bug",
        Severity::Bug => "Bug",
        Severity::Low => "Low",
        Severity::Other(_) => "?",
    }
}

pub fn verdict_word(v: &VerdictMatch) -> String {
    match v {
        VerdictMatch::NotRevalidated => "not checked".into(),
        VerdictMatch::Is(Verdict::TruePositive) => "true positive".into(),
        VerdictMatch::Is(Verdict::Uncertain) => "uncertain".into(),
        VerdictMatch::Is(Verdict::Fixed) => "fixed".into(),
        VerdictMatch::Is(Verdict::AcceptedRisk) => "accepted risk".into(),
        VerdictMatch::Is(Verdict::Duplicate) => "duplicate".into(),
        VerdictMatch::Is(Verdict::FalsePositive) => "false positive".into(),
        VerdictMatch::Is(Verdict::Other(s)) => s.clone(),
    }
}

/// Every value of the severity row, in panel order.
pub fn severity_values() -> Vec<SevFilter> {
    let mut v = vec![SevFilter::Any];
    v.extend(SEVERITIES.iter().cloned().map(SevFilter::AtLeast));
    v.extend(SEVERITIES.iter().cloned().map(SevFilter::Exactly));
    v
}

pub fn check_values() -> Vec<CheckFilter> {
    let mut v = vec![CheckFilter::Open, CheckFilter::Any];
    v.push(CheckFilter::Is(VerdictMatch::NotRevalidated));
    for verdict in [
        Verdict::TruePositive,
        Verdict::Uncertain,
        Verdict::Fixed,
        Verdict::AcceptedRisk,
        Verdict::Duplicate,
        Verdict::FalsePositive,
    ] {
        v.push(CheckFilter::Is(VerdictMatch::Is(verdict)));
    }
    v
}

pub fn sort_values() -> [SortKey; 3] {
    [SortKey::Severity, SortKey::Path, SortKey::Date]
}

pub fn severity_text(s: &SevFilter) -> String {
    match s {
        SevFilter::Any => "any".into(),
        SevFilter::AtLeast(x) => format!("{} and up", severity_name(x)),
        SevFilter::Exactly(x) => format!("only {}", severity_name(x)),
    }
}

pub fn check_text(c: &CheckFilter) -> String {
    match c {
        CheckFilter::Open => "open".into(),
        CheckFilter::Any => "any".into(),
        CheckFilter::Is(v) => verdict_word(v),
    }
}

pub fn sort_text(s: SortKey) -> &'static str {
    match s {
        SortKey::Severity => "severity, then path",
        SortKey::Path => "path",
        SortKey::Date => "newest first",
    }
}

impl Filters {
    /// The state after x: nothing hidden, the sort kept.
    pub fn cleared(&self) -> Filters {
        Filters {
            check: CheckFilter::Any,
            sort: self.sort,
            ..Filters::default()
        }
    }

    pub fn is_cleared(&self) -> bool {
        *self == self.cleared()
    }

    fn reader_filter(&self) -> FindingFilter {
        let mut f = FindingFilter::default();
        match &self.severity {
            SevFilter::Any => {}
            SevFilter::AtLeast(s) => f.min_severity = Some(s.clone()),
            SevFilter::Exactly(s) => f.severities = vec![s.clone()],
        }
        if let CheckFilter::Is(v) = &self.check {
            f.verdicts = vec![v.clone()];
        }
        f.slugs = self.slug.iter().cloned().collect();
        f.path_prefix = self.path.clone();
        f.agent = self.agent.clone();
        f
    }

    /// Indices into data.items that pass, in display order.
    pub fn visible(&self, data: &Data) -> Vec<usize> {
        let rf = self.reader_filter();
        let search = self.search.trim();
        let base = data.items.as_ptr() as usize;
        let size = std::mem::size_of::<super::data::Item>().max(1);
        let mut kept: Vec<&Finding> = data
            .items
            .iter()
            .filter(|i| rf.matches(&i.finding))
            .filter(|i| self.check != CheckFilter::Open || !is_resolved(&i.finding))
            .filter(|i| {
                search.is_empty()
                    || smart_match(&i.title, search)
                    || smart_match(&i.path, search)
                    || smart_match(&i.slug, search)
            })
            .map(|i| &i.finding)
            .collect();
        sort_findings(&mut kept, self.sort, false);
        // Map each finding back to its item: the finding lives inside the
        // item, so its address identifies the item.
        let offset = std::mem::offset_of!(super::data::Item, finding);
        kept.into_iter()
            .map(|f| (f as *const Finding as usize - offset - base) / size)
            .collect()
    }

    /// 'Check result: open (4 resolved hidden)' and the other parts of the
    /// count line, in order. Severity and check result always show.
    pub fn summary_parts(&self, data: &Data) -> Vec<String> {
        let mut parts = vec![format!("Severity: {}", severity_text(&self.severity))];
        let check = match &self.check {
            CheckFilter::Open => {
                let resolved = data
                    .items
                    .iter()
                    .filter(|i| is_resolved(&i.finding))
                    .count();
                format!("open ({resolved} resolved hidden)")
            }
            other => check_text(other),
        };
        parts.push(format!("Check result: {check}"));
        let shown = |v: &Option<String>, list: &[Choice]| {
            v.as_ref().map(|raw| {
                list.iter()
                    .find(|c| &c.raw == raw)
                    .map(|c| c.shown.to_string())
                    .unwrap_or_else(|| raw.clone())
            })
        };
        if let Some(s) = shown(&self.slug, &data.slugs) {
            parts.push(format!("Type: {s}"));
        }
        if let Some(p) = &self.path {
            parts.push(format!("Path: {p}"));
        }
        if let Some(a) = shown(&self.agent, &data.agents) {
            parts.push(format!("Agent: {a}"));
        }
        if !self.search.is_empty() {
            parts.push(format!("Search: \"{}\"", self.search));
        }
        if self.sort != SortKey::Severity {
            parts.push(format!("Sort: {}", sort_text(self.sort)));
        }
        parts
    }
}
