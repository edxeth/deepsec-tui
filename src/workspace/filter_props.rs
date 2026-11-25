//! Property tests for filtering and sorting. The oracles below are written
//! independently of `filter.rs`: severity order from its own SEVERITY_ORDER list, path
//! prefix by splitting into segments.

use std::collections::BTreeMap;
use std::path::PathBuf;

use proptest::prelude::*;
use proptest::sample::select;

use super::*;

const SEVERITY_ORDER: [&str; 6] = ["CRITICAL", "HIGH", "MEDIUM", "HIGH_BUG", "BUG", "LOW"];

fn oracle_rank(severity: &str) -> usize {
    SEVERITY_ORDER
        .iter()
        .position(|s| *s == severity)
        .unwrap_or(6)
}

fn oracle_under(path: &str, prefix: &str) -> bool {
    let want: Vec<&str> = prefix.split('/').filter(|s| !s.is_empty()).collect();
    let have: Vec<&str> = path.split('/').collect();
    have.len() >= want.len() && have[..want.len()] == want[..]
}

fn severity_text() -> impl Strategy<Value = String> {
    prop_oneof![
        select(SEVERITY_ORDER.to_vec()).prop_map(str::to_string),
        Just("NEWSEV".to_string()),
    ]
}

fn verdict_text() -> impl Strategy<Value = Option<String>> {
    prop_oneof![
        Just(None),
        select(vec![
            "true-positive",
            "false-positive",
            "fixed",
            "uncertain",
            "accepted-risk",
            "duplicate",
            "later"
        ])
        .prop_map(|v| Some(v.to_string())),
    ]
}

fn segment() -> impl Strategy<Value = String> {
    select(vec!["src", "srcx", "a", "a.ts", "lib", "S"]).prop_map(str::to_string)
}

fn path() -> impl Strategy<Value = String> {
    prop::collection::vec(segment(), 1..4).prop_map(|s| s.join("/"))
}

fn arb_finding() -> impl Strategy<Value = Finding> {
    (
        severity_text(),
        verdict_text(),
        select(vec!["xss", "ssrf", "other-x"]),
        path(),
        prop::option::of(select(vec!["pi", "codex"])),
        select(vec!["Title A", "token leak", "SSRF here"]),
        prop::option::of(select(vec![
            "2026-01-01T00:00:00.000Z",
            "2026-02-01T00:00:00.000Z",
            "2025-12-31T23:59:59.999Z",
        ])),
        prop::collection::vec(1u64..50, 0..3),
        0usize..4,
    )
        .prop_map(
            |(sev, verdict, slug, file_path, agent, title, date, lines, index)| Finding {
                finding_id: None,
                file_path,
                record_path: PathBuf::new(),
                index_in_file: index,
                severity: Severity::parse(&sev),
                vuln_slug: slug.to_string(),
                title: title.to_string(),
                description: String::new(),
                recommendation: String::new(),
                line_numbers: lines,
                confidence: None,
                revalidation: verdict.map(|v| Revalidation {
                    verdict: Verdict::parse(&v),
                    reasoning: String::new(),
                    adjusted_severity: None,
                    duplicate_of: None,
                    revalidated_at: None,
                    run_id: None,
                    model: None,
                }),
                triage: None,
                produced_by_run_id: None,
                discovery: (agent.is_some() || date.is_some()).then(|| AnalysisInfo {
                    run_id: None,
                    investigated_at: date.map(str::to_string),
                    agent_type: agent.map(str::to_string),
                    model: None,
                    phase: None,
                    reinvestigate_marker: None,
                    cost_usd: None,
                    finding_count: None,
                }),
                file_status: None,
                last_scanned_at: None,
                owners: Owners::default(),
            },
        )
}

fn arb_filter() -> impl Strategy<Value = FindingFilter> {
    (
        prop::option::of(severity_text()),
        prop::collection::vec(severity_text(), 0..3),
        prop::collection::vec(verdict_text(), 0..3),
        prop::collection::vec(
            select(vec!["xss", "ssrf", "other-x", "none"]).prop_map(str::to_string),
            0..2,
        ),
        prop::option::of(prop_oneof![
            path(),
            path().prop_map(|p| format!("{p}/")),
            Just(String::new())
        ]),
        prop::option::of(select(vec!["pi", "codex"]).prop_map(str::to_string)),
        prop::option::of(
            select(vec!["ssrf", "TOKEN", "src/a", " ", "zzz"]).prop_map(str::to_string),
        ),
    )
        .prop_map(
            |(min, sevs, verdicts, slugs, prefix, agent, text)| FindingFilter {
                min_severity: min.map(|s| Severity::parse(&s)),
                severities: sevs.iter().map(|s| Severity::parse(s)).collect(),
                verdicts: verdicts
                    .into_iter()
                    .map(|v| match v {
                        None => VerdictMatch::NotRevalidated,
                        Some(v) => VerdictMatch::Is(Verdict::parse(&v)),
                    })
                    .collect(),
                slugs,
                path_prefix: prefix,
                agent,
                text,
            },
        )
}

