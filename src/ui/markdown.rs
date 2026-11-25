//! A small markdown renderer for the guide (docs/GUIDE.md, DESIGN.md §8.13).
//!
//! It knows only what the guide uses: headings (`#` to `######`),
//! paragraphs, bullet lists (`- ` or `* `), numbered lists (`1. `), bold
//! (`**…**`), inline code (`` `…` ``), tables (a header row, a `|---|` rule
//! and rows) and HTML comments (`<!-- … -->`, hidden: they hold notes for
//! the people who edit the guide). Anything else is shown as plain text: an
//! indented line keeps its words as they are, an unclosed `**` or `` ` ``
//! stays in the text, a table without its rule row is a set of plain lines.
//!
//! Rendering ([render]) wraps every block at the width it is given (the
//! caller passes the prose width, DESIGN.md §4) and never returns a row
//! wider than that width: a row that would be wider is wrapped again and,
//! as a last resort (a two-cell character in a one-cell width), cut with the
//! ellipsis. Tables are drawn as a grid when every column gets at least
//! [MIN_COLUMN] cells (cells wrap inside their column, nothing is cut);
//! below that each row becomes an entry: its first cell on one line, the
//! other cells under it.
//!
//! Styles: headings take the theme's heading style, bold takes `strong`,
//! inline code is drawn in the default ink without its backticks, table
//! rules are `dim` (decoration only, DESIGN.md §2).

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::text::{Fit, fit, width, wrap_line};
use super::theme::Theme;

/// The fewest cells a table column gets before the table turns into
/// entries.
pub const MIN_COLUMN: usize = 16;

/// Cells between two table columns.
const COLUMN_GAP: usize = 2;

/// One block of the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    Bullets(Vec<String>),
    /// Items with the number the source gave them.
    Numbered(Vec<(String, String)>),
    Table {
        head: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    /// A line the renderer does not know: shown as it is, without inline
    /// markup.
    Plain(String),
}

/// A heading of the rendered document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// Stable id from the heading's words: lower case, a leading section
    /// number left out, every run of other characters one '-'
    /// ("3. Routines" is "routines", "For a pull request" is
    /// "for-a-pull-request"). A repeated id gets "-2", "-3".
    pub id: String,
    /// The heading's words without markup.
    pub title: String,
    pub level: u8,
    /// The first rendered row of the heading.
    pub line: usize,
}

/// A rendered document: styled rows, the same rows as plain text (for
/// search), and the headings.
#[derive(Clone, Debug, Default)]
pub struct Doc {
    pub lines: Vec<Line<'static>>,
    pub plain: Vec<String>,
    pub sections: Vec<Section>,
}

/// Split the source into blocks.
pub fn parse(src: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    // Whether the last block may take more lines (no blank line since).
    let mut open = false;
    let mut in_comment = false;
    let lines: Vec<&str> = src.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i].trim_end_matches('\r');
        i += 1;
        if in_comment {
            if raw.contains("-->") {
                in_comment = false;
            }
            continue;
        }
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix("<!--") {
            if !rest.contains("-->") {
                in_comment = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            open = false;
            continue;
        }
        if raw.starts_with("    ") || raw.starts_with('\t') {
            out.push(Block::Plain(trimmed.to_string()));
            open = false;
            continue;
        }
        if let Some((level, text)) = heading(raw) {
            out.push(Block::Heading { level, text });
            open = false;
            continue;
        }
        if trimmed.starts_with('|') {
            let mut rows = vec![trimmed];
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(lines[i].trim());
                i += 1;
            }
            match table(&rows) {
                Some(t) => out.push(t),
                None => out.extend(rows.iter().map(|r| Block::Plain((*r).to_string()))),
            }
            open = false;
            continue;
        }
        if let Some(item) = bullet(raw) {
            match out.last_mut() {
                Some(Block::Bullets(items)) if open => items.push(item.to_string()),
                _ => out.push(Block::Bullets(vec![item.to_string()])),
            }
            open = true;
            continue;
        }
        if let Some((n, item)) = numbered(raw) {
            match out.last_mut() {
                Some(Block::Numbered(items)) if open => items.push((n, item.to_string())),
                _ => out.push(Block::Numbered(vec![(n, item.to_string())])),
            }
            open = true;
            continue;
        }
        // A plain line: it continues the open paragraph or list item.
        match out.last_mut() {
            Some(Block::Paragraph(p)) if open => join(p, trimmed),
            Some(Block::Bullets(items)) if open => join(items.last_mut().expect("item"), trimmed),
            Some(Block::Numbered(items)) if open => {
                join(&mut items.last_mut().expect("item").1, trimmed)
            }
            _ => out.push(Block::Paragraph(trimmed.to_string())),
        }
        open = true;
    }
    out
}

