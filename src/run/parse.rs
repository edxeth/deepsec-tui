//! Line parsers for deepsec 2.3.16 `process` and `revalidate` output.
//!
//! Input is one line with ANSI codes already removed ([`super::strip_ansi`]).
//! Each parser quotes the printing source line from
//! /home/devkit/.bun/install/global/node_modules/deepsec/dist/cli.mjs
//! (deepsec 2.3.16). A line that matches no form returns `None`; parsers never
//! panic. Counts that do not fit in `u32` make the line unmatched.

use super::event::{BatchCounts, Progress, RetryKind, RunCommand, SummaryLabel};

/// Parses one stripped output line into a progress event.
pub fn parse_line(text: &str) -> Option<Progress> {
    let s = text.trim();
    if s.is_empty() {
        return None;
    }
    run_started(s)
        .or_else(|| resuming_run(s))
        .or_else(|| process_batch_started(s))
        .or_else(|| revalidate_batch_started(s))
        .or_else(|| batch_line(s))
        .or_else(|| agent_finished(s))
        .or_else(|| agent_error(s))
        .or_else(|| retry(s))
        .or_else(|| quota_exhausted(s))
        .or_else(|| process_totals(s))
        .or_else(|| revalidate_totals(s))
        .or_else(|| run_finished(s))
        .or_else(|| summary_count(s))
        .or_else(|| nothing_to_do(s))
        .or_else(|| direct_result(s))
        .or_else(|| batches_errored(s))
        .or_else(|| fatal(s))
        .or_else(|| direct_files(s))
        .or_else(|| agent_turn(s))
        .or_else(|| tool_call(s))
}

/// A small cursor over the line. Every method returns `None` instead of
/// panicking; slicing happens only at indices returned by `find`/`strip_*`.
struct Cur<'a>(&'a str);

impl<'a> Cur<'a> {
    fn lit(&mut self, s: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(s)?;
        Some(())
    }

    fn digits(&mut self) -> Option<&'a str> {
        let end = self
            .0
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(self.0.len());
        if end == 0 {
            return None;
        }
        let (d, rest) = self.0.split_at(end);
        self.0 = rest;
        Some(d)
    }

    fn num(&mut self) -> Option<u32> {
        self.digits()?.parse().ok()
    }

    /// `a/b`
    fn frac(&mut self) -> Option<(u32, u32)> {
        let a = self.num()?;
        self.lit("/")?;
        let b = self.num()?;
        Some((a, b))
    }

    /// Text up to the next `pat`, consuming `pat`.
    fn until(&mut self, pat: &str) -> Option<&'a str> {
        let i = self.0.find(pat)?;
        let head = &self.0[..i];
        self.0 = &self.0[i + pat.len()..];
        Some(head)
    }

    fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }

    fn rest(&self) -> &'a str {
        self.0
    }
}

/// A non-empty single word (project ids and run ids have no spaces).
fn word(s: &str) -> Option<String> {
    (!s.is_empty() && !s.contains(char::is_whitespace)).then(|| s.to_string())
}

fn run_started(s: &str) -> Option<Progress> {
    // 79182: console.log(`${BOLD}Processing${RESET} project ${BOLD}${projectId}${RESET}`);
    // 79292: console.log(`${BOLD}Direct process${RESET} project ${BOLD}${projectId}${RESET}`);
    // 79639: console.log(`${BOLD}Revalidating${RESET} findings for project ${BOLD}${projectId}${RESET}`);
    let forms = [
        ("Processing project ", RunCommand::Process),
        ("Direct process project ", RunCommand::ProcessDirect),
        ("Revalidating findings for project ", RunCommand::Revalidate),
    ];
    forms.into_iter().find_map(|(prefix, command)| {
        let project = word(s.strip_prefix(prefix)?)?;
        Some(Progress::RunStarted { command, project })
    })
}

fn resuming_run(s: &str) -> Option<Progress> {
    // 79189: console.log(`  Resuming run: ${opts.runId}`);
    let run_id = word(s.strip_prefix("Resuming run: ")?)?;
    Some(Progress::ResumingRun { run_id })
}

