//! Running totals folded from [`RunEvent`]s.

use std::time::{Duration, Instant};

use super::event::{BatchCounts, ExitOutcome, Progress, RunEvent, SummaryLabel};

/// Totals for a live run view. Feed every event to [`RunStats::apply`].
#[derive(Debug, Clone, PartialEq)]
pub struct RunStats {
    started: Instant,
    finished: Option<Instant>,
    /// Batch count from the latest batch line (`Batch i/N`).
    pub batches_total: Option<u32>,
    /// Highest "done" count seen; batches finish out of order with concurrency.
    pub batches_done: u32,
    pub batches_failed: u32,
    /// Analyses (process) or persisted verdicts (revalidate) so far.
    pub analyses: u32,
    /// Findings newly added so far (process batch lines).
    pub findings: u32,
    /// Sum of the costs agents reported per batch. `None` until one reports.
    pub cost_usd: Option<f64>,
    pub retries: u32,
    pub rate_limit_notices: u32,
    pub errors: u32,
    pub run_id: Option<String>,
    pub output_lines: u64,
    pub exit: Option<ExitOutcome>,
}

impl RunStats {
    pub fn new(started: Instant) -> Self {
        RunStats {
            started,
            finished: None,
            batches_total: None,
            batches_done: 0,
            batches_failed: 0,
            analyses: 0,
            findings: 0,
            cost_usd: None,
            retries: 0,
            rate_limit_notices: 0,
            errors: 0,
            run_id: None,
            output_lines: 0,
            exit: None,
        }
    }

    /// Folds one event. `now` is when it arrived (used for the exit time).
    pub fn apply(&mut self, event: &RunEvent, now: Instant) {
        match event {
            RunEvent::Line(_) => self.output_lines += 1,
            RunEvent::Exit(outcome) => {
                self.exit = Some(*outcome);
                self.finished = Some(now);
            }
            RunEvent::Progress(p) => self.apply_progress(p),
            RunEvent::CopyEnded(_) => {}
        }
    }

