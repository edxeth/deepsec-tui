//! Parser tests. Expected values come from the deepsec 2.3.16 print templates
//! quoted in parse.rs; the fmt_* helpers below re-create those templates,
//! including the ANSI codes the CLI wraps around them.

use super::parse_line;
use crate::run::ansi::strip_ansi;
use crate::run::event::{BatchCounts, Progress, RetryKind, RunCommand, SummaryLabel};
use proptest::prelude::*;

// cli.mjs 4465-4480 (formatters.ts).
const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const GREEN: &str = "\x1b[32m";
const RED: &str = "\x1b[31m";

fn parse_raw(raw: &str) -> Option<Progress> {
    parse_line(&strip_ansi(raw))
}

// --- templates (printer wrapper + processor message) -----------------------

fn fmt_process_batch_started(i: u32, n: u32, files: u32, fl: u32) -> String {
    let msg = format!("Processing batch {i}/{n} ({files} files, {fl} in flight)");
    format!("{BOLD}Batch {i}/{n}{RESET}: {msg}")
}

fn fmt_revalidate_batch_started(i: u32, n: u32, files: u32, m: u32, fl: u32) -> String {
    let msg = format!("Revalidating batch {i}/{n} ({files} files, {m} findings, {fl} in flight)");
    format!("{BOLD}[{i}/{n}]{RESET} {msg}")
}

fn fmt_process_batch_done(i: u32, n: u32, a: u32, f: u32, fl: u32, d: u32) -> String {
    format!("  Batch {i}/{n} complete: {a} analyses, {f} findings ({fl} in flight, {d}/{n} done)")
}

fn fmt_revalidate_batch_done(i: u32, n: u32, c: [u32; 5], fl: u32, d: u32) -> String {
    let unresolved = if c[4] > 0 {
        format!(", unresolved {}", c[4])
    } else {
        String::new()
    };
    format!(
        "  {DIM}Batch {i}/{n}: requested {}, returned {}, matched {}, persisted {}{unresolved} ({fl} in flight, {d}/{n} done){RESET}",
        c[0], c[1], c[2], c[3]
    )
}

fn fmt_batch_failed(i: u32, n: u32, err: &str, fl: u32, d: u32) -> String {
    format!("  Batch {i}/{n} failed: {err} ({fl} in flight, {d}/{n} done)")
}

/// cost_millis renders like JS toFixed(3) with the leading "$".
fn fmt_cost(cost_millis: Option<u32>) -> String {
    cost_millis
        .map(|m| format!(" \u{24}{}.{:03}", m / 1000, m % 1000))
        .unwrap_or_default()
}

fn fmt_investigation_complete(
    tenths: u32,
    turns: u32,
    tools: u32,
    cost_millis: Option<u32>,
    tokens: Option<u64>,
    refusal: bool,
) -> String {
    let cost = fmt_cost(cost_millis);
    let tok = tokens.map(|t| format!(" {t} tokens")).unwrap_or_default();
    let refused = if refusal {
        " \u{26A0}\u{FE0F}  refusal"
    } else {
        ""
    };
    let msg = format!(
        "Investigation complete ({}.{}s, {turns} turns, {tools} tool calls{cost}{tok}{refused})",
        tenths / 10,
        tenths % 10
    );
    format!("  {GREEN}  {msg}{RESET}")
}

fn fmt_revalidation_complete(
    tenths: u32,
    turns: u32,
    cost_millis: Option<u32>,
    verdicts: u32,
    refusal: bool,
) -> String {
    let cost = fmt_cost(cost_millis);
    let refused = if refusal {
        " \u{26A0}\u{FE0F}  refusal"
    } else {
        ""
    };
    let msg = format!(
        "Revalidation complete ({}.{}s, {turns} turns{cost}, {verdicts} verdicts{refused})",
        tenths / 10,
        tenths % 10
    );
    format!("  {GREEN}{msg}{RESET}")
}

fn fmt_process_totals(a: u32, f: u32, failed: u32) -> String {
    let failed = if failed > 0 {
        format!(", {failed} batch(es) failed")
    } else {
        String::new()
    };
    format!("  {DIM}Processing complete: {a} analyses, {f} findings{failed}{RESET}")
}