/// `(<k> files, [<m> findings, ]<f> in flight)` at the end of a batch start.
fn batch_start_tail(c: &mut Cur<'_>, with_findings: bool) -> Option<(u32, Option<u32>, u32)> {
    c.lit(" (")?;
    let files = c.num()?;
    c.lit(" files, ")?;
    let findings = if with_findings {
        let m = c.num()?;
        c.lit(" findings, ")?;
        Some(m)
    } else {
        None
    };
    let in_flight = c.num()?;
    c.lit(" in flight)")?;
    c.end()?;
    Some((files, findings, in_flight))
}

fn process_batch_started(s: &str) -> Option<Progress> {
    // 79101: console.log(`${BOLD}Batch ${(progress.batchIndex ?? 0) + 1}/${progress.totalBatches}${RESET}: ${progress.message}`);
    // 72863: message: `Processing batch ${i + 1}/${batches.length} (${batch.length} files, ${batchesInFlight} in flight)`,
    let mut c = Cur(s);
    c.lit("Batch ")?;
    let (index, total) = c.frac()?;
    c.lit(": Processing batch ")?;
    c.frac()?;
    let (files, findings, in_flight) = batch_start_tail(&mut c, false)?;
    Some(Progress::BatchStarted {
        index,
        total,
        files,
        findings,
        in_flight,
    })
}

fn revalidate_batch_started(s: &str) -> Option<Progress> {
    // 79591: console.log(`${BOLD}[${(progress.batchIndex ?? 0) + 1}/${progress.totalBatches}]${RESET} ${progress.message}`);
    // 73432: message: `Revalidating batch ${idx + 1}/${batches.length} (${batch.length} files, ${requested.length} findings, ${batchesInFlight} in flight)`,
    let mut c = Cur(s);
    c.lit("[")?;
    let (index, total) = c.frac()?;
    c.lit("] Revalidating batch ")?;
    c.frac()?;
    let (files, findings, in_flight) = batch_start_tail(&mut c, true)?;
    Some(Progress::BatchStarted {
        index,
        total,
        files,
        findings,
        in_flight,
    })
}

/// `(<f> in flight, <d>/<N> done)` with nothing after it.
fn done_tail(s: &str) -> Option<(u32, u32)> {
    let mut c = Cur(s);
    c.lit("(")?;
    let in_flight = c.num()?;
    c.lit(" in flight, ")?;
    let (done, _total) = c.frac()?;
    c.lit(" done)")?;
    c.end()?;
    Some((in_flight, done))
}

/// Lines that start with `Batch i/N` and are printed indented by
/// `batch_complete`: process complete/failed, revalidate counts/failed/retry.
fn batch_line(s: &str) -> Option<Progress> {
    let mut c = Cur(s);
    c.lit("Batch ")?;
    let (index, total) = c.frac()?;
    let rest = c.rest();

    if let Some(body) = rest.strip_prefix(" complete: ") {
        // 79129: console.log(`  ${progress.message}`);
        // 72967: message: `Batch ${i + 1}/${batches.length} complete: ${results.length} analyses, ${...} findings (${batchesInFlight} in flight, ${batchesCompleted}/${batches.length} done)`,
        let mut c = Cur(body);
        let analyses = c.num()?;
        c.lit(" analyses, ")?;
        let findings = c.num()?;
        c.lit(" findings ")?;
        let (in_flight, done) = done_tail(c.rest())?;
        return Some(Progress::BatchFinished {
            index,
            total,
            counts: BatchCounts::Process { analyses, findings },
            in_flight,
            done,
        });
    }

    if let Some(body) = rest.strip_prefix(" failed: ") {
        // 72987 (process) and 73533 (revalidate):
        // message: `Batch ${i + 1}/${batches.length} failed: ${err instanceof Error ? err.message : String(err)} (${batchesInFlight} in flight, ${batchesCompleted}/${batches.length} done)`,
        // The error text can contain " (" and newlines, so the counts are
        // taken from the last " (" only when they form the exact tail.
        let split = body
            .rfind(" (")
            .and_then(|i| done_tail(&body[i + 1..]).map(|t| (i, t)));
        let (error, in_flight, done) = match split {
            Some((i, (f, d))) => (&body[..i], Some(f), Some(d)),
            None => (body, None, None),
        };
        return Some(Progress::BatchFailed {
            index,
            total,
            error: error.to_string(),
            in_flight,
            done,
        });
    }

    let body = rest.strip_prefix(": ")?;
    if let Some(r) = body.strip_prefix("requested ") {
        // 79609: console.log(`  ${DIM}${progress.message}${RESET}`);
        // 73513: message: `Batch ${idx + 1}/${batches.length}: requested ${first.expectedCount}, returned ${first.returnedCount}, matched ${first.matchedCount}, persisted ${persisted}${unresolved.length > 0 ? `, unresolved ${unresolved.length}` : ""} (${batchesInFlight} in flight, ${batchesCompleted}/${batches.length} done)`,
        let mut c = Cur(r);
        let requested = c.num()?;
        c.lit(", returned ")?;
        let returned = c.num()?;
        c.lit(", matched ")?;
        let matched = c.num()?;
        c.lit(", persisted ")?;
        let persisted = c.num()?;
        let unresolved = if c.lit(", unresolved ").is_some() {
            c.num()?
        } else {
            0
        };
        c.lit(" ")?;
        let (in_flight, done) = done_tail(c.rest())?;
        return Some(Progress::BatchFinished {
            index,
            total,
            counts: BatchCounts::Revalidate {
                requested,
                returned,
                matched,
                persisted,
                unresolved,
            },
            in_flight,
            done,
        });
    }

    // 73448: message: `Batch ${idx + 1}/${batches.length}: ${unresolved.length} unresolved after repair \u2014 retrying per file`,
    let mut c = Cur(body);
    c.num()?;
    c.lit(" unresolved after repair \u{2014} retrying per file")?;
    c.end()?;
    Some(Progress::Retry {
        kind: RetryKind::PerFile,
        attempt: None,
        max_attempts: None,
        message: s.to_string(),
        rate_limit: false,
    })
}