/// Independent statement of every predicate of the filter.
fn oracle_passes(filter: &FindingFilter, f: &Finding) -> bool {
    let sev = f.severity.as_str();
    let verdict = f.revalidation.as_ref().map(|r| r.verdict.as_str());
    let agent = f.discovery.as_ref().and_then(|d| d.agent_type.as_deref());
    let min_ok = filter
        .min_severity
        .as_ref()
        .is_none_or(|m| oracle_rank(sev) <= oracle_rank(m.as_str()));
    let sev_ok =
        filter.severities.is_empty() || filter.severities.iter().any(|s| s.as_str() == sev);
    let verdict_ok = filter.verdicts.is_empty()
        || filter.verdicts.iter().any(|v| match v {
            VerdictMatch::NotRevalidated => verdict.is_none(),
            VerdictMatch::Is(want) => verdict == Some(want.as_str()),
        });
    let slug_ok = filter.slugs.is_empty() || filter.slugs.contains(&f.vuln_slug);
    let path_ok = filter
        .path_prefix
        .as_deref()
        .is_none_or(|p| oracle_under(&f.file_path, p));
    let agent_ok = filter.agent.as_deref().is_none_or(|a| agent == Some(a));
    let text_ok = filter.text.as_deref().is_none_or(|t| {
        let t = t.trim().to_lowercase();
        t.is_empty()
            || f.title.to_lowercase().contains(&t)
            || f.file_path.to_lowercase().contains(&t)
            || f.vuln_slug.to_lowercase().contains(&t)
    });
    min_ok && sev_ok && verdict_ok && slug_ok && path_ok && agent_ok && text_ok
}

fn identity(f: &Finding) -> String {
    format!("{f:?}")
}

fn multiset<'a>(items: impl Iterator<Item = &'a Finding>) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for f in items {
        *m.entry(identity(f)).or_insert(0) += 1;
    }
    m
}

proptest! {
    /// Filter soundness: nothing returned fails a predicate.
    #[test]
    fn filter_never_returns_an_item_that_fails_its_predicate(
        findings in prop::collection::vec(arb_finding(), 0..40),
        filter in arb_filter(),
    ) {
        for f in filter_findings(&findings, &filter) {
            prop_assert!(oracle_passes(&filter, f), "returned {f:?} for {filter:?}");
        }
    }

    /// Filter completeness: everything that passes every predicate is returned, in order.
    #[test]
    fn filter_returns_every_item_that_passes_in_original_order(
        findings in prop::collection::vec(arb_finding(), 0..40),
        filter in arb_filter(),
    ) {
        let got: Vec<String> = filter_findings(&findings, &filter).into_iter().map(identity).collect();
        let want: Vec<String> = findings.iter().filter(|f| oracle_passes(&filter, f)).map(identity).collect();
        prop_assert_eq!(got, want);
    }

    /// Sorting is a permutation and respects the primary key.
    #[test]
    fn sort_is_a_permutation_ordered_by_its_key(
        findings in prop::collection::vec(arb_finding(), 0..40),
        key in select(vec![SortKey::Severity, SortKey::Path, SortKey::Date]),
        reverse in any::<bool>(),
    ) {
        let mut sorted: Vec<&Finding> = findings.iter().collect();
        sort_findings(&mut sorted, key, reverse);
        prop_assert_eq!(multiset(sorted.iter().copied()), multiset(findings.iter()));
        for pair in sorted.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let ok = match key {
                SortKey::Severity => {
                    let (x, y) = (oracle_rank(a.severity.as_str()), oracle_rank(b.severity.as_str()));
                    if reverse { x >= y } else { x <= y }
                }
                SortKey::Path => if reverse { a.file_path >= b.file_path } else { a.file_path <= b.file_path },
                SortKey::Date => match (a.discovered_at(), b.discovered_at()) {
                    (Some(x), Some(y)) => if reverse { x <= y } else { x >= y },
                    (None, Some(_)) => false,
                    _ => true,
                },
            };
            prop_assert!(ok, "{key:?} reverse={reverse}: {a:?} before {b:?}");
        }
    }

    /// Segment-aware prefix agrees with a split-into-segments oracle.
    #[test]
    fn path_prefix_matches_whole_segments(p in path(), prefix in prop_oneof![path(), Just(String::new())], slash in any::<bool>()) {
        let prefix = if slash { format!("{prefix}/") } else { prefix };
        prop_assert_eq!(path_has_prefix(&p, &prefix), oracle_under(&p, &prefix));
    }
}
