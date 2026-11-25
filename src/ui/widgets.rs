//! Shared widgets: the frame (header, body, context line, key hints), panes,
//! scroll marks, buttons, dialogs, the 'terminal too small' screen and the
//! error block (DESIGN.md §4, §6, §8.10).

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Padding, Paragraph};

use super::clean::CleanText;
use super::text::{Fit, fit, width, wrap, wrap_line};
use super::theme::Theme;
use crate::app::keys::KeyId;

/// DESIGN.md §4: below 80 x 24 only the 'too small' screen shows.
pub const MIN_COLS: u16 = 80;
pub const MIN_ROWS: u16 = 24;
/// List and detail side by side from this width (DESIGN.md §4 width bands).
pub const WIDE_COLS: u16 = 120;
/// The context line has 1 to this many rows (DESIGN.md §4).
pub const MAX_CONTEXT_ROWS: usize = 3;

pub fn too_small(cols: u16, rows: u16) -> bool {
    cols < MIN_COLS || rows < MIN_ROWS
}

/// The four parts of every screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameAreas {
    pub header: Rect,
    pub body: Rect,
    pub context: Rect,
    pub hints: Rect,
}

/// Row 0 header, rows 1..h-3 body, row h-2 context, row h-1 hints.
pub fn split(area: Rect) -> FrameAreas {
    let h = area.height;
    let row = |y: u16, height: u16| Rect::new(area.x, area.y + y, area.width, height);
    FrameAreas {
        header: row(0, 1.min(h)),
        body: row(1.min(h), h.saturating_sub(3)),
        context: row(h.saturating_sub(2), 1.min(h)),
        hints: row(h.saturating_sub(1), 1.min(h)),
    }
}

/// The frame with a context line of rows rows (1 to 3): the body shrinks by
/// the extra rows (DESIGN.md §4).
pub fn split_with_context(area: Rect, rows: u16) -> FrameAreas {
    let rows = rows.clamp(1, MAX_CONTEXT_ROWS as u16);
    let h = area.height;
    let row = |y: u16, height: u16| Rect::new(area.x, area.y + y, area.width, height);
    let ctx_y = h.saturating_sub(1 + rows);
    FrameAreas {
        header: row(0, 1.min(h)),
        body: row(1.min(h), h.saturating_sub(2 + rows)),
        context: row(ctx_y, rows.min(h)),
        hints: row(h.saturating_sub(1), 1.min(h)),
    }
}

/// Inset by one cell left and right (context line, hints, header).
fn inset(r: Rect) -> Rect {
    Rect::new(
        r.x + 1.min(r.width),
        r.y,
        r.width.saturating_sub(2),
        r.height,
    )
}

/// DESIGN.md §4 'Terminal too small'.
pub fn draw_too_small(f: &mut Frame, theme: &Theme) {
    draw_too_small_with(f, theme, false);
}

/// The 'Terminal too small' screen; run_going adds the sentence for a run
/// that keeps running (the run view says so through Screen::run_going).
/// Every line is wrapped to the width, never cut, and centred.
pub fn draw_too_small_with(f: &mut Frame, theme: &Theme, run_going: bool) {
    let area = f.area();
    let w = area.width.max(1) as usize;
    let mut texts: Vec<(String, bool)> = vec![
        ("Terminal too small".into(), true),
        (String::new(), false),
        (
            format!(
                "deepsec-tui needs {MIN_COLS} {} {MIN_ROWS} or more.",
                theme.g.dot
            ),
            false,
        ),
        (
            format!("Now: {} columns, {} rows.", area.width, area.height),
            false,
        ),
        (String::new(), false),
    ];
    if run_going {
        texts.push((
            "A run is going. It keeps running; make the window bigger to see it.".into(),
            false,
        ));
    } else {
        texts.push(("Make the window bigger, or press q to quit.".into(), false));
    }
    let mut lines = Vec::new();
    for (t, bold) in texts {
        for l in wrap(&t, w, 0) {
            lines.push(if bold {
                Line::styled(l, theme.strong())
            } else {
                Line::raw(l)
            });
        }
    }
    let h = lines.len() as u16;
    let y = area.y + area.height.saturating_sub(h) / 2;
    let r = Rect::new(area.x, y, area.width, h.min(area.height));
    draw_lines_centred(f, r, lines);
}

