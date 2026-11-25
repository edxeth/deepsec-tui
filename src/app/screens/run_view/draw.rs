//! Drawing of the live run view: the summary box, the log and the stop
//! dialog (DESIGN.md §8.7). The summary keeps its rows at every size; the
//! log takes the rest of the body and scrolls.

use std::collections::VecDeque;
use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::model::{Cost, End, Gutter, Log, LogLine, QUIET_AFTER, fmt_time};
use super::{Phase, RunViewScreen};
use crate::app::ctx::Ctx;
use crate::deepsec::CommandId;
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, width, wrap};
use crate::ui::theme::Theme;
use crate::ui::widgets::{button, dialog, draw_lines, pane, pane_status};
use crate::workspace::Severity;

/// Label column of the summary.
const LABEL: usize = 10;

/// The rows of the log that fit, from an anchor row or from the end.
pub(super) struct Window {
    /// First line drawn, and how many of its rows are cut off above.
    pub top: u64,
    pub top_skip: usize,
    /// (line seq, first row of its line, text)
    pub rows: Vec<(u64, bool, String)>,
    /// Lines with rows below the last row drawn (a line cut at the bottom
    /// counts).
    pub newer: u64,
}

/// A log line wrapped to the text width; continuation rows keep the
/// line's own indent (DESIGN.md §6: log lines wrap, never cut).
fn line_rows(line: &LogLine, cells: usize) -> Vec<String> {
    let s = line.text.as_str();
    let body = s.trim_start_matches(' ');
    if body.is_empty() {
        return vec![String::new()];
    }
    let indent = (s.len() - body.len()).min(cells / 2);
    let pad = " ".repeat(indent);
    wrap(body, cells.saturating_sub(indent).max(1), 0)
        .into_iter()
        .map(|r| format!("{pad}{r}"))
        .collect()
}

/// How many rows line seq takes at this width (0 when it is not in the log).
pub(super) fn row_count(log: &Log, seq: u64, cells: usize) -> usize {
    log.get(seq).map_or(0, |l| line_rows(l, cells).len())
}

/// The rows from anchor (line seq, rows of it to skip) down, or the last
/// rows when anchor is None. When the end of the log comes before the
/// window is full, the window ends there and fills from above.
pub(super) fn window(
    log: &Log,
    anchor: Option<(u64, usize)>,
    height: usize,
    cells: usize,
) -> Window {
    let (first, end) = (log.first_seq(), log.end_seq());
    // (line seq, row index in its line, text)
    let mut rows: VecDeque<(u64, usize, String)> = VecDeque::new();
    let lines = |seq: u64| {
        log.get(seq)
            .map(|l| line_rows(l, cells))
            .unwrap_or_default()
    };
    let push_front_line = |rows: &mut VecDeque<_>, seq: u64| {
        for (i, r) in lines(seq).into_iter().enumerate().rev() {
            rows.push_front((seq, i, r));
        }
    };
    let mut newer = 0;
    match anchor {
        None => {
            let mut seq = end;
            while seq > first && rows.len() < height {
                seq -= 1;
                push_front_line(&mut rows, seq);
            }
        }
        Some((a, skip)) => {
            let a = a.clamp(first, end.saturating_sub(1).max(first));
            let anchor_rows = lines(a);
            let skip = skip.min(anchor_rows.len().saturating_sub(1));
            let mut above: Vec<(u64, usize, String)> = Vec::new();
            for (i, r) in anchor_rows.into_iter().enumerate() {
                if i < skip {
                    above.push((a, i, r));
                } else {
                    rows.push_back((a, i, r));
                }
            }
            let mut seq = a + 1;
            while seq < end && rows.len() < height {
                for (i, r) in lines(seq).into_iter().enumerate() {
                    rows.push_back((seq, i, r));
                }
                seq += 1;
            }
            if rows.len() >= height {
                // Cut at the bottom: the last line drawn continues below.
                let cut = rows.len() > height;
                rows.truncate(height);
                newer = end - seq + u64::from(cut);
            } else {
                // The end is on screen: fill the rest from above.
                for row in above.into_iter().rev() {
                    rows.push_front(row);
                }
                let mut back = a;
                while rows.len() < height && back > first {
                    back -= 1;
                    push_front_line(&mut rows, back);
                }
            }
        }
    }
    while rows.len() > height {
        rows.pop_front();
    }
    let (top, top_skip) = rows.front().map_or((first, 0), |(seq, i, _)| (*seq, *i));
    Window {
        top,
        top_skip,
        rows: rows
            .into_iter()
            .map(|(seq, i, text)| (seq, i == 0, text))
            .collect(),
        newer,
    }
}

