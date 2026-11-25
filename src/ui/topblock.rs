//! The top block of Home (DESIGN.md §8.1): up to four one-row lines above
//! the command list, each a marker, a text and an optional key hint. Home
//! feeds it the code folder and the last or unfinished run today; the
//! 'what now' lines share it later (docs/SCREENS.md, "The top block").

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::clean::CleanText;
use super::text::{Fit, fit_clean, width};
use super::theme::Theme;
use super::widgets::draw_lines;
use crate::app::keys::KeyId;

/// The most lines the block draws; lines after these are left out, so
/// give them in priority order.
pub const MAX_LINES: usize = 4;

/// Column of the marker and of the text, counted from the block's left
/// edge: the same columns as the marker (b+2) and the label (b+4) of the
/// list box under it (DESIGN.md §6 Row columns).
const MARK_X: usize = 2;
const TEXT_X: usize = 4;

/// The fewest cells the text keeps before the key hint gives way.
const MIN_TEXT: usize = 12;

/// The one-cell marker before a line's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    None,
    Warn,
    Danger,
    Cost,
    Ok,
    Err,
}

/// A key hint at the right end of a line: the key and what it does there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub key: KeyId,
    pub label: &'static str,
}

/// One line of the block.
#[derive(Clone, Debug, PartialEq)]
pub struct TopLine {
    pub mark: Mark,
    /// The words; outside text must pass clean() first.
    pub text: CleanText,
    /// How the text is cut when the row is too narrow: `Fit::Mid` for a
    /// line that ends with a path, `Fit::End` otherwise.
    pub cut: Fit,
    pub hint: Option<Hint>,
}

impl TopLine {
    /// A line cut at its end, without a hint.
    pub fn new(mark: Mark, text: impl Into<CleanText>) -> TopLine {
        TopLine {
            mark,
            text: text.into(),
            cut: Fit::End,
            hint: None,
        }
    }

    pub fn cut(mut self, cut: Fit) -> TopLine {
        self.cut = cut;
        self
    }

    pub fn hint(mut self, key: KeyId, label: &'static str) -> TopLine {
        self.hint = Some(Hint { key, label });
        self
    }
}

/// The rows the block takes for these lines: one per line, at most
/// [MAX_LINES].
pub fn height(lines: &[TopLine]) -> u16 {
    lines.len().min(MAX_LINES) as u16
}

/// The block as drawn rows, cells wide. Clip rules (DESIGN.md §4): each
/// line is one row; the hint is kept whole at the right end, one cell from
/// the edge, while the text keeps at least 12 cells, else the hint is left
/// out; the text is cut with the ellipsis (`cut` decides where) and never
/// reaches the hint or the edge.
pub fn rows(theme: &Theme, lines: &[TopLine], cells: usize) -> Vec<Line<'static>> {
    lines
        .iter()
        .take(MAX_LINES)
        .map(|l| row(theme, l, cells))
        .collect()
}

fn row(t: &Theme, l: &TopLine, cells: usize) -> Line<'static> {
    let (glyph, style) = match l.mark {
        Mark::None => (" ", t.text()),
        Mark::Warn => (t.g.warn, t.warn()),
        Mark::Danger => (t.g.warn, t.danger()),
        Mark::Cost => (t.g.cost, t.cost()),
        Mark::Ok => (t.g.ok, t.ok()),
        Mark::Err => (t.g.err, t.err()),
    };
    // Right padding of one cell, like the inside of a box.
    let room = cells.saturating_sub(TEXT_X + 1);
    let hint = l.hint.as_ref().map(|h| {
        let key = h.key.key_name(t.ascii);
        (key, h.label, width(key) + 1 + width(h.label))
    });
    let hint = hint.filter(|(_, _, w)| room >= MIN_TEXT + 3 + w);
    let text_room = match &hint {
        Some((_, _, w)) => room - 3 - w,
        None => room,
    };
    let text = fit_clean(&l.text, text_room, l.cut, t);
    let mut spans = vec![
        Span::raw(" ".repeat(MARK_X)),
        Span::styled(glyph.to_string(), style),
        Span::raw(" ".repeat(TEXT_X - MARK_X - 1)),
        Span::raw(text.clone()),
    ];
    if let Some((key, label, w)) = hint {
        let gap = room - width(&text) - w;
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(key.to_string(), t.strong()));
        spans.push(Span::raw(format!(" {label}")));
    }
    Line::from(spans)
}