/// Header (DESIGN.md §4): deepsec-tui and the name of the current screen
/// left, the workspace folder and the project right. No breadcrumb trail:
/// the help overlay shows the path taken. The name is never cut; the right
/// part gets the room that is left.
pub fn draw_header(
    f: &mut Frame,
    area: Rect,
    theme: &Theme,
    heading: &CleanText,
    right: &CleanText,
) {
    let area = inset(area);
    let w = area.width as usize;
    let mut spans = vec![
        Span::styled("deepsec-tui", theme.strong()),
        Span::raw("  "),
        Span::styled(heading.to_string(), theme.strong()),
    ];
    let left_w = Line::from(spans.clone()).width();
    let right_w = width(right);
    if right_w > 0 && left_w + right_w + 2 <= w {
        spans.push(Span::raw(" ".repeat(w - left_w - right_w)));
        spans.push(Span::styled(right.to_string(), theme.text()));
    }
    draw_lines(f, area, vec![Line::from(spans)]);
}

/// The header right part from cleaned values (DESIGN.md §4):
/// `<workspace folder>  ·  project <id>` at every width. The project id is
/// middle-ellipsised at 24 cells and the folder at the room left by
/// `deepsec-tui  <heading>` (cells is the header width); a folder with
/// less than 8 cells of room is left out.
pub fn header_right_clean(
    theme: &Theme,
    workspace: Option<&CleanText>,
    project: Option<&CleanText>,
    heading: &CleanText,
    cells: usize,
) -> CleanText {
    CleanText::joined([header_right_parts(theme, workspace, project, heading, cells).as_str()])
}

fn header_right_parts(
    theme: &Theme,
    workspace: Option<&CleanText>,
    project: Option<&CleanText>,
    heading: &CleanText,
    cells: usize,
) -> String {
    let project = project.map(|p| format!("project {}", fit(p, 24, Fit::Mid, theme)));
    let left = width("deepsec-tui") + 2 + width(heading);
    let room = cells.saturating_sub(left + 2);
    let fits = |s: &String| width(s) <= room;
    match (workspace, project) {
        (Some(ws), Some(p)) => {
            let sep = format!("  {}  ", theme.g.dot);
            let path_room = room.saturating_sub(width(&sep) + width(&p));
            if path_room < 8 {
                if fits(&p) { p } else { String::new() }
            } else {
                format!("{}{sep}{p}", fit(ws, path_room, Fit::Mid, theme))
            }
        }
        (Some(ws), None) if room >= 8 => fit(ws, room, Fit::Mid, theme),
        (None, Some(p)) if fits(&p) => p,
        _ => String::new(),
    }
}

/// The key-hint line: '? help' first, then the listed keys; pairs are
/// dropped from the right when the line is too narrow, except help and
/// esc back.
pub fn hint_line(theme: &Theme, keys: &[KeyId], cells: usize) -> Line<'static> {
    hint_line_with(theme, keys, cells, true)
}

/// The key-hint line; with_help false leaves out '? help' (type mode,
/// dialogs and option lists, DESIGN.md §5). Pairs drop from the right,
/// except help and esc back (KeyId::Back, KeyId::Cancel, KeyId::Clear).
pub fn hint_line_with(
    theme: &Theme,
    keys: &[KeyId],
    cells: usize,
    with_help: bool,
) -> Line<'static> {
    let mut list = if with_help {
        vec![KeyId::Help]
    } else {
        Vec::new()
    };
    list.extend(keys.iter().copied().filter(|k| *k != KeyId::Help));
    let label = |k: &KeyId| theme.words(k.def().label);
    let pair_w = |k: &KeyId| width(k.key_name(theme.ascii)) + 1 + width(&label(k));
    let total = |l: &[KeyId]| l.iter().map(pair_w).sum::<usize>() + 3 * l.len().saturating_sub(1);
    while total(&list) > cells {
        let Some(pos) = list.iter().rposition(|k| {
            !matches!(
                k,
                KeyId::Help | KeyId::Back | KeyId::Cancel | KeyId::Clear | KeyId::Stop
            )
        }) else {
            break;
        };
        list.remove(pos);
    }
    let mut spans = Vec::new();
    for (i, k) in list.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled(
            k.key_name(theme.ascii).to_string(),
            theme.strong(),
        ));
        spans.push(Span::raw(format!(" {}", label(k))));
    }
    Line::from(spans)
}