/// Marker and word of the box title right, and the status sentence.
fn status(s: &RunViewScreen, theme: &Theme) -> (Span<'static>, String, String) {
    let g = theme.g;
    let sc = s.sentences();
    let m = |glyph: &str, style| Span::styled(glyph.to_string(), style);
    match s.phase() {
        Phase::Running => {
            let quiet = Instant::now().saturating_duration_since(s.last_output);
            let quiet = (quiet >= QUIET_AFTER).then_some(quiet);
            (
                m(g.running, theme.text()),
                "running".into(),
                sc.running(quiet),
            )
        }
        Phase::Stopping => (
            m(g.stopped, theme.text()),
            format!("stopping{}", g.ellipsis),
            sc.stopping(s.kill_after),
        ),
        Phase::Ended(end) => {
            let (glyph, style, word) = match &end {
                End::Done | End::Nothing(_) => (g.ok, theme.ok(), "done".to_string()),
                End::Findings(n) => (
                    g.warn,
                    theme.warn(),
                    format!("done, {n} new finding{}", if *n == 1 { "" } else { "s" }),
                ),
                End::Stopped => (g.stopped, theme.text(), "stopped".into()),
                End::Credits(_) => (g.warn, theme.warn(), "out of credits".into()),
                End::NeedsInput => (g.warn, theme.warn(), "needs input".into()),
                End::Limit => (g.warn, theme.warn(), "limit reached".into()),
                End::Failed { .. } | End::Signal(_) => (g.err, theme.err(), "failed".into()),
            };
            (m(glyph, style), word, sc.ended(&end))
        }
    }
}

fn label(text: &str) -> Span<'static> {
    Span::raw(format!("{text:<LABEL$}"))
}

fn cost_text(s: &RunViewScreen, running: bool) -> String {
    match s.facts.cost() {
        Cost::Unknown if running => "not known yet".into(),
        Cost::Unknown => "unknown".into(),
        // A recorded zero: the model reported no price (ui::money).
        Cost::Known { usd: 0.0, .. } => crate::ui::money::NONE_REPORTED.into(),
        Cost::Known { usd, partial } => {
            let mut t = crate::ui::money::usd(Some(usd));
            if partial {
                t.push_str(" + unknown");
            }
            if running {
                t.push_str(" so far");
            } else if let (Phase::Ended(End::Stopped), Some(lost)) =
                (s.phase(), s.sentences().lost_cost())
            {
                // Stop run of 2026-11-25: the kept batches' cost only.
                t.push_str(&format!(" recorded; {lost}"));
            }
            t
        }
    }
}

fn model_text(s: &RunViewScreen, theme: &Theme, cells: usize) -> Option<String> {
    if !s.draft.uses_model() {
        return None;
    }
    let level = format!(" {} {}", theme.g.dot, s.level);
    let model = s.model.as_deref().unwrap_or("Pi default");
    let room = cells.checked_sub(width(&level))?;
    if room < 8 {
        return None;
    }
    Some(format!("{}{level}", fit(model, room, Fit::Mid, theme)))
}