fn fmt_revalidate_totals(v: [u32; 7], rejected: u32, unresolved: u32) -> String {
    let rej = if rejected > 0 {
        format!(", {rejected} DUPE rejected")
    } else {
        String::new()
    };
    let unr = if unresolved > 0 {
        format!(", {unresolved} UNRESOLVED")
    } else {
        String::new()
    };
    format!(
        "{DIM}Revalidation complete: {}/{} findings \u{2014} TP: {}, FP: {}, Fixed: {}, Uncertain: {}, Dupe: {}{rej}{unr}{RESET}",
        v[0], v[1], v[2], v[3], v[4], v[5], v[6]
    )
}

fn fmt_run_finished(command: &str, run_id: &str) -> String {
    format!("{GREEN}{command} complete.{RESET} Run: {BOLD}{run_id}{RESET}")
}

// --- examples, one per form -----------------------------------------------

// Form: run headers (79182, 79292, 79639) give command and project.
#[test]
fn headers_give_command_and_project() {
    assert_eq!(
        parse_raw(&format!(
            "{BOLD}Processing{RESET} project {BOLD}acme{RESET}"
        )),
        Some(Progress::RunStarted {
            command: RunCommand::Process,
            project: "acme".into()
        })
    );
    assert_eq!(
        parse_raw(&format!(
            "{BOLD}Direct process{RESET} project {BOLD}acme{RESET}"
        )),
        Some(Progress::RunStarted {
            command: RunCommand::ProcessDirect,
            project: "acme".into()
        })
    );
    assert_eq!(
        parse_raw(&format!(
            "{BOLD}Revalidating{RESET} findings for project {BOLD}acme{RESET}"
        )),
        Some(Progress::RunStarted {
            command: RunCommand::Revalidate,
            project: "acme".into()
        })
    );
}

// Form: "  Resuming run: <id>" (79189) is the only run id before the end.
#[test]
fn resuming_run_gives_run_id() {
    assert_eq!(
        parse_raw("  Resuming run: 20261124101010-0123456789abcdef"),
        Some(Progress::ResumingRun {
            run_id: "20261124101010-0123456789abcdef".into()
        })
    );
}

// Form: process batch start (79101 + 72863).
#[test]
fn process_batch_start() {
    assert_eq!(
        parse_raw(&fmt_process_batch_started(3, 12, 5, 2)),
        Some(Progress::BatchStarted {
            index: 3,
            total: 12,
            files: 5,
            findings: None,
            in_flight: 2
        })
    );
}

// Form: revalidate batch start (79591 + 73432) carries a findings count.
#[test]
fn revalidate_batch_start() {
    assert_eq!(
        parse_raw(&fmt_revalidate_batch_started(1, 4, 5, 9, 1)),
        Some(Progress::BatchStarted {
            index: 1,
            total: 4,
            files: 5,
            findings: Some(9),
            in_flight: 1
        })
    );
}

// Form: process batch complete (79129 + 72967).
#[test]
fn process_batch_complete() {
    assert_eq!(
        parse_raw(&fmt_process_batch_done(2, 12, 5, 1, 3, 2)),
        Some(Progress::BatchFinished {
            index: 2,
            total: 12,
            counts: BatchCounts::Process {
                analyses: 5,
                findings: 1
            },
            in_flight: 3,
            done: 2,
        })
    );
}

// Form: revalidate batch counts (79609 + 73513), with unresolved.
#[test]
fn revalidate_batch_complete() {
    assert_eq!(
        parse_raw(&fmt_revalidate_batch_done(1, 2, [4, 4, 3, 3, 1], 0, 1)),
        Some(Progress::BatchFinished {
            index: 1,
            total: 2,
            counts: BatchCounts::Revalidate {
                requested: 4,
                returned: 4,
                matched: 3,
                persisted: 3,
                unresolved: 1
            },
            in_flight: 0,
            done: 1,
        })
    );
}

// Form: batch failed (72987/73533); the error may itself contain parentheses.
#[test]
fn batch_failed_keeps_error_with_parentheses() {
    let err = "Agent output did not include any of the 5 target file(s). First 400 chars: (x)";
    assert_eq!(
        parse_raw(&fmt_batch_failed(4, 5, err, 1, 4)),
        Some(Progress::BatchFailed {
            index: 4,
            total: 5,
            error: err.into(),
            in_flight: Some(1),
            done: Some(4),
        })
    );
}