pub fn draw_hints(f: &mut Frame, area: Rect, theme: &Theme, keys: &[KeyId]) {
    let area = inset(area);
    f.render_widget(
        Paragraph::new(hint_line(theme, keys, area.width as usize)),
        area,
    );
}

/// The hint line, with or without '? help'.
pub fn draw_hints_with(f: &mut Frame, area: Rect, theme: &Theme, keys: &[KeyId], with_help: bool) {
    let area = inset(area);
    f.render_widget(
        Paragraph::new(hint_line_with(theme, keys, area.width as usize, with_help)),
        area,
    );
}

pub fn draw_context(f: &mut Frame, area: Rect, line: Line<'static>) {
    draw_lines(f, inset(area), vec![line]);
}

/// The context line rows (1 cell from each edge).
pub fn draw_context_lines(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    draw_lines(f, inset(area), lines);
}

/// The context text wrapped to its width (1 cell from each edge of a frame
/// cols wide), for the 1 to 3 context rows (DESIGN.md §4).
pub fn context_rows(line: &Line<'_>, cols: u16) -> Vec<Line<'static>> {
    let cells = cols.saturating_sub(2).max(1) as usize;
    if line.width() == 0 {
        return vec![Line::default()];
    }
    // The parts of [context_parts] hold no-break spaces so that they wrap
    // whole; the screen shows plain spaces.
    wrap_line(line, cells, 0)
        .into_iter()
        .map(|mut l| {
            for s in &mut l.spans {
                if s.content.contains(NBSP) {
                    s.content = s.content.replace(NBSP, " ").into();
                }
            }
            l
        })
        .collect()
}

/// Joins the words of a context part so the line breaks only between parts.
const NBSP: char = '\u{a0}';

/// A context line built from whole parts in priority order (DESIGN.md §4,
/// §6): the parts joined with ' · ', as many as fit in the context rows of
/// a screen cols wide; a part that does not fit is dropped whole with every
/// part after it. The first part is always there (the app wraps it, and
/// ends a fourth row with the ellipsis).
pub fn context_parts(parts: Vec<Vec<Span<'static>>>, theme: &Theme, cols: u16) -> Line<'static> {
    let sep = format!("  {}  ", theme.g.dot);
    let mut out: Vec<Span<'static>> = Vec::new();
    for (i, part) in parts.into_iter().enumerate() {
        let mut next = out.clone();
        if i > 0 {
            next.push(Span::styled(sep.clone(), theme.dim()));
            // A later part wraps whole (DESIGN.md §6); the first may wrap.
            // A part longer than a row cannot go whole onto one: it keeps
            // its spaces and wraps between its words, never inside one.
            let width: usize = part.iter().map(Span::width).sum();
            let whole = width <= cols.saturating_sub(2) as usize;
            next.extend(part.into_iter().map(|s| {
                let text = if whole {
                    s.content.replace(' ', &NBSP.to_string())
                } else {
                    s.content.into_owned()
                };
                Span::styled(text, s.style)
            }));
        } else {
            next.extend(part);
        }
        if i > 0 && context_rows(&Line::from(next.clone()), cols).len() > MAX_CONTEXT_ROWS {
            break;
        }
        out = next;
    }
    Line::from(out)
}

/// One styled piece of a list row or a context line. Its text is
/// CleanText (DESIGN.md §6 Clean text): a literal converts, text built at
/// run time passes clean_line() first, so outside text cannot reach the
/// row raw.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    text: CleanText,
    style: Style,
}

impl Piece {
    pub fn new(text: impl Into<CleanText>, style: Style) -> Piece {
        Piece {
            text: text.into(),
            style,
        }
    }

    /// A piece in the default ink.
    pub fn raw(text: impl Into<CleanText>) -> Piece {
        Piece::new(text, Style::default())
    }

    fn span(self) -> Span<'static> {
        Span::styled(self.text.into_string(), self.style)
    }
}

/// A line made of clean pieces.
pub fn clean_line_of(pieces: Vec<Piece>) -> Line<'static> {
    Line::from(pieces.into_iter().map(Piece::span).collect::<Vec<_>>())
}

