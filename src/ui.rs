//! deepsec-tui interface — a three-step wizard over the App state machine.
//!
//! Design language (stark-technical, dark):
//! - one accent (cyan) for focus and the current wizard step
//! - green reserved exclusively for the launch action
//! - dim chrome; bold only for the selected row, brand, and active step
//! - rounded borders on modal surfaces, plain on the browse panes
//! - a persistent keycap footer; `?` for the full glossary anywhere

use crate::app::{App, Focus, MENU, Step};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph};

const ACCENT: Color = Color::Cyan;
const LAUNCH: Color = Color::LightGreen;
const DIM: Color = Color::DarkGray;

fn keycap(k: &str, label: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled("[".to_string(), Style::new().fg(DIM)),
        Span::styled(k.to_string(), Style::new().fg(ACCENT)),
        Span::styled("] ".to_string(), Style::new().fg(DIM)),
        Span::styled(format!("{label}  "), Style::new().fg(DIM)),
    ]
}

fn footer_line(app: &App) -> Line<'static> {
    let mut spans: Vec<Span> = Vec::new();
    if app.help_open() {
        spans.push(Span::styled(
            "any key closes".to_string(),
            Style::new().fg(DIM),
        ));
        return Line::from(spans);
    }
    if app.menu_open() {
        spans.extend(keycap("\u{2191}\u{2193}", "command"));
        spans.extend(keycap("\u{23ce}", "choose"));
        spans.extend(keycap("q", "quit"));
    } else if app.tuning_open() {
        if app.tuning_editing() {
            spans.extend(keycap("0-9", "type"));
            spans.extend(keycap("⏎", "set"));
            spans.extend(keycap("esc", "cancel"));
        } else {
            spans.extend(keycap("↑↓", "field"));
            spans.extend(keycap("←→", "value"));
            spans.extend(keycap("0", "∞"));
            spans.extend(keycap("d", "default"));
            spans.extend(keycap("tab", "go"));
            spans.extend(keycap("esc", "back"));
        }
    } else if !app.modal_rows().is_empty() {
        spans.extend(keycap("↑↓", "level"));
        spans.extend(keycap("⏎", "next"));
        spans.extend(keycap("esc", "back"));
    } else if app.filter_mode {
        spans.extend(keycap("⏎", "apply"));
        spans.extend(keycap("esc", "clear"));
    } else {
        spans.extend(keycap("↑↓", "move"));
        spans.extend(keycap("⏎", "select"));
        spans.extend(keycap("/", "filter"));
        spans.extend(keycap("esc", "back"));
        spans.extend(keycap("q", "quit"));
    }
    spans.push(Span::styled("? keys".to_string(), Style::new().fg(ACCENT)));
    Line::from(spans)
}