// Form: a batch failure whose message continues on later lines has no counts yet.
#[test]
fn batch_failed_first_line_of_multiline_error() {
    assert_eq!(
        parse_raw("  Batch 1/2 failed: JSON parse failed: Unexpected token"),
        Some(Progress::BatchFailed {
            index: 1,
            total: 2,
            error: "JSON parse failed: Unexpected token".into(),
            in_flight: None,
            done: None,
        })
    );
}

// Form: agent complete with cost and tokens (68736-68740) gives the batch cost.
#[test]
fn investigation_complete_gives_cost_and_tokens() {
    assert_eq!(
        parse_raw(&fmt_investigation_complete(
            423,
            12,
            40,
            Some(1234),
            Some(98765),
            true
        )),
        Some(Progress::AgentFinished {
            seconds: 42.3,
            cost_usd: Some(1.234),
            tokens: Some(98765),
            verdicts: None,
            refusal: true,
        })
    );
    // Pi variant (70736): " refusal" without the emoji, no cost.
    assert_eq!(
        parse_raw("    Investigation complete (5.0s, 2 turns, 3 tool calls refusal)"),
        Some(Progress::AgentFinished {
            seconds: 5.0,
            cost_usd: None,
            tokens: None,
            verdicts: None,
            refusal: true
        })
    );
}

// Form: revalidation agent complete (68943) gives verdict count and cost.
#[test]
fn revalidation_complete_gives_verdicts() {
    assert_eq!(
        parse_raw(&fmt_revalidation_complete(100, 3, Some(50), 7, false)),
        Some(Progress::AgentFinished {
            seconds: 10.0,
            cost_usd: Some(0.05),
            tokens: None,
            verdicts: Some(7),
            refusal: false
        })
    );
}

// Form: agent errors (68657, 68864, 69234, 69502, 69518, 70474, 70652).
#[test]
fn agent_errors() {
    for msg in [
        "Agent SDK error: boom",
        "SDK error: boom",
        "Codex item error: boom",
        "Codex turn failed: boom",
        "Codex SDK error: boom",
        "Pi assistant error: boom",
        "Pi SDK error: boom",
    ] {
        let line = format!("  {RED}  {msg}{RESET}");
        assert_eq!(
            parse_raw(&line),
            Some(Progress::AgentError {
                message: msg.into()
            }),
            "{msg}"
        );
    }
}

// Form: transient retry (68545, 68789, 70619, 70780) with the rate-limit heuristic.
#[test]
fn transient_retry_notices() {
    let line = format!(
        "  {DIM}  Retrying Pi batch after transient error (attempt 2/3): 429 Too Many Requests{RESET}"
    );
    assert_eq!(
        parse_raw(&line),
        Some(Progress::Retry {
            kind: RetryKind::TransientError,
            attempt: Some(2),
            max_attempts: Some(3),
            message: "429 Too Many Requests".into(),
            rate_limit: true,
        })
    );
    let line = "      Retrying revalidation batch after transient error (attempt 1/3): ECONNRESET";
    assert!(matches!(
        parse_raw(line),
        Some(Progress::Retry {
            kind: RetryKind::TransientError,
            attempt: Some(1),
            rate_limit: false,
            ..
        })
    ));
}

// Form: Pi retry (70491), Codex empty completion (69554), per-file retry (73448).
#[test]
fn other_retry_notices() {
    assert!(matches!(
        parse_raw("    Pi retry 1/4: rate_limit_error"),
        Some(Progress::Retry {
            kind: RetryKind::PiRetry,
            attempt: Some(1),
            max_attempts: Some(4),
            rate_limit: true,
            ..
        })
    ));
    assert!(matches!(
        parse_raw(
            "    Codex returned empty completion (likely gateway soft-fail) \u{2014} retrying with backoff (attempt 2/3)"
        ),
        Some(Progress::Retry {
            kind: RetryKind::EmptyCompletion,
            attempt: Some(2),
            max_attempts: Some(3),
            ..
        })
    ));
    assert!(matches!(
        parse_raw(&format!(
            "  {DIM}Batch 2/3: 4 unresolved after repair \u{2014} retrying per file{RESET}"
        )),
        Some(Progress::Retry {
            kind: RetryKind::PerFile,
            attempt: None,
            ..
        })
    ));
}