/// [context_parts] for parts made of clean pieces: the entry point every
/// screen uses for a context line that holds outside text.
pub fn context_clean(parts: Vec<Vec<Piece>>, theme: &Theme, cols: u16) -> Line<'static> {
    let parts = parts
        .into_iter()
        .map(|p| p.into_iter().map(Piece::span).collect())
        .collect();
    context_parts(parts, theme, cols)
}

/// [list_row_cols] for a row made of clean pieces.
pub fn list_row_clean(
    theme: &Theme,
    selected: bool,
    focused: bool,
    marker: Option<Piece>,
    pieces: Vec<Piece>,
    cells: usize,
) -> Line<'static> {
    let spans = pieces.into_iter().map(Piece::span).collect();
    list_row_cols(
        theme,
        selected,
        focused,
        marker.map(Piece::span),
        spans,
        cells,
    )
}

/// [list_row] for a row made of clean pieces.
pub fn list_row_of(
    theme: &Theme,
    selected: bool,
    focused: bool,
    pieces: Vec<Piece>,
    cells: usize,
) -> Line<'static> {
    let spans = pieces.into_iter().map(Piece::span).collect();
    list_row(theme, selected, focused, spans, cells)
}

/// The context line of a list filter (DESIGN.md §5): `/ <text>   <n> of
/// <total> <noun> match   enter keeps · esc clears`. The typed text is
/// cleaned (a paste can hold anything).
pub fn filter_context(
    theme: &Theme,
    filter: &str,
    shown: usize,
    total: usize,
    noun: &str,
) -> Line<'static> {
    let tail = if shown == 0 {
        "esc clears".to_string()
    } else {
        format!("enter keeps {} esc clears", theme.g.dot)
    };
    Line::from(vec![
        Span::styled(
            format!("/ {}", super::clean::clean_line(filter, theme.ascii)),
            theme.input(),
        ),
        Span::raw(format!("   {shown} of {total} {noun} match   ")),
        Span::raw(tail),
    ])
}

thread_local! {
    static CLIP_LOG: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// Tests: start recording lines that [draw_lines] had to cut (DESIGN.md §4
/// clip rule). Recording is per thread.
pub fn clip_record_start() {
    CLIP_LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
}

/// Tests: stop recording and return what was cut.
pub fn clip_record_take() -> Vec<String> {
    CLIP_LOG.with(|l| l.borrow_mut().take().unwrap_or_default())
}

/// Draw lines into an area, one per row from the top. A line wider than
/// the area would be cut without the ellipsis; that breaks the clip rule,
/// and the golden test (ui::cliptest) reports it.
pub fn draw_lines(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    record_cuts(area, &lines);
    f.render_widget(Paragraph::new(lines), area);
}

/// draw_lines with every line centred (empty states, the too-small screen).
pub fn draw_lines_centred(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    record_cuts(area, &lines);
    f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), area);
}

fn record_cuts(area: Rect, lines: &[Line<'static>]) {
    CLIP_LOG.with(|log| {
        if let Some(log) = log.borrow_mut().as_mut() {
            for l in lines.iter().take(area.height as usize) {
                if l.width() > area.width as usize {
                    log.push(format!(
                        "cut at {}x{} (+{},{}): {:?}",
                        area.width,
                        area.height,
                        area.x,
                        area.y,
                        l.to_string()
                    ));
                }
            }
        }
    });
}

/// A pane: a box with a title left, an optional text right, one cell of
/// padding left and right; thick border when focused. Both texts are
/// CleanText (DESIGN.md §6): a literal converts, outside text must pass
/// clean() first.
pub fn pane<'a>(
    theme: &Theme,
    title: impl Into<CleanText>,
    right: Option<CleanText>,
    focused: bool,
) -> Block<'a> {
    let right = right
        .filter(|r| !r.is_empty())
        .map(|r| vec![Span::styled(r.into_string(), theme.on_border(theme.text()))]);
    pane_spans(theme, &title.into(), right, focused)
}

/// A pane whose title right starts with a status marker that keeps its
/// colour (the run view, DESIGN.md §8.7: '▶ running'); the word after it
/// is in the default ink.
pub fn pane_status<'a>(
    theme: &Theme,
    title: impl Into<CleanText>,
    marker: Span<'static>,
    word: CleanText,
    focused: bool,
) -> Block<'a> {
    let marker_style = theme.on_border(marker.style);
    let right = vec![
        Span::styled(marker.content, marker_style),
        Span::styled(format!(" {word}"), theme.on_border(theme.text())),
    ];
    pane_spans(theme, &title.into(), Some(right), focused)
}