fn agent_finished(s: &str) -> Option<Progress> {
    // 68740 (claude), 69673 (codex), 70736 (pi):
    // message: `Investigation complete (${(durationMs / 1e3).toFixed(1)}s, ${turnCount} turns, ${toolUseCount} tool calls${costStr}${tokensStr}${refusal?.refused ? " \u26A0\uFE0F  refusal" : ""})`
    // 68943 (claude), 69961 (codex), 70891 (pi):
    // message: `Revalidation complete (${(durationMs / 1e3).toFixed(1)}s, ${turnCount} turns${costStr}, ${verdicts.length} verdicts${refusal?.refused ? " \u26A0\uFE0F  refusal" : ""})`
    // 68736: const costStr = sdkMeta.costUsd != null ? ` $${sdkMeta.costUsd.toFixed(3)}` : "";
    // 68737: const tokensStr = sdkMeta.usage ? ` ${sdkMeta.usage.inputTokens + sdkMeta.usage.outputTokens} tokens` : "";
    // Printed by 79118 (process: `  ${GREEN}  ${ap.message}${RESET}`) and
    // 79600 (revalidate: `  ${GREEN}${ap.message}${RESET}`).
    let inner = s
        .strip_prefix("Investigation complete (")
        .or_else(|| s.strip_prefix("Revalidation complete ("))?
        .strip_suffix(')')?;
    let words: Vec<&str> = inner.split([' ', ',']).filter(|w| !w.is_empty()).collect();
    let seconds = words.first()?.strip_suffix('s')?.parse::<f64>().ok()?;
    let mut cost_usd = None;
    let mut tokens = None;
    let mut verdicts = None;
    for (i, w) in words.iter().enumerate() {
        if let Some(c) = w.strip_prefix('$') {
            cost_usd = c.parse::<f64>().ok().filter(|v| v.is_finite());
        }
        let next = words.get(i + 1).copied();
        if next == Some("tokens") {
            tokens = w.parse::<u64>().ok();
        }
        if next == Some("verdicts") {
            verdicts = w.parse::<u32>().ok();
        }
    }
    Some(Progress::AgentFinished {
        seconds,
        cost_usd,
        tokens,
        verdicts,
        refusal: words.last() == Some(&"refusal"),
    })
}

