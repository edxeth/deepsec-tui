//! The help overlay (DESIGN.md §5, §8.10): built from the key table of the
//! current screen plus the global keys and legends.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::text::{pad, wrap};
use super::theme::Theme;
use super::widgets::{draw_lines, pane, pane_marks};

/// A heading and rows of (key or symbol, text).
pub type Section = (String, Vec<(String, String)>);

const KEY_COL: usize = 10;

fn render_column(theme: &Theme, sections: &[Section], cells: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (i, (head, rows)) in sections.iter().enumerate() {
        if i > 0 {
            lines.push(Line::default());
        }
        lines.push(Line::styled(theme.words(head), theme.head()));
        for (key, text) in rows {
            let text = theme.words(text);
            // A row without a key is prose from the first column.
            if key.is_empty() {
                lines.extend(wrap(&text, cells.max(10), 0).into_iter().map(Line::raw));
                continue;
            }
            let wrapped = wrap(&text, cells.saturating_sub(KEY_COL).max(10), 0);
            for (j, l) in wrapped.into_iter().enumerate() {
                let k = if j == 0 {
                    pad(&theme.words(key), KEY_COL, theme)
                } else {
                    " ".repeat(KEY_COL)
                };
                lines.push(Line::from(vec![
                    Span::styled(k, theme.strong()),
                    Span::raw(l),
                ]));
            }
        }
    }
    lines
}

/// The width the text of a help column wraps at: the column, capped at
/// 100 cells above 160 columns (DESIGN.md §4 prose).
fn column_text(col: usize, cols: u16) -> usize {
    super::text::prose_width(col, cols)
}

/// Total rows the help content needs at this area (for scroll limits).
pub fn content_rows(
    theme: &Theme,
    area: Rect,
    wide: bool,
    left: &[Section],
    right: &[Section],
) -> usize {
    let inner_w = area.width.saturating_sub(4) as usize;
    if wide {
        let col = column_text(inner_w.saturating_sub(2) / 2, area.width);
        render_column(theme, left, col)
            .len()
            .max(render_column(theme, right, col).len())
    } else {
        let mut all = left.to_vec();
        all.extend_from_slice(right);
        render_column(theme, &all, inner_w).len()
    }
}

/// Draw the help box over the body; scroll is the first content row.
pub fn draw(
    f: &mut Frame,
    area: Rect,
    theme: &Theme,
    wide: bool,
    sections: (&[Section], &[Section]),
    scroll: usize,
) {
    let (left, right) = sections;
    // The header names the screen and the context line says how to close
    // the overlay, so the box title says only what it lists.
    let block = pane(theme, "Keys", None, true);
    let inner = block.inner(area);
    let h = inner.height as usize;
    let total = content_rows(theme, area, wide, left, right);
    let scroll = scroll.min(total.saturating_sub(h));
    let below = total.saturating_sub(scroll + h);
    f.render_widget(pane_marks(block, theme, true, scroll, below), area);
    if wide {
        let col = (inner.width as usize).saturating_sub(2) / 2;
        let text_w = column_text(col, area.width);
        let l = render_column(theme, left, text_w);
        let r = render_column(theme, right, text_w);
        let lw = Rect::new(inner.x, inner.y, col as u16, inner.height);
        let rw = Rect::new(
            inner.x + col as u16 + 2,
            inner.y,
            inner.width.saturating_sub(col as u16 + 2),
            inner.height,
        );
        draw_lines(f, lw, l.into_iter().skip(scroll).collect());
        draw_lines(f, rw, r.into_iter().skip(scroll).collect());
    } else {
        let mut all = left.to_vec();
        all.extend_from_slice(right);
        let lines = render_column(theme, &all, inner.width as usize);
        draw_lines(f, inner, lines.into_iter().skip(scroll).collect());
    }
}