fn pane_spans<'a>(
    theme: &Theme,
    title: &CleanText,
    right: Option<Vec<Span<'static>>>,
    focused: bool,
) -> Block<'a> {
    let (edge, edge_style) = border_edge(theme, focused, true);
    let mut b = Block::default()
        .borders(Borders::ALL)
        .border_set(theme.border_set(focused))
        .border_style(edge_style)
        .padding(Padding::horizontal(1));
    // DESIGN.md §4 (screen files): '┏━ Title ━…'. A box whose title would
    // repeat the header has none.
    if !title.is_empty() {
        b = b.title(Line::from(vec![
            Span::styled(edge, edge_style),
            Span::styled(" ", theme.on_border(theme.text())),
            Span::styled(title.to_string(), theme.on_border(theme.head())),
            Span::styled(" ", theme.on_border(theme.text())),
        ]));
    }
    if let Some(r) = right {
        // '…━ right ━┓'
        let mut spans = vec![Span::styled(" ", theme.on_border(theme.text()))];
        spans.extend(r);
        spans.push(Span::styled(" ", theme.on_border(theme.text())));
        spans.push(Span::styled(edge, edge_style));
        b = b.title(Line::from(spans).right_aligned());
    }
    b
}

/// The horizontal border glyph of a pane's top (or bottom) line and the
/// border style, for the border cell drawn next to a title.
fn border_edge(theme: &Theme, focused: bool, top: bool) -> (&'static str, Style) {
    let set = theme.border_set(focused);
    let glyph = if top {
        set.horizontal_top
    } else {
        set.horizontal_bottom
    };
    let style = if focused {
        theme.border_focus()
    } else {
        theme.border()
    };
    (glyph, style)
}

/// A pane whose title holds text from outside (a project id, a file name):
/// the title is prefix plus the cleaned value, fitted (end) to the box.
pub fn pane_clean<'a>(
    theme: &Theme,
    prefix: &'static str,
    value: &CleanText,
    box_cells: usize,
    right: Option<CleanText>,
    focused: bool,
) -> Block<'a> {
    // Corners, the border cell and a space on each side of the title, and
    // the same around the title right plus one cell between them.
    let room = box_cells
        .saturating_sub(5 + width(prefix) + right.as_ref().map_or(0, |r| width(r) + 4))
        .max(1);
    let title = CleanText::joined([prefix, &fit(value, room, Fit::Mid, theme)]);
    pane(theme, title, right, focused)
}

/// The rows area of a list or form inside a pane (DESIGN.md §6 Row
/// columns): it starts at b+1, the cursor column, and ends before the
/// right border, so a row drawn with [list_row_cols] puts the cursor in
/// b+1, the marker in b+2 and the first cell in b+4.
pub fn row_area(inner: Rect) -> Rect {
    Rect::new(
        inner.x.saturating_sub(1),
        inner.y,
        inner.width + 2,
        inner.height,
    )
}

/// A list or form row in the shared columns (DESIGN.md §6): cursor `›` at
/// b+1, the row marker (`●` changed or current) at b+2, blank b+3, the
/// cells from b+4. Draw it in [row_area]; cells is that area's width. The
/// selected row of a focused pane is REVERSED across the whole width; a
/// selected row drops DIM; on a reversed row markers drop their colour
/// (DESIGN.md §10).
pub fn list_row_cols(
    theme: &Theme,
    selected: bool,
    focused: bool,
    marker: Option<Span<'static>>,
    spans: Vec<Span<'static>>,
    cells: usize,
) -> Line<'static> {
    let cursor = if selected {
        Span::styled(
            theme.g.sel.to_string(),
            if focused {
                theme.strong()
            } else {
                theme.sel_unfocused()
            },
        )
    } else {
        Span::raw(" ")
    };
    let mut all = vec![
        cursor,
        marker.unwrap_or_else(|| Span::raw(" ")),
        Span::raw(" "),
    ];
    all.extend(spans);
    finish_row(theme, selected, focused, all, cells)
}