// Form: quota stop (73029, 73571, 79046).
#[test]
fn quota_exhausted() {
    assert_eq!(
        parse_raw(&format!(
            "  {DIM}Processing stopped: gateway-credits quota/credits exhausted (10 analyses, 1 batch(es) failed before stop){RESET}"
        )),
        Some(Progress::QuotaExhausted {
            source: "gateway-credits".into()
        })
    );
    assert_eq!(
        parse_raw(
            "Revalidation stopped: openai-quota quota/credits exhausted (3 verdicts before stop)"
        ),
        Some(Progress::QuotaExhausted {
            source: "openai-quota".into()
        })
    );
    assert_eq!(
        parse_raw(&format!(
            "{RED}{BOLD}\u{2718} Stopped: Vercel AI Gateway credits exhausted{RESET}"
        )),
        Some(Progress::QuotaExhausted {
            source: "Vercel AI Gateway credits".into()
        })
    );
}

// Form: all-complete totals (73029, 73571).
#[test]
fn totals_lines() {
    assert_eq!(
        parse_raw(&fmt_process_totals(40, 3, 2)),
        Some(Progress::ProcessTotals {
            analyses: 40,
            findings: 3,
            failed_batches: 2
        })
    );
    assert_eq!(
        parse_raw(&fmt_revalidate_totals([9, 10, 4, 3, 1, 1, 0], 2, 1)),
        Some(Progress::RevalidateTotals {
            revalidated: 9,
            requested: 10,
            true_positives: 4,
            false_positives: 3,
            fixed: 1,
            uncertain: 1,
            duplicates: 0,
        })
    );
}

// Form: final summary (79218/79329, 79665) gives the run id; counts follow (79219-79222).
#[test]
fn final_summary() {
    assert_eq!(
        parse_raw(&fmt_run_finished(
            "Processing",
            "20261124101010-0123456789abcdef"
        )),
        Some(Progress::RunFinished {
            command: RunCommand::Process,
            run_id: "20261124101010-0123456789abcdef".into()
        })
    );
    assert_eq!(
        parse_raw(&fmt_run_finished("Revalidation", "r1")),
        Some(Progress::RunFinished {
            command: RunCommand::Revalidate,
            run_id: "r1".into()
        })
    );
    assert_eq!(
        parse_raw("  Analyses: 12"),
        Some(Progress::SummaryCount {
            label: SummaryLabel::Analyses,
            value: 12
        })
    );
    assert_eq!(
        parse_raw("  Findings: 2"),
        Some(Progress::SummaryCount {
            label: SummaryLabel::Findings,
            value: 2
        })
    );
    assert_eq!(
        parse_raw(&format!("  {RED}Errored batches: 1{RESET}")),
        Some(Progress::SummaryCount {
            label: SummaryLabel::ErroredBatches,
            value: 1
        })
    );
}

// Form: nothing to do (72790, 72836, 72671, 79302), direct result (79368, 79372),
// errored batches (79242), commander error (3232).
#[test]
fn outcome_lines() {
    for reason in [
        "No files to process",
        "Nothing to claim \u{2014} another run owned every candidate file.",
        "Run 20261124101010-0123456789abcdef already completed",
        "No files matched --diff HEAD (after ignore filter).",
    ] {
        assert_eq!(
            parse_raw(&format!("  {DIM}{reason}{RESET}")),
            Some(Progress::NothingToDo {
                reason: reason.into()
            })
        );
    }
    assert_eq!(
        parse_raw(&format!("{RED}3 new finding(s) \u{2014} exiting 1{RESET}")),
        Some(Progress::DirectResult { new_findings: 3 })
    );
    assert_eq!(
        parse_raw(&format!("{GREEN}No findings.{RESET}")),
        Some(Progress::DirectResult { new_findings: 0 })
    );
    assert_eq!(
        parse_raw(&format!(
            "{RED}2 batch(es) errored \u{2014} exiting 1 (agent failure, not a clean review).{RESET}"
        )),
        Some(Progress::BatchesErrored { count: 2 })
    );
    assert_eq!(
        parse_raw("error: unknown option '--bogus'"),
        Some(Progress::Fatal {
            message: "unknown option '--bogus'".into()
        })
    );
}