fn agent_error(s: &str) -> Option<Progress> {
    // 68657: message: `Agent SDK error: ${lastError.slice(0, 300)}`
    // 68864: yield { type: "error", message: `SDK error: ${lastError.slice(0, 300)}` };
    // 69234: return { type: "error", message: `Codex item error: ${item.message.slice(0, 300)}` };
    // 69502: message: `Codex turn failed: ${lastError.slice(0, 300)}`
    // 69518: message: `Codex SDK error: ${lastError.slice(0, 300)}`
    // 70474: push({ type: "error", message: `Pi assistant error: ${detail.slice(0, 300)}` });
    // 70652: yield { type: "error", message: `Pi SDK error: ${lastError.slice(0, 300)}` };
    const PREFIXES: [&str; 7] = [
        "Agent SDK error: ",
        "SDK error: ",
        "Codex item error: ",
        "Codex turn failed: ",
        "Codex SDK error: ",
        "Pi assistant error: ",
        "Pi SDK error: ",
    ];
    PREFIXES
        .iter()
        .any(|p| s.starts_with(p))
        .then(|| Progress::AgentError {
            message: s.to_string(),
        })
}

/// deepsec's transient pattern includes 429 and rate limits (cli.mjs 67743:
/// /\b(5\d\d|429|...|overloaded|rate[_ -]?limit)\b/i). This flag only looks
/// for the last two.
fn mentions_rate_limit(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("rate-limit")
        || lower.contains("ratelimit")
}

/// The text after `": "`; the line is trimmed, so an empty message leaves
/// only the colon.
fn message_after_colon<'a>(c: &Cur<'a>) -> &'a str {
    c.rest().strip_prefix(' ').unwrap_or(c.rest())
}

fn retry(s: &str) -> Option<Progress> {
    let make = |kind, attempt: Option<(u32, u32)>, message: &str| Progress::Retry {
        kind,
        attempt: attempt.map(|a| a.0),
        max_attempts: attempt.map(|a| a.1),
        message: message.to_string(),
        rate_limit: mentions_rate_limit(message),
    };

    // 68545: message: `Retrying batch after transient error (attempt ${attempt}/${MAX_ATTEMPTS}): ${lastError.slice(0, 200)}`
    // 68789: message: `Retrying revalidation batch after transient error (attempt ...): ...`
    // 70619: message: `Retrying Pi batch after transient error (attempt ...): ...`
    // 70780: message: `Retrying Pi revalidation after transient error (attempt ...): ...`
    if let Some(r) = s.strip_prefix("Retrying ") {
        let mut c = Cur(r);
        c.until(" after transient error (attempt ")?;
        let attempt = c.frac()?;
        c.lit("):")?;
        return Some(make(
            RetryKind::TransientError,
            Some(attempt),
            message_after_colon(&c),
        ));
    }
    // 70491: message: `Pi retry ${e.attempt}/${e.maxAttempts}: ${String(e.errorMessage ?? "").slice(0, 200)}`
    if let Some(r) = s.strip_prefix("Pi retry ") {
        let mut c = Cur(r);
        let attempt = c.frac()?;
        c.lit(":")?;
        return Some(make(
            RetryKind::PiRetry,
            Some(attempt),
            message_after_colon(&c),
        ));
    }
    // 69554: message: `Codex returned empty completion (likely gateway soft-fail) \u2014 retrying with backoff (attempt ${attempt}/${MAX_ATTEMPTS})`
    let mut c = Cur(s);
    c.lit("Codex returned empty completion (likely gateway soft-fail) \u{2014} retrying with backoff (attempt ")?;
    let attempt = c.frac()?;
    c.lit(")")?;
    c.end()?;
    Some(Progress::Retry {
        kind: RetryKind::EmptyCompletion,
        attempt: Some(attempt.0),
        max_attempts: Some(attempt.1),
        message: s.to_string(),
        rate_limit: false,
    })
}