fn summary_rows(s: &RunViewScreen, theme: &Theme, wide: bool, cells: usize) -> Vec<Line<'static>> {
    let (marker, _, sentence) = status(s, theme);
    // The child still runs while it stops: its cost is still 'so far'.
    let running = !matches!(s.phase(), Phase::Ended(_));
    let mut rows = Vec::new();

    // 1. Status sentence, marker first, BOLD; at most two rows, the second
    // starting under the marker as in the prototype (15 to 21). A longer
    // sentence ends with the ellipsis; its outside text (a reason, a
    // provider) is whole in the log.
    let lead = format!("{} ", marker.content);
    let cells = cells.max(1);
    let mut wrapped = wrap(&format!("{lead}{sentence}"), cells, 0);
    if wrapped.len() > 2 {
        let rest = wrapped[1..].join(" ");
        wrapped.truncate(1);
        wrapped.push(fit(&format!("{rest} "), cells, Fit::End, theme));
    }
    for (i, w) in wrapped.into_iter().enumerate() {
        match w.strip_prefix(lead.as_str()) {
            Some(text) if i == 0 => rows.push(Line::from(vec![
                marker.clone(),
                Span::raw(" "),
                Span::styled(text.to_string(), theme.strong()),
            ])),
            _ => rows.push(Line::styled(w, theme.strong())),
        }
    }

    let time = fmt_time(s.facts.stats.elapsed(Instant::now()));
    if s.batched() {
        rows.extend(batches_rows(s, theme, wide, running, cells));
        if s.command == CommandId::Revalidate {
            rows.push(checked_row(s, theme, cells));
        } else {
            rows.extend(findings_rows(s, theme, wide, cells));
        }
        let cost = cost_text(s, running);
        let mut line = format!("{cost}   Time {time}");
        if LABEL + width(&line) > cells {
            // The longer cost words of a stop (a lost batch's cost is not
            // included) take the row; Time gets its own.
            rows.push(Line::from(vec![
                label("Cost"),
                Span::raw(fit(&cost, cells.saturating_sub(LABEL), Fit::End, theme)),
            ]));
            rows.push(Line::from(vec![label("Time"), Span::raw(time)]));
            if let Some(m) = model_text(s, theme, cells.saturating_sub(LABEL)) {
                rows.push(Line::from(vec![label("Model"), Span::raw(m)]));
            }
        } else if wide
            && let Some(m) = model_text(s, theme, cells.saturating_sub(LABEL + width(&line) + 9))
        {
            line.push_str(&format!("   Model {m}"));
            rows.push(Line::from(vec![label("Cost"), Span::raw(line)]));
        } else {
            rows.push(Line::from(vec![label("Cost"), Span::raw(line)]));
            if let Some(m) = model_text(s, theme, cells.saturating_sub(LABEL)) {
                rows.push(Line::from(vec![label("Model"), Span::raw(m)]));
            }
        }
    } else {
        // DESIGN.md §8.11 "Commands with no batches": Time, and Cost for a
        // command that can cost.
        let row = if s.costs_money() {
            Line::from(vec![
                label("Cost"),
                Span::raw(format!("{}   Time {time}", cost_text(s, running))),
            ])
        } else {
            Line::from(vec![label("Time"), Span::raw(time)])
        };
        let used = row.width();
        match model_text(s, theme, cells.saturating_sub(used + 9)) {
            Some(m) if wide => {
                let mut row = row;
                row.push_span(Span::raw(format!("   Model {m}")));
                rows.push(row);
            }
            _ => {
                rows.push(row);
                if let Some(m) = model_text(s, theme, cells.saturating_sub(LABEL)) {
                    rows.push(Line::from(vec![label("Model"), Span::raw(m)]));
                }
            }
        }
    }
    rows
}

/// The Batches row: bar and counts. When the counts do not fit beside the
/// bar, the running count goes first (the failed count is never dropped,
/// DESIGN.md §8.7), then the counts move to a row of their own.
fn batches_rows(
    s: &RunViewScreen,
    theme: &Theme,
    wide: bool,
    running: bool,
    cells: usize,
) -> Vec<Line<'static>> {
    let g = theme.g;
    let st = &s.facts.stats;
    let Some(total) = st.batches_total else {
        let t = match (running, s.facts.direct_files) {
            (true, Some(n)) => format!(
                "{n} file{} to check, waiting for the first batch{}",
                if n == 1 { "" } else { "s" },
                g.ellipsis
            ),
            (true, None) => format!("waiting for the first batch{}", g.ellipsis),
            (false, _) => "no batch ran".to_string(),
        };
        return vec![Line::from(vec![label("Batches"), Span::raw(t)])];
    };
    let bar_w: u32 = if wide { 40 } else { 20 };
    let done = st.batches_done.min(total);
    let filled = (done * bar_w + total / 2)
        .checked_div(total)
        .unwrap_or(bar_w);
    let counts = |with_running: bool| batch_counts(s, theme, total, with_running && running);
    let room = cells.saturating_sub(LABEL + bar_w as usize + 2);
    let bar = |text: String| {
        Line::from(vec![
            label("Batches"),
            Span::styled(g.fill.repeat(filled as usize), theme.fill()),
            Span::styled(g.empty.repeat((bar_w - filled) as usize), theme.dim()),
            Span::raw(text),
        ])
    };
    let full = counts(true);
    if width(&full) <= room {
        return vec![bar(format!("  {full}"))];
    }
    let short = counts(false);
    if width(&short) <= room {
        return vec![bar(format!("  {short}"))];
    }
    vec![
        bar(String::new()),
        Line::from(vec![label(""), Span::raw(full)]),
    ]
}

