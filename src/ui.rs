//! Ratatui rendering, kept thin over the App state machine.

use crate::app::{App, Focus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

pub fn render(app: &App, frame: &mut Frame) {
    let [header, main, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    let filter_line = if app.filter_mode {
        Line::from(vec![
            Span::styled("filter: ", Style::new().fg(Color::Yellow)),
            Span::raw(app.filter.clone()),
            Span::styled("█", Style::new().fg(Color::Yellow)),
        ])
    } else if app.filter.is_empty() {
        Line::from(Span::styled(
            "pi model picker — press / to filter",
            Style::new().fg(Color::DarkGray),
        ))
    } else {
        Line::from(vec![
            Span::styled("filter: ", Style::new().fg(Color::DarkGray)),
            Span::styled(app.filter.clone(), Style::new().fg(Color::Yellow)),
        ])
    };
    frame.render_widget(Paragraph::new(filter_line), header);

    let [left, right] =
        Layout::horizontal([Constraint::Percentage(34), Constraint::Percentage(66)]).areas(main);

    render_providers(app, frame, left);
    render_models(app, frame, right);

    if !app.modal_rows().is_empty()
        && let Some(area) = modal_area(main)
    {
        render_modal(app, frame, area);
    }
    if app.tuning_open()
        && let Some(area) = modal_area(main)
    {
        render_tuning(app, frame, area);
    }

    let hint = if app.tuning_open() {
        "↑/↓ field · ←→ or digits edit · 0 = ∞ · d default · Tab start · Esc back · ? keys"
    } else if app.modal_rows().is_empty() {
        "↑/↓ move · Tab/←→ switch pane · Enter select · / filter · Esc back · q quit · ? keys"
    } else {
        "↑/↓ level · Enter confirm · Esc back · ? keys"
    };
    frame.render_widget(
        Paragraph::new(Span::styled(hint, Style::new().fg(Color::DarkGray))),
        footer,
    );

    if app.help_open() {
        render_help(app, frame, main);
    }
}

fn pane_style(focused: bool) -> Style {
    if focused {
        Style::new().fg(Color::Cyan)
    } else {
        Style::new().fg(Color::DarkGray)
    }
}

fn render_providers(app: &App, frame: &mut Frame, area: Rect) {
    let focused =
        app.focus == Focus::Providers && app.modal_rows().is_empty() && !app.tuning_open();
    let visible = app.visible_provider_indices();
    let items: Vec<ListItem> = visible
        .iter()
        .map(|&i| {
            let p = &app.providers[i];
            let tag = if p.user_defined { " ◆" } else { "" };
            ListItem::new(Line::from(vec![
                Span::raw(format!("{} ({})", p.name, p.models.len())),
                Span::styled(tag, Style::new().fg(Color::LightYellow)),
            ]))
        })
        .collect();
    let mut state = ListState::default();
    if let Some(pos) = visible.iter().position(|&i| i == app.provider_index()) {
        state.select(Some(pos));
    }
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_style(pane_style(focused))
                    .title(" Providers "),
            )
            .highlight_style(
                Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
}

fn render_models(app: &App, frame: &mut Frame, area: Rect) {
    let focused = app.focus == Focus::Models && app.modal_rows().is_empty() && !app.tuning_open();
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
                        spans.push(Span::styled(
                            format!(" — {name}"),
                            Style::new().fg(Color::DarkGray),
                        ));
                    }
                    if m.is_reasoning() {
                        spans.push(Span::styled(" ⋅R", Style::new().fg(Color::LightGreen)));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut state = ListState::default();
    state.select(Some(app.model_index()));
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_style(pane_style(focused))
                    .title(format!(
                        " {} ",
                        app.current_provider()
                            .map(|p| p.name.as_str())
                            .unwrap_or("Models")
                    )),
            )
            .highlight_style(
                Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
}

fn help_lines(app: &App) -> Vec<&'static str> {
    if app.tuning_open() {
        vec![
            "↑/↓      select field",
            "←/→      change value · ← from default or 1 = ∞",
            "digits   start typing to edit the value",
            "0        infinity: no cap / one session / all files",
            "d        reset field to deepsec default",
            "Tab      jump to the start row",
            "Esc      cancel back to model list",
            "",
            "concurrency  how many agents run at the same time",
            "batch-size   how many files each agent reviews",
            "limit        review at most N files (most severe first)",
            "",
            "deepsec runs many short-lived agents — one per file",
            "group — instead of one long conversation.",
        ]
    } else if !app.modal_rows().is_empty() {
        vec![
            "↑/↓      choose thinking level",
            "Enter    confirm level",
            "Esc      back to model list",
        ]
    } else {
        vec![
            "↑/↓      move within list",
            "Tab/→    jump to models pane",
            "Enter    select model",
            "/        type to filter",
            "Esc      clear filter / quit",
            "q        quit",
        ]
    }
}

fn render_help(app: &App, frame: &mut Frame, area: Rect) {
    let lines = help_lines(app);
    let height = (lines.len() as u16 + 2).min(area.height);
    let width = 52u16.min(area.width);
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    let items: Vec<ListItem> = lines
        .iter()
        .map(|l| ListItem::new(Line::from(*l)))
        .collect();
    frame.render_widget(Clear, rect);
    frame.render_widget(
        List::new(items).block(
            Block::new()
                .borders(Borders::ALL)
                .border_style(Style::new().fg(Color::LightCyan))
                .title(" keys — any key closes "),
        ),
        rect,
    );
}

fn render_tuning(app: &App, frame: &mut Frame, area: Rect) {
    let rows = app.tuning_rows();
    if rows.is_empty() {
        return;
    }
    let idx = app.tuning_index();
    let editing = app.tuning_editing();
    let mut items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let val = if r.is_infinite() {
                r.infinite_display().to_string()
            } else if r.value == 0 {
                format!("—  (default: {})", r.default_display())
            } else {
                r.value.to_string()
            };
            let label = if editing && i == idx {
                format!("{}  =  {}█", r.label(), app.tuning_edit_buf())
            } else {
                format!("{}  =  {}", r.label(), val)
            };
            ListItem::new(Line::from(label))
        })
        .collect();
    items.push(ListItem::new(Line::from(
        "▸ start deepsec with these settings",
    )));
    let mut state = ListState::default();
    state.select(Some(idx));
    frame.render_widget(Clear, area);
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(Color::LightYellow))
                    .title(" run settings — each file group gets its own short-lived agent "),
            )
            .highlight_style(
                Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
    // description of the focused row, bottom line inside the box
    if let Some(r) = rows.get(idx) {
        let inner = Rect {
            x: area.x + 2,
            y: area.y + area.height.saturating_sub(2),
            width: area.width.saturating_sub(4),
            height: 1,
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                r.description(),
                Style::new().fg(Color::DarkGray),
            )),
            inner,
        );
    }
}

fn modal_area(parent: Rect) -> Option<Rect> {
    if parent.height < 8 || parent.width < 30 {
        return None;
    }
    let width = (parent.width * 3 / 5).clamp(30, parent.width);
    let height = (parent.height / 2).clamp(5, parent.height);
    Some(Rect {
        x: parent.x + (parent.width.saturating_sub(width)) / 2,
        y: parent.y + (parent.height.saturating_sub(height)) / 2,
        width,
        height,
    })
}

fn render_modal(app: &App, frame: &mut Frame, area: Rect) {
    let items: Vec<ListItem> = app
        .modal_rows()
        .iter()
        .map(|(pi, prov)| {
            let label = if pi == "(none)" || prov.is_empty() {
                pi.clone()
            } else {
                format!("{pi}  →  {prov}")
            };
            ListItem::new(Line::from(label))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(app.modal_index()));
    frame.render_widget(Clear, area);
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(Color::LightMagenta))
                    .title(format!(" thinking — {} ", app.modal_title())),
            )
            .highlight_style(
                Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            ),
        area,
        &mut state,
    );
}