fn step_rail(app: &App) -> Line<'static> {
    if app.menu_open() {
        return Line::from(Span::styled(
            "\u{25cf} command".to_string(),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    }
    if app.export_mode {
        return Line::from(Span::styled(
            "\u{25cf} export".to_string(),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    }
    let step = app.step();
    let mk = |_n: &str, label: &str, state: Step| -> Vec<Span<'static>> {
        let (marker, style) = match (state == step, step > state) {
            (true, _) => ("●", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
            (false, true) => ("✓", Style::new().fg(DIM)),
            (false, false) => ("○", Style::new().fg(DIM)),
        };
        vec![
            Span::styled(format!("{marker} "), style),
            Span::styled(label.to_string(), style),
        ]
    };
    let mut spans = mk("1", "model", Step::Browse);
    spans.push(Span::styled("  ›  ".to_string(), Style::new().fg(DIM)));
    spans.extend(mk("2", "thinking", Step::Thinking));
    spans.push(Span::styled("  ›  ".to_string(), Style::new().fg(DIM)));
    spans.extend(mk("3", "run settings", Step::Tuning));
    Line::from(spans)
}

pub fn render(app: &App, frame: &mut Frame) {
    let [header, main, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    // brand + step rail
    if app.menu_open() {
        let area = frame.area();
        if let Some(m) = centered(area, 64, (MENU.len() as u16 + 3).min(area.height)) {
            render_menu(app, frame, m);
        }
        frame.render_widget(Paragraph::new(footer_line(app)), footer);
        return;
    }
    let brand = Line::from(vec![
        Span::styled(
            "deepsec-tui".to_string(),
            Style::new()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  pick · tune · launch".to_string(), Style::new().fg(DIM)),
    ]);
    let [brand_area, rail_area] =
        Layout::horizontal([Constraint::Length(28), Constraint::Min(1)]).areas(header);
    frame.render_widget(Paragraph::new(brand), brand_area);
    frame.render_widget(
        Paragraph::new(step_rail(app)).alignment(ratatui::layout::Alignment::Right),
        rail_area,
    );

    // filter / context line
    let ctx = if app.filter_mode {
        Line::from(vec![
            Span::styled("filter ".to_string(), Style::new().fg(DIM)),
            Span::styled(app.filter.clone(), Style::new().fg(Color::Yellow)),
            Span::styled("█".to_string(), Style::new().fg(Color::Yellow)),
        ])
    } else if !app.filter.is_empty() {
        Line::from(vec![
            Span::styled("filter ".to_string(), Style::new().fg(DIM)),
            Span::styled(app.filter.clone(), Style::new().fg(Color::Yellow)),
            Span::styled("  (esc clears)".to_string(), Style::new().fg(DIM)),
        ])
    } else {
        Line::from(Span::styled(
            format!(
                "{} models · ◆ = yours",
                app.providers.iter().map(|p| p.models.len()).sum::<usize>()
            ),
            Style::new().fg(DIM),
        ))
    };
    let ctx_line = Rect {
        x: header.x,
        y: header.y + 1,
        width: header.width,
        height: 1,
    };
    frame.render_widget(Paragraph::new(ctx), ctx_line);

    let [left, right] =
        Layout::horizontal([Constraint::Percentage(34), Constraint::Percentage(66)]).areas(main);

    render_providers(app, frame, left);
    render_models(app, frame, right);

    if !app.modal_rows().is_empty()
        && let Some(area) = centered(
            main,
            44,
            (app.modal_rows().len() as u16 + 2).min(main.height),
        )
    {
        render_thinking(app, frame, area);
    }
    if app.tuning_open() {
        let h = (app.tuning_rows().len() as u16 + 4).min(main.height);
        if let Some(area) = centered(main, 64, h) {
            render_tuning(app, frame, area);
        }
    }

    frame.render_widget(Paragraph::new(footer_line(app)), footer);

    if app.help_open() {
        let lines = help_lines(app);
        let h = (lines.len() as u16 + 2).min(main.height);
        if let Some(area) = centered(main, 56, h) {
            render_help(app, frame, area, lines);
        }
    }
}

fn centered(parent: Rect, width: u16, height: u16) -> Option<Rect> {
    if parent.width < width || parent.height < height {
        return None;
    }
    Some(Rect {
        x: parent.x + (parent.width - width) / 2,
        y: parent.y + (parent.height - height) / 2,
        width,
        height,
    })
}

fn selected_row_style() -> Style {
    Style::new()
        .bg(Color::DarkGray)
        .fg(Color::White)
        .add_modifier(Modifier::BOLD)
}

fn render_providers(app: &App, frame: &mut Frame, area: Rect) {
    let focused = app.focus == Focus::Providers && app.step() == Step::Browse;
    let visible = app.visible_provider_indices();
    let items: Vec<ListItem> = visible
        .iter()
        .map(|&i| {
            let p = &app.providers[i];
            let marker = if p.user_defined {
                Span::styled(" ◆".to_string(), Style::new().fg(Color::LightYellow))
            } else {
                Span::raw("")
            };
            ListItem::new(Line::from(vec![
                Span::raw(format!("{} ", p.name)),
                Span::styled(format!("({})", p.models.len()), Style::new().fg(DIM)),
                marker,
            ]))
        })
        .collect();
    let mut state = ListState::default();
    if let Some(pos) = visible.iter().position(|&i| i == app.provider_index()) {
        state.select(Some(pos));
    }
    let border = if focused { ACCENT } else { DIM };
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(border))
                    .title(Span::styled(" providers ", Style::new().fg(border))),
            )
            .highlight_style(selected_row_style())
            .highlight_symbol("❯ "),
        area,
        &mut state,
    );
}

fn render_models(app: &App, frame: &mut Frame, area: Rect) {
    let focused = app.focus == Focus::Models && app.step() == Step::Browse;
    let items: Vec<ListItem> = app
        .current_provider()
        .map(|p| {
            p.models
                .iter()
                .map(|m| {
                    let mut spans = vec![Span::raw(m.id().to_string())];
                    if let Some(name) = m.entry.name.as_deref()
                        && name != m.entry.id
                    {
                        spans.push(Span::styled(format!(" · {name}"), Style::new().fg(DIM)));
                    }
                    if m.is_reasoning() {
                        spans.push(Span::styled(
                            " ⋅R".to_string(),
                            Style::new().fg(Color::LightGreen),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut state = ListState::default();
    state.select(Some(app.model_index()));
    let title = app
        .current_provider()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "models".to_string());
    let border = if focused { ACCENT } else { DIM };
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(border))
                    .title(Span::styled(format!(" {title} "), Style::new().fg(border))),
            )
            .highlight_style(selected_row_style())
            .highlight_symbol("❯ "),
        area,
        &mut state,
    );
}

fn render_thinking(app: &App, frame: &mut Frame, area: Rect) {
    let rows = app.modal_rows();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|r| ListItem::new(Line::from(Span::raw(r.clone()))))
        .collect();
    let mut state = ListState::default();
    state.select(Some(app.modal_index()));
    frame.render_widget(Clear, area);
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(ACCENT))
                    .title(Span::styled(
                        format!(" thinking — {} ", app.modal_title()),
                        Style::new().fg(ACCENT),
                    )),
            )
            .highlight_style(selected_row_style())
            .highlight_symbol("❯ "),
        area,
        &mut state,
    );
}

fn render_tuning(app: &App, frame: &mut Frame, area: Rect) {
    let rows = app.tuning_rows();
    let idx = app.tuning_index();
    let editing = app.tuning_editing();
    let mut items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let label = if editing && i == idx {
                format!("{:<13}= {}█", r.label(), app.tuning_edit_buf())
            } else {
                format!("{:<13}= {}", r.label(), r.value_display())
            };
            ListItem::new(Line::from(label))
        })
        .collect();
    items.push(ListItem::new(Line::from(Span::styled(
        "▸ start deepsec".to_string(),
        Style::new().fg(LAUNCH).add_modifier(Modifier::BOLD),
    ))));
    let mut state = ListState::default();
    state.select(Some(idx));
    frame.render_widget(Clear, area);
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(ACCENT))
                    .title(Span::styled(
                        " run settings ".to_string(),
                        Style::new().fg(ACCENT),
                    )),
            )
            .highlight_style(selected_row_style())
            .highlight_symbol("❯ "),
        area,
        &mut state,
    );
    if let Some(r) = rows.get(idx) {
        let inner = Rect {
            x: area.x + 2,
            y: area.y + area.height.saturating_sub(2),
            width: area.width.saturating_sub(4),
            height: 1,
        };
        frame.render_widget(
            Paragraph::new(Span::styled(r.description(), Style::new().fg(DIM))),
            inner,
        );
    }
}

