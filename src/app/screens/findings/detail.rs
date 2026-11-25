//! The detail of one finding: the pane at 120+ columns and its own screen
//! below (DESIGN.md §8.8 'Detail').

use std::sync::Arc;

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::ctx::Ctx;
use crate::app::keys::{KeyId, Nav, nav};
use crate::app::screen::{Action, Screen};
use crate::ui::clean::{CleanText, clean, clean_line};
use crate::ui::text::{width, wrap};
use crate::ui::theme::Theme;
use crate::ui::widgets::{draw_lines, pane, pane_marks};
use crate::workspace::{Confidence, Owners};

use super::data::{Data, Item};

/// Label column of the detail (DESIGN.md §8.8).
const LABEL: usize = 11;

pub use crate::ui::text::wrap_path;

/// 'lines 41–58', 'line 7', or nothing.
pub fn lines_text(numbers: &[u64], ascii: bool) -> Option<String> {
    let lo = numbers.iter().min()?;
    let hi = numbers.iter().max()?;
    Some(if lo == hi {
        format!("line {lo}")
    } else {
        format!("lines {lo}{}{hi}", if ascii { "-" } else { "\u{2013}" })
    })
}

/// The people named as owners: names only, never e-mail addresses.
/// Returns the names (the first recent committer marked) and how many
/// people have no name.
fn people(o: &Owners, ascii: bool) -> (Vec<String>, usize) {
    let mut names: Vec<String> = Vec::new();
    let mut nameless = 0;
    let all = o
        .recent_committers
        .iter()
        .enumerate()
        .map(|(i, p)| (p, i == 0))
        .chain(o.contributors.iter().map(|p| (p, false)));
    for (p, last) in all {
        match p.name.as_deref().map(|n| clean_line(n, ascii)) {
            Some(n) if !n.trim().is_empty() => {
                let n = n.to_string();
                if names
                    .iter()
                    .any(|x| x == &n || x.starts_with(&format!("{n} (")))
                {
                    continue;
                }
                names.push(if last {
                    format!("{n} (last committer)")
                } else {
                    n
                });
            }
            _ => nameless += 1,
        }
    }
    (names, nameless)
}

/// How many people a finding's owners name (0 means the owners key does
/// nothing).
pub fn people_count(o: &Owners) -> usize {
    o.recent_committers.len() + o.contributors.len()
}

pub fn owners_text(o: &Owners, shown: bool, ascii: bool) -> String {
    let dot = if ascii { " - " } else { " \u{b7} " };
    let mut parts: Vec<String> = o
        .teams
        .iter()
        .map(|t| clean_line(t, ascii).to_string())
        .collect();
    let (names, nameless) = people(o, ascii);
    let count = names.len() + nameless;
    if count > 0 {
        if shown {
            parts.extend(names);
            if nameless > 0 {
                parts.push(format!("{nameless} without a name"));
            }
        } else {
            let noun = if count == 1 { "person" } else { "people" };
            parts.push(format!("{count} {noun} hidden, o shows names"));
        }
    }
    if parts.is_empty() {
        "none recorded".into()
    } else {
        parts.join(dot)
    }
}

/// The detail lines of one finding at a width of cells.
pub fn detail_lines(
    item: &Item,
    t: &Theme,
    cells: usize,
    owners_shown: bool,
) -> Vec<Line<'static>> {
    let a = t.ascii;
    let f = &item.finding;
    let value_w = cells.saturating_sub(LABEL).max(1);
    let mut out: Vec<Line<'static>> = wrap(&item.title, cells, 0)
        .into_iter()
        .map(|l| Line::styled(l, t.strong()))
        .collect();
    out.push(Line::default());
    let field = |out: &mut Vec<Line<'static>>,
                 label: &str,
                 lead: Option<Span<'static>>,
                 rows: Vec<String>| {
        for (i, row) in rows.into_iter().enumerate() {
            let mut spans = vec![Span::raw(if i == 0 {
                format!("{label:<LABEL$}")
            } else {
                " ".repeat(LABEL)
            })];
            if i == 0
                && let Some(lead) = &lead
            {
                spans.push(lead.clone());
            }
            spans.push(Span::raw(row));
            out.push(Line::from(spans));
        }
    };
    // Severity: marker + name; an unknown value shows as its text with '?'.
    let sev = t.severity(&f.severity);
    let sev_name = clean_line(&sev.name, a).to_string();
    field(
        &mut out,
        "Severity",
        Some(Span::styled(format!("{} ", sev.marker), sev.style)),
        wrap(&sev_name, value_w.saturating_sub(2), 0),
    );
    let chk = t.verdict(f.verdict());
    let chk_word = clean_line(&chk.word, a).to_string();
    let mut rows = wrap(&chk_word, value_w.saturating_sub(2), 0);
    if let Some(r) = &f.revalidation {
        if let Some(d) = &r.duplicate_of {
            rows.extend(wrap(
                &format!("duplicate of {}", clean_line(d, a)),
                value_w,
                0,
            ));
        }
        let reasoning = clean(&r.reasoning, a);
        if !reasoning.trim().is_empty() {
            rows.extend(wrap(reasoning.trim(), value_w, 0));
        }
    }
    let first = rows.remove(0);
    field(
        &mut out,
        "Check",
        Some(Span::styled(format!("{} ", chk.marker), chk.style)),
        vec![first],
    );
    field(&mut out, "", None, rows);
    let mut file = wrap_path(&item.path, value_w);
    if let Some(lines) = lines_text(&f.line_numbers, a) {
        let last = file.last_mut().expect("wrap_path returns a line");
        if width(last) + 2 + width(&lines) <= value_w {
            last.push_str(&format!("  {lines}"));
        } else {
            file.extend(wrap(&lines, value_w, 0));
        }
    }
    field(&mut out, "File", None, file);
    let slug = if item.slug.is_empty() {
        "unknown type".to_string()
    } else {
        item.slug.to_string()
    };
    let ty = match &f.confidence {
        Some(Confidence::Other(c)) => format!("{slug}, confidence {}", clean_line(c, a)),
        Some(c) => format!("{slug}, confidence {}", c.as_str()),
        None => slug,
    };
    field(&mut out, "Type", None, wrap(&ty, value_w, 0));
    field(
        &mut out,
        "Owners",
        None,
        wrap(&owners_text(&f.owners, owners_shown, a), value_w, 0),
    );
    let run = |id: Option<&String>| id.map(|r| format!("run {}", clean_line(r, a)));
    field(
        &mut out,
        "Found in",
        None,
        wrap_path(
            &run(f.produced_by_run_id.as_ref()).unwrap_or_else(|| "unknown".into()),
            value_w,
        ),
    );
    let checked = f
        .revalidation
        .as_ref()
        .and_then(|r| run(r.run_id.as_ref()))
        .unwrap_or_else(|| {
            if f.revalidation.is_some() {
                "a check with no run id".into()
            } else {
                "not checked yet".into()
            }
        });
    field(&mut out, "Checked in", None, wrap_path(&checked, value_w));
    for (head, body) in [
        ("What is wrong", &f.description),
        ("How to fix it", &f.recommendation),
    ] {
        out.push(Line::default());
        out.push(Line::styled(head, t.head()));
        let text = clean(body, a);
        let text = if text.trim().is_empty() {
            "(empty in the record)".to_string()
        } else {
            text.to_string()
        };
        out.extend(wrap(&text, cells, 0).into_iter().map(Line::raw));
    }
    out
}