fn finish_row(
    theme: &Theme,
    selected: bool,
    focused: bool,
    spans: Vec<Span<'static>>,
    cells: usize,
) -> Line<'static> {
    let reversed = selected && focused;
    let mut spans: Vec<Span<'static>> = if selected {
        spans
            .into_iter()
            .map(|s| {
                let st = theme.on_selected(s.style, reversed);
                s.style(st)
            })
            .collect()
    } else {
        spans
    };
    let w: usize = spans.iter().map(Span::width).sum();
    if w < cells {
        spans.push(Span::raw(" ".repeat(cells - w)));
    }
    let mut line = Line::from(spans);
    if reversed {
        line = line.patch_style(theme.sel());
    }
    line
}

/// Add the '↑ n more' / '↓ n more' marks of a scrolled list to a pane.
pub fn more_marks<'a>(block: Block<'a>, theme: &Theme, above: usize, below: usize) -> Block<'a> {
    let mut b = block;
    if above > 0 {
        b = b.title_top(
            Line::styled(format!(" {} {above} more ", theme.g.up), theme.strong()).right_aligned(),
        );
    }
    if below > 0 {
        b = b.title_bottom(
            Line::styled(format!(" {} {below} more ", theme.g.down), theme.strong())
                .right_aligned(),
        );
    }
    b
}

/// The scroll marks of a bordered pane (DESIGN.md §6 Scrolling): on the
/// border line, '━ ↑ n more ━┓' and '━ ↓ n more ━┛', one border cell before
/// the corner like every title. focused must match the pane's border.
pub fn pane_marks<'a>(
    block: Block<'a>,
    theme: &Theme,
    focused: bool,
    above: usize,
    below: usize,
) -> Block<'a> {
    let mut b = block;
    let mark = |glyph: &str, n: usize, top: bool| {
        let (edge, edge_style) = border_edge(theme, focused, top);
        Line::from(vec![
            Span::styled(
                format!(" {glyph} {n} more "),
                theme.on_border(theme.strong()),
            ),
            Span::styled(edge, edge_style),
        ])
        .right_aligned()
    };
    if above > 0 {
        b = b.title_top(mark(theme.g.up, above, true));
    }
    if below > 0 {
        b = b.title_bottom(mark(theme.g.down, below, false));
    }
    b
}

/// First visible row so the cursor stays near the middle (DESIGN.md §6).
pub fn scroll_offset(cursor: usize, len: usize, height: usize) -> usize {
    if len <= height || height == 0 {
        return 0;
    }
    let half = height / 2;
    cursor.saturating_sub(half).min(len - height)
}

/// '[ label ]' in the button styles.
pub fn button(theme: &Theme, label: &str, focused: bool, enabled: bool) -> Span<'static> {
    let style = match (enabled, focused) {
        (false, true) => theme.button_off().add_modifier(Modifier::REVERSED),
        (false, false) => theme.button_off(),
        (true, true) => theme.button_focus(),
        (true, false) => theme.button(),
    };
    Span::styled(format!("[ {label} ]"), style)
}

/// A dialog box over the screen: width min(64, w-4), centred; the screen
/// behind is dimmed and the dialog area cleared. Returns the inner area.
pub fn dialog(
    f: &mut Frame,
    area: Rect,
    theme: &Theme,
    title: impl Into<CleanText>,
    inner_rows: u16,
    danger: bool,
) -> Rect {
    dim(f.buffer_mut(), area);
    let w = 64.min(area.width.saturating_sub(4));
    let h = (inner_rows + 2).min(area.height);
    let r = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    f.render_widget(Clear, r);
    let mut b = pane(theme, title, None, true);
    if danger {
        b = b.border_style(theme.danger());
    }
    let inner = b.inner(r);
    f.render_widget(b, r);
    inner
}

/// Add DIM to every cell of an area.
pub fn dim(buf: &mut Buffer, area: Rect) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                let s = cell.style().add_modifier(Modifier::DIM);
                cell.set_style(s);
            }
        }
    }
}

/// The error block of DESIGN.md §8.10: full-body box, a centred block at
/// most 72 wide with the title, the cause, 'How to fix it' and bullets.
pub fn draw_error(
    f: &mut Frame,
    area: Rect,
    theme: &Theme,
    title: &CleanText,
    cause: &CleanText,
    fixes: &[CleanText],
) {
    draw_error_scrolled(f, area, theme, title, cause, fixes, 0);
}