fn quota_exhausted(s: &str) -> Option<Progress> {
    // 73029: `Processing stopped: ${quotaExhausted.source} quota/credits exhausted (${totalAnalyses} analyses, ${batchesFailed} batch(es) failed before stop)`
    // 73571: `Revalidation stopped: ${quotaExhausted.source} quota/credits exhausted (${totalRevalidated} verdicts before stop)`
    for prefix in ["Processing stopped: ", "Revalidation stopped: "] {
        if let Some(r) = s.strip_prefix(prefix) {
            let source = Cur(r).until(" quota/credits exhausted")?;
            return Some(Progress::QuotaExhausted {
                source: source.to_string(),
            });
        }
    }
    // 79046: lines.push(`${RED}${BOLD}\u2718 Stopped: ${sourceLabel(source)} exhausted${RESET}`);
    let label = s
        .strip_prefix("\u{2718} Stopped: ")?
        .strip_suffix(" exhausted")?;
    Some(Progress::QuotaExhausted {
        source: label.to_string(),
    })
}

fn process_totals(s: &str) -> Option<Progress> {
    // 79133: console.log(`  ${DIM}${progress.message}${RESET}`);
    // 73029: `Processing complete: ${totalAnalyses} analyses, ${totalFindings} findings${batchesFailed > 0 ? `, ${batchesFailed} batch(es) failed` : ""}`
    let mut c = Cur(s);
    c.lit("Processing complete: ")?;
    let analyses = c.num()?;
    c.lit(" analyses, ")?;
    let findings = c.num()?;
    c.lit(" findings")?;
    let failed_batches = if c.lit(", ").is_some() {
        let n = c.num()?;
        c.lit(" batch(es) failed")?;
        n
    } else {
        0
    };
    c.end()?;
    Some(Progress::ProcessTotals {
        analyses,
        findings,
        failed_batches,
    })
}

fn revalidate_totals(s: &str) -> Option<Progress> {
    // 79612: console.log(`${DIM}${progress.message}${RESET}`);
    // 73571: `Revalidation complete: ${totalRevalidated}/${totalRequested} findings \u2014 TP: ${totalTP}, FP: ${totalFP}, Fixed: ${totalFixed}, Uncertain: ${totalUncertain}, Dupe: ${totalDuplicate}${dupeRejectedSuffix}${unresolvedSuffix}`
    // 73567-73568: suffixes `, ${n} DUPE rejected` and `, ${n} UNRESOLVED` (not returned).
    let mut c = Cur(s);
    c.lit("Revalidation complete: ")?;
    let (revalidated, requested) = c.frac()?;
    c.lit(" findings \u{2014} TP: ")?;
    let true_positives = c.num()?;
    c.lit(", FP: ")?;
    let false_positives = c.num()?;
    c.lit(", Fixed: ")?;
    let fixed = c.num()?;
    c.lit(", Uncertain: ")?;
    let uncertain = c.num()?;
    c.lit(", Dupe: ")?;
    let duplicates = c.num()?;
    let tail = c.rest();
    if !(tail.is_empty() || tail.starts_with(", ")) {
        return None;
    }
    Some(Progress::RevalidateTotals {
        revalidated,
        requested,
        true_positives,
        false_positives,
        fixed,
        uncertain,
        duplicates,
    })
}

fn run_finished(s: &str) -> Option<Progress> {
    // 79218 and 79329: console.log(`${GREEN}Processing complete.${RESET} Run: ${BOLD}${result.runId}${RESET}`);
    // 79665: console.log(`${GREEN}Revalidation complete.${RESET} Run: ${BOLD}${result.runId}${RESET}`);
    // Direct and standard process print the same line; RunStarted tells them apart.
    let forms = [
        ("Processing complete. Run: ", RunCommand::Process),
        ("Revalidation complete. Run: ", RunCommand::Revalidate),
    ];
    forms.into_iter().find_map(|(prefix, command)| {
        let run_id = word(s.strip_prefix(prefix)?)?;
        Some(Progress::RunFinished { command, run_id })
    })
}

fn summary_count(s: &str) -> Option<Progress> {
    // 79219: console.log(`  Analyses: ${result.analysisCount}`);
    // 79220: console.log(`  Findings: ${result.findingCount}`);
    // 79222: console.log(`  ${RED}Errored batches: ${result.errorBatchCount}${RESET}`);
    let forms = [
        ("Analyses: ", SummaryLabel::Analyses),
        ("Findings: ", SummaryLabel::Findings),
        ("Errored batches: ", SummaryLabel::ErroredBatches),
    ];
    forms.into_iter().find_map(|(prefix, label)| {
        let mut c = Cur(s.strip_prefix(prefix)?);
        let value = c.num()?;
        c.end()?;
        Some(Progress::SummaryCount { label, value })
    })
}

