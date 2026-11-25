//! Text measuring, the ellipsis helper and word wrapping (DESIGN.md §6).

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::clean::CleanText;
use super::theme::Theme;

/// DESIGN.md §4: above this many columns prose wraps at [PROSE_CELLS].
pub const PROSE_ABOVE_COLS: u16 = 160;
/// Width of prose (about text, detail text, help text) above 160 columns.
pub const PROSE_CELLS: usize = 100;

/// The width prose may use in a pane of cells width on a screen of cols
/// columns: the pane width, capped at 100 cells above 160 columns.
pub fn prose_width(cells: usize, cols: u16) -> usize {
    if cols > PROSE_ABOVE_COLS {
        cells.min(PROSE_CELLS)
    } else {
        cells
    }
}

/// [fit] for text from outside the program: only cleaned text can be cut
/// and drawn (DESIGN.md §6 Clean text).
pub fn fit_clean(text: &CleanText, cells: usize, mode: Fit, theme: &Theme) -> String {
    fit(text.as_str(), cells, mode, theme)
}

/// [wrap] for text from outside the program.
pub fn wrap_clean(text: &CleanText, cells: usize, indent: usize) -> Vec<String> {
    wrap(text.as_str(), cells, indent)
}

/// Wrap a shell-quoted command line (DESIGN.md §8.4, §8.6): at spaces, with
/// indent cells before every continuation line; a token longer than a line
/// is broken at the line width with the broken glyph (`↩`) as the last cell
/// of every broken piece. Nothing is cut.
pub fn wrap_command(text: &str, cells: usize, indent: usize, broken: &str) -> Vec<String> {
    let cells = cells.max(indent + width(broken) + 1);
    let bw = width(broken);
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    let limit = |out: &Vec<String>| {
        if out.is_empty() {
            cells
        } else {
            cells - indent
        }
    };
    let flush = |out: &mut Vec<String>, line: &mut String| {
        let lead = if out.is_empty() { 0 } else { indent };
        out.push(format!("{}{}", " ".repeat(lead), std::mem::take(line)));
    };
    for token in text.split(' ').filter(|t| !t.is_empty()) {
        let tw = width(token);
        let sep = usize::from(used > 0);
        if used + sep + tw <= limit(&out) {
            if sep == 1 {
                line.push(' ');
            }
            line.push_str(token);
            used += sep + tw;
            continue;
        }
        if used > 0 {
            flush(&mut out, &mut line);
        }
        if tw <= limit(&out) {
            line.push_str(token);
            used = tw;
            continue;
        }
        // Too long for any line: break it, marking every broken piece.
        let mut rest = token;
        while width(rest) > limit(&out) {
            let room = limit(&out) - bw;
            let mut head = take_head(rest, room);
            if head.is_empty() {
                head = rest.chars().next().map(String::from).unwrap_or_default();
            }
            rest = &rest[head.len()..];
            line.push_str(&head);
            line.push_str(broken);
            flush(&mut out, &mut line);
        }
        line.push_str(rest);
        used = width(rest);
    }
    if used > 0 || out.is_empty() {
        flush(&mut out, &mut line);
    }
    out
}

/// Wrap a styled line at spaces into lines of at most cells; continuation
/// lines start with indent spaces. Styles stay with their characters.
pub fn wrap_line(line: &Line<'_>, cells: usize, indent: usize) -> Vec<Line<'static>> {
    let cells = cells.max(indent + 1);
    let chars: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|s| {
            let st = line.style.patch(s.style);
            s.content.chars().map(move |c| (c, st))
        })
        .collect();
    // Words: maximal runs of non-space characters, with their start index.
    let mut out: Vec<Vec<(char, Style)>> = vec![Vec::new()];
    let mut used = 0usize;
    let mut i = 0;
    while i < chars.len() {
        if chars[i].0 == ' ' {
            let start = i;
            while i < chars.len() && chars[i].0 == ' ' {
                i += 1;
            }
            let spaces = &chars[start..i];
            let limit = if out.len() == 1 {
                cells
            } else {
                cells - indent
            };
            if (used + spaces.len() <= limit && used > 0) || (used == 0 && out.len() == 1) {
                out.last_mut().expect("line").extend_from_slice(spaces);
                used += spaces.len();
            }
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].0 != ' ' {
            i += 1;
        }
        let mut word = &chars[start..i];
        loop {
            let limit = if out.len() == 1 {
                cells
            } else {
                cells - indent
            };
            let ww: usize = word.iter().map(|(c, _)| char_width(*c)).sum();
            if used + ww <= limit {
                out.last_mut().expect("line").extend_from_slice(word);
                used += ww;
                break;
            }
            if used > 0 {
                // Drop the spaces that ended the line, start a new one.
                while out
                    .last()
                    .is_some_and(|l| l.last().is_some_and(|(c, _)| *c == ' '))
                {
                    out.last_mut().expect("line").pop();
                }
                out.push(Vec::new());
                used = 0;
                continue;
            }
            // A word longer than a line is broken.
            let mut n = 0;
            let mut w = 0;
            while n < word.len() && w + char_width(word[n].0) <= limit {
                w += char_width(word[n].0);
                n += 1;
            }
            let n = n.max(1);
            out.last_mut().expect("line").extend_from_slice(&word[..n]);
            word = &word[n..];
            if word.is_empty() {
                used = w;
                break;
            }
            out.push(Vec::new());
            used = 0;
        }
    }
    out.into_iter()
        .enumerate()
        .map(|(k, cs)| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (c, st) in cs {
                match spans.last_mut() {
                    Some(last) if last.style == st => last.content.to_mut().push(c),
                    _ => spans.push(Span::styled(c.to_string(), st)),
                }
            }
            if k > 0 && indent > 0 {
                spans.insert(0, Span::raw(" ".repeat(indent)));
            }
            Line::from(spans)
        })
        .collect()
}