fn join(to: &mut String, more: &str) {
    to.push(' ');
    to.push_str(more);
}

fn heading(line: &str) -> Option<(u8, String)> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &line[hashes..];
    if !rest.starts_with(' ') {
        return None;
    }
    let text = rest.trim();
    if text.is_empty() {
        return None;
    }
    Some((hashes as u8, text.to_string()))
}

fn bullet(line: &str) -> Option<&str> {
    let item = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))?
        .trim();
    (!item.is_empty()).then_some(item)
}

fn numbered(line: &str) -> Option<(String, &str)> {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let item = line[digits..].strip_prefix(". ")?.trim();
    (!item.is_empty()).then(|| (line[..digits].to_string(), item))
}

/// Cells of a table row: between the outer pipes, split at every pipe
/// that is not escaped (`\|`) and not inside inline code.
pub fn cells(row: &str) -> Vec<String> {
    let row = row.trim();
    let row = row.strip_prefix('|').unwrap_or(row);
    let row = row.strip_suffix('|').unwrap_or(row);
    let mut out = Vec::new();
    let mut cell = String::new();
    let mut code = false;
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cell.push('|');
                chars.next();
            }
            '`' => {
                code = !code;
                cell.push(c);
            }
            '|' if !code => out.push(std::mem::take(&mut cell).trim().to_string()),
            _ => cell.push(c),
        }
    }
    out.push(cell.trim().to_string());
    out
}

fn is_rule(row: &str) -> bool {
    let c = cells(row);
    !c.is_empty()
        && c.iter().all(|x| {
            let x = x.trim_matches(':');
            !x.is_empty() && x.chars().all(|ch| ch == '-')
        })
}

fn table(rows: &[&str]) -> Option<Block> {
    if rows.len() < 2 || !is_rule(rows[1]) {
        return None;
    }
    let head = cells(rows[0]);
    let n = head.len();
    let rows = rows[2..]
        .iter()
        .map(|r| {
            let mut c = cells(r);
            c.resize(n, String::new());
            c
        })
        .collect();
    Some(Block::Table { head, rows })
}

/// The kinds of inline text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Bold,
    Code,
}

/// Inline markup: `**bold**` and `` `code` `` (code inside bold too). An
/// unclosed mark stays in the text.
fn inline(s: &str, bold: bool) -> Vec<(String, Kind)> {
    let mut out: Vec<(String, Kind)> = Vec::new();
    let base = if bold { Kind::Bold } else { Kind::Text };
    let mut text = String::new();
    let mut rest = s;
    while !rest.is_empty() {
        if !bold
            && let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
            && end > 0
        {
            if !text.is_empty() {
                out.push((std::mem::take(&mut text), base));
            }
            out.extend(inline(&after[..end], true));
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
            && end > 0
        {
            if !text.is_empty() {
                out.push((std::mem::take(&mut text), base));
            }
            // Code inside bold keeps the bold.
            out.push((
                after[..end].to_string(),
                if bold { Kind::Bold } else { Kind::Code },
            ));
            rest = &after[end + 1..];
            continue;
        }
        let c = rest.chars().next().expect("not empty");
        text.push(c);
        rest = &rest[c.len_utf8()..];
    }
    if !text.is_empty() {
        out.push((text, base));
    }
    out
}

/// The words of inline markup without the marks.
pub fn plain_words(s: &str) -> String {
    inline(s, false).into_iter().map(|(t, _)| t).collect()
}

fn spans(s: &str, theme: &Theme, base: Style) -> Vec<Span<'static>> {
    inline(s, false)
        .into_iter()
        .map(|(t, k)| {
            let st = match k {
                Kind::Bold => theme.strong(),
                Kind::Text | Kind::Code => theme.text(),
            };
            Span::styled(t, base.patch(st))
        })
        .collect()
}