fn render_menu(app: &App, frame: &mut Frame, area: Rect) {
    let items: Vec<ListItem> = MENU
        .iter()
        .map(|(name, desc, _, _)| {
            ListItem::new(Line::from(vec![
                Span::raw(format!("{name:<12}")),
                Span::styled((*desc).to_string(), Style::new().fg(DIM)),
            ]))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(app.menu_index()));
    frame.render_widget(Clear, area);
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(ACCENT))
                    .title(Span::styled(" deepsec ", Style::new().fg(ACCENT))),
            )
            .highlight_style(selected_row_style())
            .highlight_symbol("\u{276f} "),
        area,
        &mut state,
    );
}

fn help_lines(app: &App) -> Vec<&'static str> {
    if app.export_mode {
        return vec![
            "\u{2191}/\u{2193}      select field",
            "\u{2190}/\u{2192}      cycle filter / format / severity",
            "type     edit the output path",
            "tab      jump to the start row",
            "esc      quit",
            "",
            "filter       all / true positives / + resolved",
            "format       json / md-dir (folder of markdown)",
            "min-severity only findings at/above it",
            "out          where to write (empty = stdout)",
        ];
    }
    if app.tuning_open() {
        vec![
            "↑/↓      select field",
            "←/→      change value · from default or 1, ← = ∞",
            "digits   start typing to edit the value",
            "0        infinity: no cap / one session / all files",
            "d        reset field to deepsec default",
            "tab      jump to the start row",
            "esc      back to thinking level",
            "",
            "concurrency  how many agents run at the same time",
            "batch-size   how many files each agent reviews",
            "limit        review at most N files (most severe first)",
            "min-severity only verdict findings at/above it (arrows cycle)",
            "max-cost-usd stop at a resumable point past this spend",
        ]
    } else if !app.modal_rows().is_empty() {
        vec![
            "↑/↓      choose thinking level",
            "⏎        next: run settings",
            "esc/←    back to model list",
        ]
    } else {
        vec![
            "↑/↓      move within list",
            "tab/→    jump to models pane",
            "⏎        select model",
            "/        type to filter",
            "esc      clear filter / back",
            "q        quit",
        ]
    }
}

fn render_help(_app: &App, frame: &mut Frame, area: Rect, lines: Vec<&'static str>) {
    let items: Vec<ListItem> = lines
        .iter()
        .map(|l| ListItem::new(Line::from(*l)))
        .collect();
    frame.render_widget(Clear, area);
    frame.render_widget(
        List::new(items).block(
            Block::new()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(ACCENT))
                .title(Span::styled(" keys ", Style::new().fg(ACCENT))),
        ),
        area,
    );
}