// Requirement: lines with no known form are not parsed (they stay raw lines).
#[test]
fn unknown_lines_are_not_parsed() {
    for line in [
        "",
        "   ",
        "  Agent: pi (zai/glm-5.2)",
        "  Root: /src",
        // A 'tool:' line is a known form since item 4 (ToolCall).
        "      Turn 3 (12s, 4 tool calls)",
        "Batch x/2: Processing batch",
        "Batch 1/2 complete: lots",
        "  Findings:       4",
        "Processing complete. Run: two words",
        "99999999999 new finding(s) \u{2014} exiting 1",
    ] {
        assert_eq!(parse_raw(line), None, "{line:?}");
    }
}

// --- properties ---------------------------------------------------------------

/// Fragments of known forms, so random input reaches deep parser branches.
fn fragment() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::sample::select(vec![
            "Batch ",
            "[",
            "] Revalidating batch ",
            ": Processing batch ",
            " complete: ",
            " failed: ",
            ": requested ",
            ", unresolved ",
            " (",
            " in flight, ",
            " done)",
            " files, ",
            " findings, ",
            " in flight)",
            "Investigation complete (",
            "Revalidation complete (",
            "Revalidation complete: ",
            "Processing complete: ",
            "Retrying ",
            " after transient error (attempt ",
            "Pi retry ",
            "\u{2718} Stopped: ",
            " tokens",
            " verdicts",
            "\u{24}",
            "/",
            ")",
            "\u{2014}",
            "Processing project ",
            "Direct process project ",
            "Revalidating findings for project ",
            "Resuming run: ",
            "Processing complete. Run: ",
            "Revalidation complete. Run: ",
            "Processing stopped: ",
            "Revalidation stopped: ",
            " quota/credits exhausted",
            " exhausted",
            "Run ",
            " already completed",
            "No files matched ",
            " (after ignore filter).",
            " new finding(s) \u{2014} exiting 1",
            " batch(es) errored \u{2014} exiting 1",
            " batch(es) failed",
            " analyses, ",
            " findings",
            " findings \u{2014} TP: ",
            ", FP: ",
            ", Dupe: ",
            "Analyses: ",
            "Findings: ",
            "Errored batches: ",
            "error: ",
            "Pi SDK error: ",
            "Codex returned empty completion (likely gateway soft-fail) \u{2014} retrying with backoff (attempt ",
            " unresolved after repair \u{2014} retrying per file",
            "):",
            ":",
            " ",
            "\u{e9}",
            "\u{1F600}",
        ])
        .prop_map(str::to_string),
        "[0-9]{1,12}",
        "[0-9]{1,4}\\.[0-9]{0,4}s?",
        any::<String>(),
    ]
}

fn soup() -> impl Strategy<Value = String> {
    proptest::collection::vec(fragment(), 0..12).prop_map(|v| v.concat())
}