/// The error block, scrolled by scroll rows when it is taller than the
/// body (DESIGN.md §8.10). Returns how many rows can be scrolled at most.
/// Content never touches the border: it keeps 2 cells inside the box.
pub fn draw_error_scrolled(
    f: &mut Frame,
    area: Rect,
    theme: &Theme,
    title: &CleanText,
    cause: &CleanText,
    fixes: &[CleanText],
    scroll: usize,
) -> usize {
    let inner = Block::default().borders(Borders::ALL).inner(area);
    let inner = Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_set(theme.border_set(false))
            .border_style(theme.border()),
        area,
    );
    let w = (inner.width as usize).min(72).saturating_sub(4).max(10);
    let mut lines = vec![Line::from(vec![
        Span::styled(theme.g.err.to_string(), theme.err()),
        Span::raw(" "),
        Span::styled(title.to_string(), theme.strong()),
    ])];
    lines.push(Line::default());
    lines.extend(wrap(cause, w, 0).into_iter().map(Line::raw));
    if !fixes.is_empty() {
        lines.push(Line::default());
        lines.push(Line::styled("How to fix it", theme.strong()));
        for fix in fixes {
            for (i, l) in wrap(fix, w.saturating_sub(2), 0).into_iter().enumerate() {
                let lead = if i == 0 {
                    format!("{} ", theme.g.dot)
                } else {
                    "  ".to_string()
                };
                lines.push(Line::raw(format!("{lead}{l}")));
            }
        }
    }
    let x = inner.x + (inner.width.saturating_sub(w as u16 + 4)) / 2 + 2;
    let top = inner.y + 3.min(inner.height.saturating_sub(lines.len() as u16));
    let room = inner.bottom().saturating_sub(top) as usize;
    let max = lines.len().saturating_sub(room);
    let scroll = scroll.min(max);
    let h = (lines.len() - scroll).min(room) as u16;
    if max > 0 {
        f.render_widget(
            more_marks(Block::default(), theme, scroll, max - scroll)
                .borders(Borders::ALL)
                .border_set(theme.border_set(false))
                .border_style(theme.border()),
            area,
        );
    }
    draw_lines(
        f,
        Rect::new(x, top, w as u16, h),
        lines
            .into_iter()
            .skip(scroll)
            .collect::<Vec<_>>()
            .into_iter()
            .take(h as usize)
            .collect(),
    );
    max
}

/// A path with $HOME shown as ~.
pub fn tilde(path: &std::path::Path) -> String {
    let s = path.display().to_string();
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home = std::path::Path::new(&home).display().to_string();
        if s == home {
            return "~".into();
        }
        if let Some(rest) = s.strip_prefix(&format!("{home}/")) {
            return format!("~/{rest}");
        }
    }
    s
}

/// A row of a list: the selected row is reversed across the full width
/// with the marker in column 1 when the pane has focus; without focus it
/// keeps only a bold marker.
pub fn list_row(
    theme: &Theme,
    selected: bool,
    focused: bool,
    mut spans: Vec<Span<'static>>,
    cells: usize,
) -> Line<'static> {
    let marker = if selected {
        Span::styled(
            format!("{} ", theme.g.sel),
            if focused {
                theme.strong()
            } else {
                theme.sel_unfocused()
            },
        )
    } else {
        Span::raw("  ")
    };
    spans.insert(0, marker);
    finish_row(theme, selected, focused, spans, cells)
}

/// A centred empty-state block (two or more lines) in an area.
pub fn draw_empty(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    let h = lines.len() as u16;
    let y = area.y + area.height.saturating_sub(h) / 2;
    draw_lines_centred(
        f,
        Rect::new(area.x, y, area.width, h.min(area.height)),
        lines,
    );
}