/// Scroll a text of len lines in a window of h rows.
pub fn scroll(off: usize, len: usize, h: usize, n: Nav) -> usize {
    let max = len.saturating_sub(h);
    let page = h.max(1);
    match n {
        Nav::Up => off.saturating_sub(1),
        Nav::Down => (off + 1).min(max),
        Nav::PageUp => off.saturating_sub(page),
        Nav::PageDown => (off + page).min(max),
        Nav::First => 0,
        Nav::Last => max,
    }
}

/// Draw lines in a box, scrolled, with the more marks on the border.
pub fn draw_scrolled(
    f: &mut Frame,
    area: Rect,
    t: &Theme,
    title: &CleanText,
    focused: bool,
    lines: Vec<Line<'static>>,
    off: &mut usize,
) -> usize {
    let block = pane(t, title, None, focused);
    let inner = block.inner(area);
    let h = inner.height as usize;
    *off = (*off).min(lines.len().saturating_sub(h));
    let below = lines.len().saturating_sub(*off + h);
    f.render_widget(pane_marks(block, t, focused, *off, below), area);
    draw_lines(
        f,
        inner,
        lines.into_iter().skip(*off).take(h).collect::<Vec<_>>(),
    );
    h
}

/// The detail of one finding as its own screen (below 120 columns).
pub struct FindingScreen {
    data: Arc<Data>,
    item: usize,
    /// 1-based position in the shown list, and the shown count.
    pos: usize,
    shown: usize,
    off: usize,
    height: usize,
    len: usize,
    owners_shown: bool,
}

impl FindingScreen {
    pub fn new(data: Arc<Data>, item: usize, pos: usize, shown: usize, owners_shown: bool) -> Self {
        FindingScreen {
            data,
            item,
            pos,
            shown,
            off: 0,
            height: 1,
            len: 0,
            owners_shown,
        }
    }
}

impl Screen for FindingScreen {
    fn title(&self) -> String {
        "Finding".into()
    }

    fn keys(&self) -> Vec<KeyId> {
        let mut k = vec![KeyId::ScrollV, KeyId::Back];
        if people_count(&self.data.items[self.item].finding.owners) > 0 {
            k.push(KeyId::Owners);
        }
        k.push(KeyId::Quit);
        k
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::ScrollV => {
                if let Some(n) = nav(ev) {
                    self.off = scroll(self.off, self.len, self.height, n);
                }
                Action::None
            }
            KeyId::Owners => {
                self.owners_shown = !self.owners_shown;
                Action::None
            }
            KeyId::Back => Action::PopWith(Box::new(OwnersShown(self.owners_shown))),
            _ => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let cells = area.width.saturating_sub(4) as usize;
        let lines = detail_lines(&self.data.items[self.item], t, cells, self.owners_shown);
        self.len = lines.len();
        self.height = draw_scrolled(f, area, t, &"Finding".into(), true, lines, &mut self.off);
    }

    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        Line::raw(format!("Finding {} of {}", self.pos, self.shown))
    }
}

/// Handed back to the list: whether the owners were shown, so the choice
/// holds while the user stays in the findings browser.
pub struct OwnersShown(pub bool);