proptest! {
    // Property: the parser never panics on arbitrary text.
    #[test]
    fn never_panics_on_any_string(s in any::<String>()) {
        let _ = parse_line(&s);
        let _ = parse_raw(&s);
    }

    // Property: the parser never panics on concatenations of known fragments.
    #[test]
    fn never_panics_on_fragment_soup(s in soup()) {
        let _ = parse_line(&s);
    }

    // Property: a line starting with a letter no form starts with is never parsed.
    #[test]
    fn foreign_prefix_is_rejected(s in any::<String>()) {
        let line = format!("zz{s}");
        prop_assert_eq!(parse_line(&line), None);
    }

    // Round trip: process batch start.
    #[test]
    fn roundtrip_process_batch_started(i in any::<u32>(), n in any::<u32>(), files in any::<u32>(), fl in any::<u32>()) {
        prop_assert_eq!(
            parse_raw(&fmt_process_batch_started(i, n, files, fl)),
            Some(Progress::BatchStarted { index: i, total: n, files, findings: None, in_flight: fl })
        );
    }

    // Round trip: revalidate batch start.
    #[test]
    fn roundtrip_revalidate_batch_started(i in any::<u32>(), n in any::<u32>(), files in any::<u32>(), m in any::<u32>(), fl in any::<u32>()) {
        prop_assert_eq!(
            parse_raw(&fmt_revalidate_batch_started(i, n, files, m, fl)),
            Some(Progress::BatchStarted { index: i, total: n, files, findings: Some(m), in_flight: fl })
        );
    }

    // Round trip: process batch complete.
    #[test]
    fn roundtrip_process_batch_done(i in any::<u32>(), n in any::<u32>(), a in any::<u32>(), f in any::<u32>(), fl in any::<u32>(), d in any::<u32>()) {
        prop_assert_eq!(
            parse_raw(&fmt_process_batch_done(i, n, a, f, fl, d)),
            Some(Progress::BatchFinished { index: i, total: n, counts: BatchCounts::Process { analyses: a, findings: f }, in_flight: fl, done: d })
        );
    }

    // Round trip: revalidate batch counts (unresolved 0 means the suffix is omitted).
    #[test]
    fn roundtrip_revalidate_batch_done(i in any::<u32>(), n in any::<u32>(), c in any::<[u32; 5]>(), fl in any::<u32>(), d in any::<u32>()) {
        prop_assert_eq!(
            parse_raw(&fmt_revalidate_batch_done(i, n, c, fl, d)),
            Some(Progress::BatchFinished {
                index: i,
                total: n,
                counts: BatchCounts::Revalidate { requested: c[0], returned: c[1], matched: c[2], persisted: c[3], unresolved: c[4] },
                in_flight: fl,
                done: d,
            })
        );
    }

    // Round trip: batch failed, for single-line error texts.
    #[test]
    fn roundtrip_batch_failed(i in any::<u32>(), n in any::<u32>(), err in "[^\\p{Cc}]*", fl in any::<u32>(), d in any::<u32>()) {
        prop_assert_eq!(
            parse_raw(&fmt_batch_failed(i, n, &err, fl, d)),
            Some(Progress::BatchFailed { index: i, total: n, error: err.clone(), in_flight: Some(fl), done: Some(d) })
        );
    }

    // Round trip: investigation complete with optional cost, tokens, refusal.
    #[test]
    fn roundtrip_investigation_complete(
        tenths in any::<u32>(), turns in any::<u32>(), tools in any::<u32>(),
        cost in proptest::option::of(any::<u32>()), tokens in proptest::option::of(any::<u64>()), refusal in any::<bool>()
    ) {
        prop_assert_eq!(
            parse_raw(&fmt_investigation_complete(tenths, turns, tools, cost, tokens, refusal)),
            Some(Progress::AgentFinished {
                seconds: f64::from(tenths) / 10.0,
                cost_usd: cost.map(|m| f64::from(m) / 1000.0),
                tokens,
                verdicts: None,
                refusal,
            })
        );
    }

    // Round trip: revalidation complete with verdicts.
    #[test]
    fn roundtrip_revalidation_complete(
        tenths in any::<u32>(), turns in any::<u32>(), cost in proptest::option::of(any::<u32>()), verdicts in any::<u32>(), refusal in any::<bool>()
    ) {
        prop_assert_eq!(
            parse_raw(&fmt_revalidation_complete(tenths, turns, cost, verdicts, refusal)),
            Some(Progress::AgentFinished {
                seconds: f64::from(tenths) / 10.0,
                cost_usd: cost.map(|m| f64::from(m) / 1000.0),
                tokens: None,
                verdicts: Some(verdicts),
                refusal,
            })
        );
    }

    // Round trip: process totals.
    #[test]
    fn roundtrip_process_totals(a in any::<u32>(), f in any::<u32>(), failed in any::<u32>()) {
        prop_assert_eq!(
            parse_raw(&fmt_process_totals(a, f, failed)),
            Some(Progress::ProcessTotals { analyses: a, findings: f, failed_batches: failed })
        );
    }

    // Round trip: revalidate totals with optional suffixes.
    #[test]
    fn roundtrip_revalidate_totals(v in any::<[u32; 7]>(), rejected in any::<u32>(), unresolved in any::<u32>()) {
        prop_assert_eq!(
            parse_raw(&fmt_revalidate_totals(v, rejected, unresolved)),
            Some(Progress::RevalidateTotals {
                revalidated: v[0], requested: v[1], true_positives: v[2], false_positives: v[3],
                fixed: v[4], uncertain: v[5], duplicates: v[6],
            })
        );
    }

    // Round trip: final summary run id (generateRunId: YYYYMMDDHHMMSS-<16 hex>).
    #[test]
    fn roundtrip_run_finished(run_id in "[0-9]{14}-[0-9a-f]{16}", reval in any::<bool>()) {
        let (word, command) = if reval { ("Revalidation", RunCommand::Revalidate) } else { ("Processing", RunCommand::Process) };
        prop_assert_eq!(
            parse_raw(&fmt_run_finished(word, &run_id)),
            Some(Progress::RunFinished { command, run_id: run_id.clone() })
        );
    }

    // Round trip: transient retry notice keeps attempt numbers and message.
    #[test]
    fn roundtrip_transient_retry(
        what in prop::sample::select(vec!["batch", "revalidation batch", "Pi batch", "Pi revalidation"]),
        a in any::<u32>(), b in any::<u32>(), msg in "[^\\p{Cc}]{0,200}"
    ) {
        let line = format!("  {DIM}  Retrying {what} after transient error (attempt {a}/{b}): {msg}{RESET}");
        match parse_raw(&line) {
            Some(Progress::Retry { kind: RetryKind::TransientError, attempt, max_attempts, message, .. }) => {
                prop_assert_eq!(attempt, Some(a));
                prop_assert_eq!(max_attempts, Some(b));
                prop_assert_eq!(message, msg.trim_end().to_string());
            }
            other => prop_assert!(false, "unexpected {:?}", other),
        }
    }
}