/// `2 of 5 done · 1 running, agent turn 3, 4 tool calls · 1 failed`; the
/// running part only with `with_running`.
fn batch_counts(s: &RunViewScreen, theme: &Theme, total: u32, with_running: bool) -> String {
    let g = theme.g;
    let st = &s.facts.stats;
    let done = st.batches_done.min(total);
    let failed = st.batches_failed.max(s.facts.batches_errored.unwrap_or(0));
    let mut text = format!("{done} of {total} done");
    if with_running && let Some(n) = s.facts.in_flight.filter(|n| *n > 0) {
        text.push_str(&format!(" {} {n} running", g.dot));
        // Life in a long batch: the agent's turn and tool calls.
        if let Some((turn, tools)) = s.facts.agent {
            let calls = if tools == 1 { "call" } else { "calls" };
            if turn > 0 {
                text.push_str(&format!(", agent turn {turn}, {tools} tool {calls}"));
            } else {
                text.push_str(&format!(", {tools} tool {calls}"));
            }
        }
    }
    if failed > 0 {
        text.push_str(&format!(" {} {failed} failed", g.dot));
    }
    text
}

const SEVERITIES: [Severity; 6] = [
    Severity::Critical,
    Severity::High,
    Severity::Medium,
    Severity::HighBug,
    Severity::Bug,
    Severity::Low,
];

/// The Findings row; with counts too wide for one row (four-digit counts
/// at 80 columns) the six counts take two rows of three, never cut.
fn findings_rows(s: &RunViewScreen, theme: &Theme, wide: bool, cells: usize) -> Vec<Line<'static>> {
    let one = findings_row(s, theme, wide, cells, None);
    if one.width() <= cells {
        return vec![one];
    }
    vec![
        findings_row(s, theme, wide, cells, Some(0..3)),
        findings_row(s, theme, wide, cells, Some(3..6)),
    ]
}

fn findings_row(
    s: &RunViewScreen,
    theme: &Theme,
    wide: bool,
    cells: usize,
    only: Option<std::ops::Range<usize>>,
) -> Line<'static> {
    let first = only.as_ref().is_none_or(|r| r.start == 0);
    let mut spans = vec![label(if first { "Findings" } else { "" })];
    let by = s.facts.by_severity();
    let output_n = s.facts.new_findings();
    let words = if by.is_none() && output_n > 0 {
        // The run records were not read yet; the output gives the total only.
        Some(format!(
            "{output_n} new; severities are read from the run records"
        ))
    } else {
        // A batch line counted findings the records do not hold yet (stop
        // run of 2026-11-25: 0 by severity beside that batch's cost).
        s.facts
            .findings_updating()
            .map(|n| format!("{n} new; severities are still being read from the run records"))
    };
    if let Some(words) = words {
        spans.push(Span::raw(fit(
            &words,
            cells.saturating_sub(LABEL),
            Fit::End,
            theme,
        )));
        return Line::from(spans);
    }
    let by = by.unwrap_or_default();
    let sep = if wide { "    " } else { "  " };
    let range = only.clone().unwrap_or(0..SEVERITIES.len());
    for (i, sev) in SEVERITIES.iter().enumerate() {
        if !range.contains(&i) {
            continue;
        }
        let look = theme.severity(sev);
        let n = by.get(&sev.rank()).map_or(0, |(_, n)| *n);
        if i > range.start {
            spans.push(Span::raw(sep));
        }
        let word_style = if n == 0 {
            theme.dim()
        } else if *sev == Severity::Critical {
            theme.strong()
        } else {
            theme.text()
        };
        let marker_style = if n == 0 { theme.dim() } else { look.style };
        spans.push(Span::styled(look.marker.to_string(), marker_style));
        spans.push(Span::styled(format!(" {} {n}", look.word), word_style));
    }
    let other: u32 = by
        .iter()
        .filter(|(rank, _)| **rank > Severity::Low.rank())
        .map(|(_, (_, n))| *n)
        .sum();
    let extra = format!("{sep}? {other} other");
    let last = range.end == SEVERITIES.len();
    if last && other > 0 && Line::from(spans.clone()).width() + width(&extra) <= cells {
        spans.push(Span::raw(extra));
    }
    Line::from(spans)
}