/// A style for a marker plus its glyph as a span.
pub fn marker(glyph: &str, style: Style) -> Span<'static> {
    Span::styled(glyph.to_string(), style)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Validation defect 4: a later part longer than a row wraps between its
    // words; the context line never breaks inside a word.
    #[test]
    fn a_long_later_part_never_breaks_inside_a_word() {
        let t = Theme::neutral();
        let long = "Git could not list these files here (for example there is no upstream or no main branch). The hints list on Home says why.";
        let parts = vec![
            vec![Span::raw(
                "Check this branch the way a pull request shows it.",
            )],
            vec![Span::raw(long)],
        ];
        let rows = context_rows(&context_parts(parts, &t, 100), 100);
        let text: Vec<String> = rows.iter().map(|l| l.to_string()).collect();
        // Every word of the part is whole in one row.
        let words: Vec<&str> = text.iter().flat_map(|r| r.split_whitespace()).collect();
        for w in long.split_whitespace() {
            assert!(words.contains(&w), "{w:?} broken: {text:?}");
        }
    }

    // DESIGN.md §4: help first; pairs drop from the right, help and esc back stay.
    #[test]
    fn hints_start_with_help_and_keep_back() {
        let t = Theme::neutral();
        let keys = [
            KeyId::Move,
            KeyId::Edit,
            KeyId::Run,
            KeyId::Presets,
            KeyId::Back,
            KeyId::Quit,
        ];
        let full = hint_line(&t, &keys, 200).to_string();
        assert!(full.starts_with("? help   ↑↓ move"), "{full}");
        assert!(full.ends_with("q quit"), "{full}");
        let narrow = hint_line(&t, &keys, 30).to_string();
        assert!(narrow.starts_with("? help"), "{narrow}");
        assert!(narrow.contains("esc back"), "{narrow}");
        assert!(!narrow.contains("q quit"), "{narrow}");
        assert!(width(&narrow) <= 30, "{narrow}");
    }

    // DESIGN.md §4 frame and the screen files: a pane title reads '┏━ Title ━…━ right ━┓', a scroll
    // mark '━ ↓ n more ━┛'; the words take no colour from the border (§2: default ink, and a
    // coloured cell is never BOLD), the border cells around them keep it.
    #[test]
    fn pane_titles_sit_between_border_cells_in_default_ink() {
        use ratatui::buffer::Buffer;
        use ratatui::style::Color;
        use ratatui::widgets::Widget;
        let t = Theme::neutral();
        let area = Rect::new(0, 0, 40, 4);
        let mut buf = Buffer::empty(area);
        pane_marks(
            pane(&t, "Commands", Some("3 saved".into()), true),
            &t,
            true,
            0,
            2,
        )
        .render(area, &mut buf);
        let row = |y: u16| (0..40).map(|x| buf[(x, y)].symbol()).collect::<String>();
        assert!(row(0).starts_with("┏━ Commands ━"), "{}", row(0));
        assert!(row(0).ends_with("━ 3 saved ━┓"), "{}", row(0));
        assert!(row(3).ends_with("━ ↓ 2 more ━┛"), "{}", row(3));
        assert_eq!(buf[(1, 0)].fg, Color::Cyan);
        for x in 3..11 {
            let c = &buf[(x, 0)];
            assert!(c.fg == Color::Reset, "title cell {x}: {c:?}");
        }
        let c = &buf[(30, 0)];
        assert!(
            c.fg == Color::Reset && !c.modifier.contains(Modifier::BOLD),
            "{c:?}"
        );
        assert_eq!(buf[(38, 0)].fg, Color::Cyan);
        // ASCII: the focused top border is '='.
        let a = Theme::new(false, true);
        let mut buf = Buffer::empty(area);
        pane(&a, "Commands", None, true).render(area, &mut buf);
        let top = (0..40).map(|x| buf[(x, 0)].symbol()).collect::<String>();
        assert!(top.starts_with("+= Commands ="), "{top}");
    }

    // DESIGN.md §6: a context line built from parts breaks only between whole parts; a later
    // part never splits over two rows (screen review #7: '…  · r' then 'resumes').
    #[test]
    fn context_parts_wrap_only_between_parts() {
        let t = Theme::neutral();
        let parts = vec![
            vec![Span::raw("a".repeat(60))],
            vec![Span::raw("r resumes")],
            vec![Span::raw("took 2m 03s")],
        ];
        let rows: Vec<String> = context_rows(&context_parts(parts, &t, 72), 72)
            .iter()
            .map(|l| l.to_string())
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[1].starts_with("r resumes"), "{rows:?}");
        assert!(rows[1].contains("took 2m 03s"), "{rows:?}");
        assert!(!rows.iter().any(|r| r.contains('\u{a0}')), "{rows:?}");
    }

    #[test]
    fn scroll_keeps_cursor_near_middle() {
        assert_eq!(scroll_offset(0, 50, 10), 0);
        assert_eq!(scroll_offset(20, 50, 10), 15);
        assert_eq!(scroll_offset(49, 50, 10), 40);
        assert_eq!(scroll_offset(3, 5, 10), 0);
    }
}