fn nothing_to_do(s: &str) -> Option<Progress> {
    // 72790: message: "No files to process"
    // 72836: message: "Nothing to claim \u2014 another run owned every candidate file."
    // 72671: message: `Run ${runId} already completed`
    // 79302: console.log(`${YELLOW}No files matched ${resolved.sourceLabel} (after ignore filter).${RESET}`);
    let matched = s == "No files to process"
        || s == "Nothing to claim \u{2014} another run owned every candidate file."
        || s.strip_prefix("Run ")
            .and_then(|r| r.strip_suffix(" already completed"))
            .and_then(word)
            .is_some()
        || (s.starts_with("No files matched ") && s.ends_with(" (after ignore filter)."));
    matched.then(|| Progress::NothingToDo {
        reason: s.to_string(),
    })
}

fn direct_result(s: &str) -> Option<Progress> {
    // 79372: console.log(`${GREEN}No findings.${RESET}`);
    if s == "No findings." {
        return Some(Progress::DirectResult { new_findings: 0 });
    }
    // 79368: console.log(`${RED}${result.findingCount} new finding(s) \u2014 exiting 1${RESET}`);
    let mut c = Cur(s);
    let new_findings = c.num()?;
    c.lit(" new finding(s) \u{2014} exiting 1")?;
    c.end()?;
    Some(Progress::DirectResult { new_findings })
}

fn batches_errored(s: &str) -> Option<Progress> {
    // 79242 and 79349: `${RED}${result.errorBatchCount} batch(es) errored \u2014 exiting 1 (agent failure, not a clean review).${RESET}`
    let mut c = Cur(s);
    let count = c.num()?;
    c.lit(" batch(es) errored \u{2014} exiting 1")?;
    Some(Progress::BatchesErrored { count })
}

// Real lines no parser takes, on purpose (evidence of 2026-11-25): the
// run view knows them from its settings or shows nothing they name.
//   `  Agent: pi (anthropic/claude-haiku-5-5)`, `  Root: /tmp/...`,
//   `  Source: files-from:...`, `  Min severity: HIGH`,
//   `  Re-investigating files with < 1 analyses`: the settings of the run;
//   `Scanning 2 file(s)…`, `  1 candidate(s) across 2 file(s)`: the short
//   scan step of a direct check;
//   `  > Investigating 1 file(s) with Pi (...)`: names no file;
//   `Next:` and the command after it: advice for a terminal user.

fn direct_files(s: &str) -> Option<Progress> {
    // 79297: console.log(`  Files: ${resolved.filePaths.length}`);
    // Real: `  Files: 2`.
    let mut c = Cur(s.strip_prefix("Files: ")?);
    let files = c.num()?;
    c.end()?;
    Some(Progress::DirectFiles { files })
}

fn agent_turn(s: &str) -> Option<Progress> {
    // 70451 (pi): message: `Pi turn ${turnCount} (${label})`, printed by
    // 79112 (`  ${DIM}  ${ap.message}${RESET}`) in process.
    // Real: `    Pi turn 1 (investigate)`, `  Pi turn 1 (revalidate)`.
    let mut c = Cur(s.strip_prefix("Pi turn ")?);
    let turn = c.num()?;
    c.lit(" (")?;
    c.rest()
        .ends_with(')')
        .then_some(Progress::AgentTurn { turn })
}

fn tool_call(s: &str) -> Option<Progress> {
    // 79115 (process): console.log(`  ${CYAN}  tool:${RESET} ${ap.message}`);
    // 79598 (revalidate): console.log(`  ${CYAN}tool:${RESET} ${ap.message}`);
    // Real: `    tool: read: src/backup.ts`, `  tool: grep: .`.
    s.strip_prefix("tool: ")
        .filter(|m| !m.is_empty())
        .map(|_| Progress::ToolCall)
}

fn fatal(s: &str) -> Option<Progress> {
    // commander, e.g. 3232: const message = `error: unknown option '${flag}'${suggestion}`;
    let message = s.strip_prefix("error: ")?;
    (!message.is_empty()).then(|| Progress::Fatal {
        message: message.to_string(),
    })
}

#[cfg(test)]
mod tests;