/// Display width of a string in terminal cells.
pub fn width(s: &str) -> usize {
    Span::raw(s).width()
}

fn char_width(c: char) -> usize {
    let mut buf = [0u8; 4];
    width(c.encode_utf8(&mut buf))
}

/// Where [fit] cuts a text that is too wide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Keep the start: titles and labels.
    End,
    /// Keep 40 % of the head and 60 % of the tail: paths and ids.
    Mid,
}

/// Fit text into width cells. Too-wide text gets the theme's ellipsis,
/// which counts towards the width (three cells in ASCII).
pub fn fit(text: &str, cells: usize, mode: Fit, theme: &Theme) -> String {
    fit_with(text, cells, mode, theme.g.ellipsis)
}

pub fn fit_with(text: &str, cells: usize, mode: Fit, ellipsis: &str) -> String {
    if width(text) <= cells {
        return text.to_string();
    }
    let ew = width(ellipsis);
    if cells <= ew {
        return take_head(ellipsis, cells);
    }
    let room = cells - ew;
    match mode {
        Fit::End => format!("{}{}", take_head(text, room), ellipsis),
        Fit::Mid => {
            let head = room * 2 / 5;
            let tail = room - head;
            format!(
                "{}{}{}",
                take_head(text, head),
                ellipsis,
                take_tail(text, tail)
            )
        }
    }
}