// Item 4: real lines of deepsec 2.3.16 with the Pi agent (evidence of
// 2026-11-25: 06-tui-stdout.txt, 13-revalidate.raw; shortened, ANSI kept).
// The lines the run view uses are parsed: the direct check's file total,
// the agent's turns and its tool calls. The rest stay unmatched on purpose
// (the run view already knows them from its settings, or they name nothing
// it shows; see parse.rs).
const REAL_LOG: &str = include_str!("real-2026-11-25.log");

#[test]
fn real_lines_used_by_the_run_view_are_parsed() {
    let parsed: Vec<(String, Option<Progress>)> = REAL_LOG
        .lines()
        .map(|l| (strip_ansi(l).trim().to_string(), parse_raw(l)))
        .collect();
    let of = |line: &str| {
        parsed
            .iter()
            .find(|(t, _)| t == line)
            .unwrap_or_else(|| panic!("{line} is not in the log"))
            .1
            .clone()
    };
    assert_eq!(of("Files: 2"), Some(Progress::DirectFiles { files: 2 }));
    assert_eq!(
        of("Pi turn 1 (investigate)"),
        Some(Progress::AgentTurn { turn: 1 })
    );
    assert_eq!(
        of("Pi turn 1 (revalidate)"),
        Some(Progress::AgentTurn { turn: 1 })
    );
    assert_eq!(of("tool: read: src/format.ts"), Some(Progress::ToolCall));
    assert_eq!(of("tool: grep: ."), Some(Progress::ToolCall));
    for unused in [
        "Agent: pi (anthropic/claude-haiku-5-5)",
        "Root: /tmp/deepsec-real-run/lantern",
        "Source: files-from:/tmp/deepsec-real-run/xdg/cache/deepsec-tui/lists/check-uncommitted.3268651.1795624479147626762.1.list",
        "Scanning 2 file(s)\u{2026}",
        "1 candidate(s) across 2 file(s)",
        "> Investigating 1 file(s) with Pi (anthropic/claude-haiku-5-5)",
        "Min severity: HIGH",
        "Re-investigating files with < 1 analyses",
        "Next:",
    ] {
        assert_eq!(of(unused), None, "{unused}");
    }
}

// The new forms do not take lines of other forms: a summary 'Files:' of
// another command (78819) and a 'tool:' that is a word of a message.
#[test]
fn new_forms_are_exact() {
    assert_eq!(parse_line("Files: 3 analyzed, 1 pending"), None);
    assert_eq!(parse_line("Files: "), None);
    assert_eq!(parse_line("Pi turn x (investigate)"), None);
    assert_eq!(parse_line("Pi turn 2"), None);
    assert_eq!(parse_line("tools: read"), None);
}