fn checked_row(s: &RunViewScreen, theme: &Theme, cells: usize) -> Line<'static> {
    let text = match s.facts.revalidate {
        // Whole parts, dropped from the end when the row is too narrow
        // (DESIGN.md §6: fit() never cuts a line built from several values).
        Some([done, req, tp, fp, fixed, unc, dup]) => whole_parts(
            &[
                format!("{done} of {req} findings"),
                format!("{tp} true positive"),
                format!("{fp} false positive"),
                format!("{fixed} fixed"),
                format!("{unc} uncertain"),
                format!("{dup} duplicate"),
            ],
            &format!(" {} ", theme.g.dot),
            cells.saturating_sub(LABEL),
            theme,
        ),
        None => {
            let n = s
                .facts
                .disk
                .as_ref()
                .map_or(0, |d| d.verdicts)
                .max(s.facts.stats.analyses);
            format!("{n} findings checked so far")
        }
    };
    Line::from(vec![
        label("Checked"),
        Span::raw(fit(&text, cells.saturating_sub(LABEL), Fit::End, theme)),
    ])
}

/// parts joined with sep, as many whole parts as fit in cells; the first
/// part alone is fitted with the ellipsis when even it does not fit.
fn whole_parts(parts: &[String], sep: &str, cells: usize, theme: &Theme) -> String {
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        let next = if i == 0 {
            p.clone()
        } else {
            format!("{out}{sep}{p}")
        };
        if width(&next) > cells {
            if i == 0 {
                return fit(p, cells, Fit::End, theme);
            }
            break;
        }
        out = next;
    }
    out
}

fn gutter(theme: &Theme, g: Gutter) -> Span<'static> {
    let gl = theme.g;
    match g {
        Gutter::None => Span::raw(" "),
        Gutter::Cmd => Span::raw("$"),
        Gutter::Ok => Span::styled(gl.ok.to_string(), theme.ok()),
        Gutter::Err => Span::styled(gl.err.to_string(), theme.err()),
        Gutter::Warn => Span::styled(gl.warn.to_string(), theme.warn()),
    }
}