fn take_head(s: &str, cells: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = char_width(c);
        if used + w > cells {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

fn take_tail(s: &str, cells: usize) -> String {
    let mut out: Vec<char> = Vec::new();
    let mut used = 0;
    for c in s.chars().rev() {
        let w = char_width(c);
        if used + w > cells {
            break;
        }
        used += w;
        out.push(c);
    }
    out.into_iter().rev().collect()
}

/// Pad (or cut with the ellipsis) to exactly cells wide.
pub fn pad(text: &str, cells: usize, theme: &Theme) -> String {
    let t = fit(text, cells, Fit::End, theme);
    let w = width(&t);
    format!("{t}{}", " ".repeat(cells.saturating_sub(w)))
}

/// Wrap a path so that a break falls after a '/'; a segment longer than
/// a line is broken inside (DESIGN.md §8.8; also Home's Workspace box).
pub fn wrap_path(path: &str, cells: usize) -> Vec<String> {
    let cells = cells.max(1);
    let mut out = Vec::new();
    let mut line = String::new();
    for piece in path.split_inclusive('/') {
        if width(&line) + width(piece) <= cells {
            line.push_str(piece);
            continue;
        }
        if !line.is_empty() {
            out.push(std::mem::take(&mut line));
        }
        if width(piece) <= cells {
            line.push_str(piece);
        } else {
            let mut parts = wrap(piece, cells, 0);
            line = parts.pop().unwrap_or_default();
            out.extend(parts);
        }
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

/// Wrap text at spaces into lines of at most cells. Words longer than a
/// line are broken: after the last '/' that fits when there is one (a path
/// breaks between folder names), else at the cell limit. indent is put in front of every continuation line of
/// a paragraph; a newline starts a new paragraph.
pub fn wrap(text: &str, cells: usize, indent: usize) -> Vec<String> {
    let cells = cells.max(1);
    let cont = cells.saturating_sub(indent).max(1);
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        let mut used = 0;
        let mut first = true;
        let flush = |out: &mut Vec<String>, line: &mut String, first: bool| {
            if first {
                out.push(std::mem::take(line));
            } else {
                out.push(format!("{}{}", " ".repeat(indent), std::mem::take(line)));
            }
        };
        for word in para.split(' ') {
            let mut word = word;
            loop {
                let limit = if first { cells } else { cont };
                let ww = width(word);
                let sep = usize::from(used > 0);
                if used + sep + ww <= limit {
                    if sep == 1 {
                        line.push(' ');
                    }
                    line.push_str(word);
                    used += sep + ww;
                    break;
                }
                if used > 0 {
                    flush(&mut out, &mut line, first);
                    first = false;
                    used = 0;
                    continue;
                }
                let mut head = take_head(word, limit);
                // A path breaks after its last '/' that fits, not inside a
                // folder name.
                if let Some(i) = head.rfind('/')
                    && i > 0
                    && i + 1 < head.len()
                {
                    head.truncate(i + 1);
                }
                if head.is_empty() {
                    head = word.chars().next().map(String::from).unwrap_or_default();
                }
                word = &word[head.len()..];
                line.push_str(&head);
                flush(&mut out, &mut line, first);
                first = false;
                if word.is_empty() {
                    break;
                }
            }
        }
        if used > 0 || first {
            flush(&mut out, &mut line, first);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // DESIGN.md §6: mid mode keeps 40 % head and 60 % tail; the ellipsis counts.
    #[test]
    fn fit_end_and_mid() {
        assert_eq!(fit_with("abcdef", 6, Fit::End, "…"), "abcdef");
        assert_eq!(fit_with("abcdefgh", 6, Fit::End, "…"), "abcde…");
        assert_eq!(fit_with("abcdefghijk", 6, Fit::Mid, "…"), "ab…ijk");
        assert_eq!(width(&fit_with("abcdefghijk", 7, Fit::Mid, "...")), 7);
        assert_eq!(fit_with("abcdefghijk", 7, Fit::End, "..."), "abcd...");
    }

    // DESIGN.md §6: everything that is not a fixed-width cell wraps; continuation lines keep an indent.
    #[test]
    fn wrap_breaks_at_spaces_with_indent() {
        let lines = wrap("deepsec process --limit 50 --concurrency 4", 20, 2);
        assert_eq!(
            lines,
            vec!["deepsec process", "  --limit 50", "  --concurrency 4"]
        );
        for l in &lines {
            assert!(width(l) <= 20);
        }
        assert_eq!(wrap("abcdefghij", 4, 0), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 4, 0), vec![""]);
    }

    // DESIGN.md §8.4/§8.6: the command line wraps at spaces with a 2-cell indent; a token
    // longer than the box breaks with ↩ at the end of each broken piece; nothing is cut.
    #[test]
    fn command_line_breaks_long_tokens_with_the_glyph() {
        let long = "z".repeat(25);
        let text = format!("deepsec export --out {long} --project-id a");
        let lines = wrap_command(&text, 12, 2, "↩");
        for l in &lines {
            assert!(width(l) <= 12, "{l:?} in {lines:?}");
        }
        let joined: String = lines
            .iter()
            .map(|l| l.trim_start().trim_end_matches('↩'))
            .collect::<Vec<_>>()
            .join("");
        assert_eq!(joined.matches('z').count(), 25, "{lines:?}");
        assert!(lines.iter().any(|l| l.ends_with('↩')), "{lines:?}");
        assert!(lines[1..].iter().all(|l| l.starts_with("  ")), "{lines:?}");
        assert_eq!(
            wrap_command("deepsec scan", 40, 2, "↩"),
            vec!["deepsec scan"]
        );
    }

    // DESIGN.md §4: prose wraps at 100 cells only above 160 columns.
    #[test]
    fn prose_width_caps_above_160_columns() {
        assert_eq!(prose_width(140, 160), 140);
        assert_eq!(prose_width(140, 161), 100);
        assert_eq!(prose_width(60, 200), 60);
    }

    // DESIGN.md §4: a context message wraps, never cut; styles stay on their words.
    #[test]
    fn styled_line_wraps_and_keeps_styles() {
        use ratatui::style::Modifier;
        let line = Line::from(vec![
            Span::styled("✗", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(" could not start deepsec because the folder is gone"),
        ]);
        let lines = wrap_line(&line, 20, 0);
        assert!(lines.len() > 1);
        for l in &lines {
            assert!(l.width() <= 20, "{l:?}");
        }
        assert_eq!(lines[0].spans[0].content, "✗");
        let all: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(all, line.to_string());
    }
}