/// Draw the block at the top of area; returns the rows it took.
pub fn draw(f: &mut Frame, area: Rect, theme: &Theme, lines: &[TopLine]) -> u16 {
    let h = height(lines).min(area.height);
    let r = Rect::new(area.x, area.y, area.width, h);
    draw_lines(f, r, rows(theme, lines, area.width as usize));
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::clean::clean_line;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn drawn(lines: &[TopLine], w: u16, h: u16) -> Vec<String> {
        let t = Theme::neutral();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            draw(f, f.area(), &t, lines);
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect()
    }

    // DESIGN.md §8.1 top block: it draws the lines it is given, one row each, marker at
    // column 2 and text at column 4, in the order given.
    #[test]
    fn draws_the_lines_given() {
        let lines = vec![
            TopLine::new(Mark::None, "Code folder  ~/src/shop"),
            TopLine::new(Mark::Warn, "Last process run is unfinished."),
        ];
        assert_eq!(height(&lines), 2);
        let rows = drawn(&lines, 60, 3);
        assert!(
            rows[0].starts_with("    Code folder  ~/src/shop"),
            "{rows:?}"
        );
        assert!(
            rows[1].starts_with("  ! Last process run is unfinished."),
            "{rows:?}"
        );
        assert_eq!(rows[2].trim(), "", "{rows:?}");
    }

    // DESIGN.md §8.1 and §4 clip rule: at most four lines; a long text is cut with the
    // ellipsis (in the middle for a path) and never draws past the edge; the hint stays whole
    // at the right end while the text keeps 12 cells, and gives way below that.
    #[test]
    fn clips_by_the_rules() {
        let long = format!("Code folder  /srv/{}/end.ts", "deep/".repeat(30));
        let lines: Vec<TopLine> = (0..6)
            .map(|i| TopLine::new(Mark::None, clean_line(&format!("line {i}"), false)))
            .collect();
        assert_eq!(height(&lines), 4);
        let rows = drawn(&lines, 40, 6);
        assert!(
            rows[3].contains("line 3") && !rows[4].contains("line 4"),
            "{rows:?}"
        );
        let path = TopLine::new(Mark::None, clean_line(&long, false)).cut(Fit::Mid);
        let hinted = TopLine::new(Mark::Warn, clean_line(&"word ".repeat(30), false))
            .hint(KeyId::Open, "opens it");
        let r = crate::ui::cliptest::check(40, 2, |f| {
            draw(
                f,
                f.area(),
                &Theme::neutral(),
                &[path.clone(), hinted.clone()],
            );
        });
        assert!(r.is_ok(), "{r:?}");
        let rows = drawn(&[path.clone(), hinted.clone()], 40, 2);
        assert!(
            rows[0].contains('\u{2026}') && rows[0].trim_end().ends_with("end.ts"),
            "{rows:?}"
        );
        assert!(rows[1].trim_end().ends_with("enter opens it"), "{rows:?}");
        assert!(rows[1].contains('\u{2026}'), "{rows:?}");
        // The last cell is the right padding.
        assert_eq!(rows[1].chars().nth(39), Some(' '), "{rows:?}");
        // Too narrow for 12 cells of text and the hint: the hint goes.
        let rows = drawn(&[hinted], 26, 1);
        assert!(!rows[0].contains("opens it"), "{rows:?}");
        assert!(rows[0].contains('\u{2026}'), "{rows:?}");
    }
}