fn draw_log(s: &mut RunViewScreen, f: &mut Frame, area: Rect, theme: &Theme) {
    if area.height < 2 || area.width < 6 {
        return;
    }
    let inner_h = usize::from(area.height - 2);
    let inner_w = usize::from(area.width - 4);
    let text_w = inner_w.saturating_sub(2).max(1);
    if let Some((a, _)) = s.view.anchor
        && a < s.log.first_seq()
    {
        // The anchored line left the ring.
        s.view.anchor = Some((s.log.first_seq(), 0));
    }
    let win = window(&s.log, s.view.anchor, inner_h, text_w);
    s.view.height = inner_h;
    s.view.width = text_w;
    let right = if s.view.anchor.is_none() {
        "following newest".to_string()
    } else {
        format!("paused {} G jumps to newest", theme.g.dot)
    };
    let mut block = pane(theme, "Log", Some(clean_line(&right, theme.ascii)), true);
    if s.view.anchor.is_some() && win.newer > 0 {
        block = block.title_bottom(
            Line::styled(
                format!(" {} {} newer ", theme.g.down, win.newer),
                theme.strong(),
            )
            .right_aligned(),
        );
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let lines: Vec<Line<'static>> = win
        .rows
        .into_iter()
        .map(|(seq, first, text)| {
            let line = s.log.get(seq);
            let g = match (first, line) {
                (true, Some(l)) => gutter(theme, l.gutter),
                _ => Span::raw(" "),
            };
            let style = if line.is_some_and(|l| l.dim) {
                theme.dim()
            } else {
                theme.text()
            };
            Line::from(vec![g, Span::raw(" "), Span::styled(text, style)])
        })
        .collect();
    draw_lines(f, inner, lines);
}

/// The stop dialog's sentences (DESIGN.md §5 "Stopping a run"): deepsec
/// is ended when the user confirms, what that loses then and what is true
/// about its cost, what is kept, and the way to let the run finish
/// instead. The dialog does not pause the run (stop run of 2026-11-25: the
/// batch running when it opened finished before the confirm and was kept).
fn dialog_texts(s: &RunViewScreen) -> Vec<String> {
    if s.batched() {
        let mut t = vec![
            "deepsec cannot stop between batches, so it is ended when you confirm. A batch still running then is lost; a batch that finishes before that is kept.".to_string(),
            "deepsec records no cost for a lost batch; the provider may still charge for the part it did.".to_string(),
        ];
        let kept = s.again().kept();
        if !kept.is_empty() {
            t.push(kept);
        }
        t.push("To keep a running batch, choose Keep running.".to_string());
        t
    } else if s.costs_money() {
        vec![
            "deepsec is ended when you confirm: the work in progress is lost, and the provider may still charge for the part it did.".to_string(),
            "To keep it, choose Keep running.".to_string(),
        ]
    } else {
        vec!["deepsec is ended when you confirm.".to_string()]
    }
}

/// The dialog's live batch line: the run goes on while it is open.
fn dialog_batches(s: &RunViewScreen, theme: &Theme) -> Option<String> {
    if !s.batched() {
        return None;
    }
    Some(match s.facts.stats.batches_total {
        Some(total) => format!("Now: {}", batch_counts(s, theme, total, true)),
        None => format!("Now: waiting for the first batch{}", theme.g.ellipsis),
    })
}

fn draw_dialog(s: &RunViewScreen, f: &mut Frame, area: Rect, theme: &Theme) {
    let Some(d) = s.dialog else { return };
    let w = 64.min(area.width.saturating_sub(4));
    let cells = usize::from(w.saturating_sub(4)).max(1);
    let texts = dialog_texts(s);
    let mut lines = vec![Line::default()];
    for t in texts {
        lines.extend(wrap(&t, cells, 0).into_iter().map(Line::raw));
    }
    if let Some(now) = dialog_batches(s, theme) {
        lines.push(Line::default());
        let now = clean_line(&now, theme.ascii);
        lines.extend(wrap(&now, cells, 0).into_iter().map(Line::raw));
    }
    lines.push(Line::default());
    let stop = if d.quit {
        "Stop run and quit"
    } else {
        "Stop run"
    };
    lines.push(Line::from(vec![
        button(theme, "Keep running", d.focus == 0, true),
        Span::raw("   "),
        button(theme, stop, d.focus == 1, true),
    ]));
    let inner = dialog(f, area, theme, "Stop this run?", lines.len() as u16, true);
    draw_lines(f, inner, lines);
}

pub(super) fn draw(s: &mut RunViewScreen, f: &mut Frame, area: Rect, ctx: &Ctx) {
    let theme = ctx.theme;
    let wide = ctx.wide();
    let inner_w = usize::from(area.width.saturating_sub(4));
    let rows = summary_rows(s, &theme, wide, inner_w);
    let (marker, word, _) = status(s, &theme);
    let cmd = s.command.name();
    let title = match &s.project {
        Some(p) => {
            let p = clean_line(p, theme.ascii);
            format!("{cmd} {} {}", theme.g.dot, fit(&p, 24, Fit::Mid, &theme))
        }
        None => cmd.to_string(),
    };
    let block = pane_status(
        &theme,
        clean_line(&title, theme.ascii),
        marker,
        clean_line(&word, theme.ascii),
        false,
    );
    let h = (rows.len() as u16 + 2).min(area.height);
    let top = Rect { height: h, ..area };
    let inner = block.inner(top);
    f.render_widget(block, top);
    draw_lines(f, inner, rows);
    let rest = Rect {
        y: area.y + h,
        height: area.height - h,
        ..area
    };
    draw_log(s, f, rest, &theme);
    draw_dialog(s, f, area, &theme);
}