    fn apply_progress(&mut self, p: &Progress) {
        match p {
            Progress::BatchStarted { total, .. } => self.batches_total = Some(*total),
            Progress::BatchFinished {
                total,
                counts,
                done,
                ..
            } => {
                self.batches_total = Some(*total);
                self.batches_done = self.batches_done.max(*done);
                match counts {
                    BatchCounts::Process { analyses, findings } => {
                        self.analyses = self.analyses.saturating_add(*analyses);
                        self.findings = self.findings.saturating_add(*findings);
                    }
                    BatchCounts::Revalidate { persisted, .. } => {
                        self.analyses = self.analyses.saturating_add(*persisted);
                    }
                }
            }
            Progress::BatchFailed { total, done, .. } => {
                self.batches_total = Some(*total);
                self.batches_failed = self.batches_failed.saturating_add(1);
                if let Some(done) = done {
                    self.batches_done = self.batches_done.max(*done);
                }
            }
            Progress::AgentFinished {
                cost_usd: Some(c), ..
            } => {
                self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + c);
            }
            Progress::AgentError { .. } | Progress::Fatal { .. } => {
                self.errors = self.errors.saturating_add(1);
            }
            Progress::Retry { rate_limit, .. } => {
                self.retries = self.retries.saturating_add(1);
                if *rate_limit {
                    self.rate_limit_notices = self.rate_limit_notices.saturating_add(1);
                }
            }
            Progress::ResumingRun { run_id } | Progress::RunFinished { run_id, .. } => {
                self.run_id = Some(run_id.clone());
            }
            // The final totals are authoritative over the per-batch sums.
            Progress::ProcessTotals {
                analyses, findings, ..
            } => {
                self.analyses = *analyses;
                self.findings = *findings;
            }
            Progress::SummaryCount { label, value } => match label {
                SummaryLabel::Analyses => self.analyses = *value,
                SummaryLabel::Findings => self.findings = *value,
                SummaryLabel::ErroredBatches => self.batches_failed = *value,
            },
            _ => {}
        }
    }

    /// Time since start, frozen at the exit event.
    pub fn elapsed(&self, now: Instant) -> Duration {
        self.finished
            .unwrap_or(now)
            .saturating_duration_since(self.started)
    }

    /// Kept with `eta` for a later progress estimate; the run view shows no
    /// rate or ETA today (DESIGN.md §8.7).
    /// Finished batches (done count) per minute; `None` before the first
    /// finished batch or when no time has passed.
    pub fn batches_per_minute(&self, now: Instant) -> Option<f64> {
        let minutes = self.elapsed(now).as_secs_f64() / 60.0;
        (self.batches_done > 0 && minutes > 0.0).then(|| f64::from(self.batches_done) / minutes)
    }

    /// Estimated time left from the batch rate; `None` when unknown.
    pub fn eta(&self, now: Instant) -> Option<Duration> {
        let rate = self.batches_per_minute(now)?;
        let left = self.batches_total?.saturating_sub(self.batches_done);
        Duration::try_from_secs_f64(f64::from(left) / rate * 60.0).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::event::OutputLine;

    fn finished(index: u32, total: u32, analyses: u32, findings: u32, done: u32) -> RunEvent {
        RunEvent::Progress(Progress::BatchFinished {
            index,
            total,
            counts: BatchCounts::Process { analyses, findings },
            in_flight: 0,
            done,
        })
    }

    fn agent_cost(c: Option<f64>) -> RunEvent {
        RunEvent::Progress(Progress::AgentFinished {
            seconds: 1.0,
            cost_usd: c,
            tokens: None,
            verdicts: None,
            refusal: false,
        })
    }

    // Requirement: batch, finding and cost totals accumulate; out-of-order
    // batch completion keeps the highest done count.
    #[test]
    fn folds_batches_findings_and_cost() {
        let t0 = Instant::now();
        let mut s = RunStats::new(t0);
        s.apply(&finished(2, 4, 5, 1, 1), t0);
        s.apply(&agent_cost(Some(0.25)), t0);
        s.apply(&agent_cost(None), t0);
        s.apply(&finished(1, 4, 5, 2, 2), t0);
        s.apply(&agent_cost(Some(0.5)), t0);
        // Defensive: a lower done count never moves progress back.
        s.apply(&finished(3, 4, 4, 0, 1), t0);
        assert_eq!(s.batches_total, Some(4));
        assert_eq!(s.batches_done, 2);
        assert_eq!(s.analyses, 14);
        assert_eq!(s.findings, 3);
        assert_eq!(s.cost_usd, Some(0.75));
    }

    // Requirement: no cost is reported as unknown, not as zero.
    #[test]
    fn cost_unknown_until_reported() {
        let t0 = Instant::now();
        let mut s = RunStats::new(t0);
        s.apply(&agent_cost(None), t0);
        assert_eq!(s.cost_usd, None);
    }

    // Requirement: elapsed time freezes at exit; throughput and ETA use it.
    #[test]
    fn elapsed_freezes_at_exit_and_gives_rate() {
        let t0 = Instant::now();
        let mut s = RunStats::new(t0);
        s.apply(&finished(1, 4, 5, 0, 2), t0);
        let t1 = t0 + Duration::from_secs(60);
        assert_eq!(s.batches_per_minute(t1), Some(2.0));
        assert_eq!(s.eta(t1), Some(Duration::from_secs(60)));
        s.apply(
            &RunEvent::Exit(ExitOutcome {
                code: Some(0),
                signal: None,
            }),
            t1,
        );
        assert_eq!(
            s.elapsed(t1 + Duration::from_secs(600)),
            Duration::from_secs(60)
        );
    }

    // Requirement: the summary counts and run id replace the running sums.
    #[test]
    fn summary_overrides_running_sums() {
        let t0 = Instant::now();
        let mut s = RunStats::new(t0);
        s.apply(&finished(1, 1, 5, 1, 1), t0);
        s.apply(
            &RunEvent::Line(OutputLine {
                raw: "x".into(),
                text: "x".into(),
            }),
            t0,
        );
        for p in [
            Progress::RunFinished {
                command: crate::run::event::RunCommand::Process,
                run_id: "r1".into(),
            },
            Progress::SummaryCount {
                label: SummaryLabel::Analyses,
                value: 7,
            },
            Progress::SummaryCount {
                label: SummaryLabel::Findings,
                value: 3,
            },
        ] {
            s.apply(&RunEvent::Progress(p), t0);
        }
        assert_eq!((s.analyses, s.findings), (7, 3));
        assert_eq!(s.run_id.as_deref(), Some("r1"));
        assert_eq!(s.output_lines, 1);
    }
}