/// The id of a heading (see [Section::id]).
pub fn slug(title: &str) -> String {
    let words = plain_words(title);
    let t = words.trim();
    // A leading section number ("3. ") is not part of the id.
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    let t = match t[digits..].strip_prefix(". ") {
        Some(rest) if digits > 0 => rest,
        _ => t,
    };
    let mut out = String::new();
    for c in t.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// The headings of a source, in order, with their ids (no rendering).
pub fn headings(blocks: &[Block]) -> Vec<(String, String, u8)> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for b in blocks {
        if let Block::Heading { level, text } = b {
            let base = slug(text);
            let mut id = base.clone();
            let mut n = 1;
            while seen.contains(&id) {
                n += 1;
                id = format!("{base}-{n}");
            }
            seen.push(id.clone());
            out.push((id, plain_words(text).trim().to_string(), *level));
        }
    }
    out
}

/// Render blocks into rows of at most width cells.
pub fn render(blocks: &[Block], width: usize, theme: &Theme) -> Doc {
    let w = width.max(1);
    let ids = headings(blocks);
    let mut doc = Doc::default();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut h = 0;
    for (k, b) in blocks.iter().enumerate() {
        if k > 0 {
            lines.push(Line::default());
        }
        match b {
            Block::Heading { level, .. } => {
                let (id, title, _) = ids[h].clone();
                h += 1;
                doc.sections.push(Section {
                    id,
                    title: title.clone(),
                    level: *level,
                    line: lines.len(),
                });
                let line = Line::from(Span::styled(title, theme.head()));
                lines.extend(wrap_line(&line, w, 0));
            }
            Block::Paragraph(p) => {
                lines.extend(wrap_line(&Line::from(spans(p, theme, theme.text())), w, 0));
            }
            Block::Plain(p) => {
                let line = Line::from(Span::styled(p.clone(), theme.text()));
                lines.extend(wrap_line(&line, w, indent_for(4, w)));
            }
            Block::Bullets(items) => {
                for it in items {
                    let prefix = format!("  {} ", theme.g.dot);
                    lines.extend(item(&prefix, it, w, theme));
                }
            }
            Block::Numbered(items) => {
                let num_w = items.iter().map(|(n, _)| n.len()).max().unwrap_or(1);
                for (n, it) in items {
                    let prefix = format!("  {n:>num_w$}. ");
                    lines.extend(item(&prefix, it, w, theme));
                }
            }
            Block::Table { head, rows } => lines.extend(draw_table(head, rows, w, theme)),
        }
    }
    // The guarantee: no row wider than the width.
    let mut safe = Vec::with_capacity(lines.len());
    let mut moved_to = Vec::with_capacity(lines.len());
    for l in lines {
        moved_to.push(safe.len());
        if l.width() <= w {
            safe.push(l);
            continue;
        }
        for p in wrap_line(&l, w, 0) {
            if p.width() <= w {
                safe.push(p);
            } else {
                safe.push(Line::raw(fit(&p.to_string(), w, Fit::End, theme)));
            }
        }
    }
    for s in &mut doc.sections {
        s.line = moved_to[s.line];
    }
    doc.plain = safe.iter().map(|l| l.to_string()).collect();
    doc.lines = safe;
    doc
}

/// An indent that leaves room for words in a narrow width.
fn indent_for(want: usize, w: usize) -> usize {
    if w >= want * 3 { want } else { 0 }
}

/// A list item: the prefix, then the words wrapped under the words.
fn item(prefix: &str, text: &str, w: usize, theme: &Theme) -> Vec<Line<'static>> {
    let pw = width(prefix);
    let mut s = vec![Span::raw(prefix.to_string())];
    s.extend(spans(text, theme, theme.text()));
    wrap_line(&Line::from(s), w, indent_for(pw, w))
}

/// Pad a line with spaces to cells.
fn padded(mut l: Line<'static>, cells: usize) -> Line<'static> {
    let lw = l.width();
    if lw < cells {
        l.spans.push(Span::raw(" ".repeat(cells - lw)));
    }
    l
}

/// Column widths for a grid in w cells, or None when the table must turn
/// into entries.
fn columns(natural: &[usize], w: usize) -> Option<Vec<usize>> {
    let n = natural.len();
    if n == 0 {
        return None;
    }
    let room = w.checked_sub(COLUMN_GAP * (n - 1))?;
    if natural.iter().sum::<usize>() <= room {
        return Some(natural.to_vec());
    }
    // Shrink the widest columns first: the largest cap c with
    // sum(min(natural, c)) <= room.
    let mut cap = room;
    while cap > 0 && natural.iter().map(|x| (*x).min(cap)).sum::<usize>() > room {
        cap -= 1;
    }
    let widths: Vec<usize> = natural.iter().map(|x| (*x).min(cap)).collect();
    if widths
        .iter()
        .zip(natural)
        .any(|(got, nat)| *got < (*nat).min(MIN_COLUMN))
    {
        return None;
    }
    Some(widths)
}

fn draw_table(
    head: &[String],
    rows: &[Vec<String>],
    w: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let n = head.len();
    let natural: Vec<usize> = (0..n)
        .map(|c| {
            std::iter::once(&head[c])
                .chain(rows.iter().map(|r| &r[c]))
                .map(|s| width(&plain_words(s)))
                .max()
                .unwrap_or(0)
                .max(1)
        })
        .collect();
    let mut out = Vec::new();
    let Some(widths) = columns(&natural, w) else {
        // Entries: the first cell, then the others under it.
        for (k, r) in rows.iter().enumerate() {
            if k > 0 {
                out.push(Line::default());
            }
            let first = Line::from(spans(&r[0], theme, theme.strong()));
            out.extend(wrap_line(&first, w, 0));
            for c in 1..n {
                if r[c].is_empty() {
                    continue;
                }
                let mut s = vec![Span::raw("  ")];
                if n > 2 {
                    s.push(Span::raw(format!("{}: ", plain_words(&head[c]))));
                }
                s.extend(spans(&r[c], theme, theme.text()));
                out.extend(wrap_line(&Line::from(s), w, indent_for(2, w)));
            }
        }
        return out;
    };
    let wrapped = widths != natural;
    let row_lines = |cells: &[String], base: Style| -> Vec<Line<'static>> {
        let cols: Vec<Vec<Line<'static>>> = cells
            .iter()
            .zip(&widths)
            .map(|(c, cw)| wrap_line(&Line::from(spans(c, theme, base)), *cw, 0))
            .collect();
        let height = cols.iter().map(Vec::len).max().unwrap_or(1);
        (0..height)
            .map(|k| {
                let mut s: Vec<Span<'static>> = Vec::new();
                for (c, cw) in widths.iter().enumerate() {
                    if c > 0 {
                        s.push(Span::raw(" ".repeat(COLUMN_GAP)));
                    }
                    let cell = cols[c].get(k).cloned().unwrap_or_default();
                    s.extend(padded(cell, *cw).spans);
                }
                Line::from(s)
            })
            .collect()
    };
    out.extend(row_lines(head, theme.head()));
    let total = widths.iter().sum::<usize>() + COLUMN_GAP * (n - 1);
    out.push(Line::from(Span::styled(
        theme.g.rule.repeat(total),
        theme.dim(),
    )));
    for (k, r) in rows.iter().enumerate() {
        if wrapped && k > 0 {
            out.push(Line::default());
        }
        out.extend(row_lines(r, theme.text()));
    }
    out
}

#[cfg(test)]
mod tests;
