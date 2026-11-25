//! Model picker (DESIGN.md §8.3). The filter narrows models and providers,
//! shows a match count and an empty state; enter never picks a hidden row.

use std::cmp::Ordering;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use super::thinking::ThinkingScreen;
use crate::app::ctx::Ctx;
use crate::app::draft::{Draft, ModelChoice};
use crate::app::keys::{KeyId, apply_nav, nav};
use crate::app::screen::{Action, Screen};
use crate::config::Source;
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, pad, width, wrap};
use crate::ui::widgets::{
    Piece, draw_empty, draw_lines, filter_context, list_row_clean, pane, pane_marks, row_area,
    scroll_offset,
};

/// Column widths (DESIGN.md §8.3): display name 30 (wide only), the
/// thinking tag 11.
const NAME_W: usize = 30;
const TAG_W: usize = 11;

/// Where a provider comes from, as far as the Pi config tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// Built into Pi, unchanged.
    BuiltIn,
    /// Built into Pi; models.json adds or changes some of its models.
    Changed,
    /// Pi does not have it built in: the user added it in models.json.
    Added,
}

impl Origin {
    fn of(p: &crate::config::Provider) -> Origin {
        let user = |m: &crate::config::Model| m.source == Source::UserFile;
        if !p.builtin {
            Origin::Added
        } else if p.user_defined && p.models.iter().any(user) {
            Origin::Changed
        } else {
            Origin::BuiltIn
        }
    }
}

#[derive(Clone, Debug)]
struct Row {
    provider: String,
    /// Where the provider comes from (DESIGN.md §8.3).
    origin: Origin,
    /// Pi's default model (settings.json defaultProvider/defaultModel).
    pi_default: bool,
    id: String,
    name: Option<String>,
    display: String,
    thinking: bool,
    levels: Vec<String>,
    /// Pi's own list, with off and max, for the thinking step.
    pi_levels: Vec<String>,
}

impl Row {
    fn slug(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

pub struct ModelsScreen {
    draft: Draft,
    rows: Vec<Row>,
    cursor: usize,
    filter: String,
    typing: bool,
    page: usize,
}

/// Natural order: digit runs compare as numbers (model-2 before model-10).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n1 = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    n1.push(c);
                    x.next();
                }
                let mut n2 = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    n2.push(d);
                    y.next();
                }
                let (t1, t2) = (n1.trim_start_matches('0'), n2.trim_start_matches('0'));
                let o = t1.len().cmp(&t2.len()).then_with(|| t1.cmp(t2));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Smart case: an uppercase letter in the filter makes it case-sensitive.
pub fn smart_match(haystack: &str, filter: &str) -> bool {
    if filter.chars().any(char::is_uppercase) {
        haystack.contains(filter)
    } else {
        haystack.to_lowercase().contains(&filter.to_lowercase())
    }
}

impl ModelsScreen {
    pub fn new(draft: Draft, ctx: &Ctx) -> Self {
        let mut rows = Vec::new();
        let mut cursor = 0;
        let a = ctx.theme.ascii;
        if let Some(cfg) = ctx.config() {
            let pre = cfg.preselected();
            for (pi, p) in cfg.providers.iter().enumerate() {
                let mut models: Vec<(usize, &crate::config::Model)> =
                    p.models.iter().enumerate().collect();
                models.sort_by(|a, b| natural_cmp(&a.1.entry.id, &b.1.entry.id));
                let origin = Origin::of(p);
                for (mi, m) in models {
                    if pre == Some((pi, mi)) {
                        cursor = rows.len();
                    }
                    rows.push(Row {
                        provider: p.name.clone(),
                        origin,
                        pi_default: pre == Some((pi, mi)),
                        id: m.entry.id.clone(),
                        name: m.entry.name.clone(),
                        display: clean_line(m.display_name(), a).into_string(),
                        thinking: m.is_reasoning(),
                        levels: m
                            .thinking_levels()
                            .into_iter()
                            .filter(|l| *l != "off")
                            .map(String::from)
                            .collect(),
                        pi_levels: m.thinking_levels().into_iter().map(String::from).collect(),
                    });
                }
            }
        }
        // DESIGN.md §8.3: the cursor starts on the model chosen before (back
        // from a later step), else on the model of the last launch of this
        // command, else on Pi's default model, else on the first row.
        let last_used = ctx.presets_dir().ok().and_then(|dir| {
            let store = crate::presets::PresetStore::load(&dir).ok()?;
            let key = super::presets::last_used_key(ctx);
            let m = store
                .last_used(draft.command.name(), &key)?
                .settings
                .model
                .clone()?;
            Some((m.provider, m.id))
        });
        let want = draft
            .model
            .as_ref()
            .map(|m| (m.provider.clone(), m.id.clone()))
            .or(last_used);
        if let Some((prov, id)) = want
            && let Some(i) = rows.iter().position(|r| r.provider == prov && r.id == id)
        {
            cursor = i;
        }
        ModelsScreen {
            draft,
            rows,
            cursor,
            filter: String::new(),
            typing: false,
            page: 10,
        }
    }

    fn matches(&self, r: &Row) -> bool {
        self.filter.is_empty()
            || smart_match(&r.slug(), &self.filter)
            || smart_match(&r.display, &self.filter)
    }

    /// Indices of the rows the filter keeps.
    pub fn visible(&self) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|&i| self.matches(&self.rows[i]))
            .collect()
    }

    /// The model under the cursor, when it is visible.
    pub fn selected_slug(&self) -> Option<String> {
        self.visible()
            .contains(&self.cursor)
            .then(|| self.rows[self.cursor].slug())
    }

    fn snap_cursor(&mut self) {
        let vis = self.visible();
        if !vis.contains(&self.cursor)
            && let Some(&first) = vis.first()
        {
            self.cursor = first;
        }
    }

    fn move_cursor(&mut self, ev: &KeyEvent) {
        let vis = self.visible();
        let Some(n) = nav(ev) else { return };
        let pos = vis.iter().position(|&i| i == self.cursor).unwrap_or(0);
        if let Some(&i) = vis.get(apply_nav(pos, vis.len(), self.page, n)) {
            self.cursor = i;
        }
    }

    fn choose(&mut self, ctx: &Ctx) -> Action {
        if !self.visible().contains(&self.cursor) {
            return Action::None;
        }
        let r = &self.rows[self.cursor];
        let mut draft = self.draft.clone();
        draft.model = Some(ModelChoice {
            provider: r.provider.clone(),
            id: r.id.clone(),
            name: r.name.clone(),
        });
        // The provider pin follows the picked model.
        draft.sync_provider_pin(crate::app::launch::config_sets_ai_route(ctx));
        Action::Push(Box::new(ThinkingScreen::new(draft, &r.pi_levels, ctx)))
    }

    /// The list lines, the line of the cursor, and for each line the
    /// index of its provider heading.
    fn lines(&self, ctx: &Ctx, cells: usize) -> (Vec<Line<'static>>, usize, Vec<usize>) {
        let t = &ctx.theme;
        let a = t.ascii;
        let wide = ctx.wide();
        let mut out = Vec::new();
        let mut cur_line = 0;
        let mut heads = Vec::new();
        let mut head = 0;
        let mut provider = None;
        let name_w = if wide { NAME_W + 1 } else { 0 };
        // cells is the row area (b+1); the id starts at b+4.
        // ... and the last cell is the right padding.
        let id_w = cells.saturating_sub(3 + name_w + TAG_W + 2).max(8);
        let mark = " (your Pi default)";
        for i in self.visible() {
            let r = &self.rows[i];
            if provider != Some(&r.provider) {
                provider = Some(&r.provider);
                // Headings start at b+2; the provider name is fitted to
                // the room its origin tag leaves (DESIGN.md §4 clip rule).
                let tag = match r.origin {
                    Origin::Added => "   added by you in models.json",
                    Origin::Changed => "   built into Pi, changed in models.json",
                    Origin::BuiltIn => "",
                };
                let room = cells.saturating_sub(2 + width(tag)).max(8);
                let name = fit(&clean_line(&r.provider, a), room, Fit::Mid, t);
                let mut spans = vec![Span::raw(" "), Span::styled(name, t.head())];
                if !tag.is_empty() {
                    spans.push(Span::raw(tag));
                }
                head = out.len();
                heads.push(head);
                out.push(Line::from(spans));
            }
            if i == self.cursor {
                cur_line = out.len();
            }
            let id = clean_line(&r.id, a);
            let id_text = if r.pi_default {
                format!(
                    "{}{mark}",
                    fit(&id, id_w.saturating_sub(width(mark)).max(4), Fit::Mid, t)
                )
            } else {
                fit(&id, id_w, Fit::Mid, t)
            };
            let cl = |s: String| Piece::raw(clean_line(&s, a));
            let mut spans = vec![cl(pad(&id_text, id_w + 1, t))];
            if wide {
                spans.push(cl(pad(&r.display, name_w, t)));
            }
            let tag = if r.thinking {
                "thinking"
            } else {
                "no thinking"
            };
            spans.push(cl(pad(tag, TAG_W, t)));
            heads.push(head);
            out.push(list_row_clean(
                t,
                i == self.cursor,
                true,
                None,
                spans,
                cells,
            ));
        }
        (out, cur_line, heads)
    }

    /// Who the cost goes to with this model: the draft as the
    /// pick makes it (with the provider pin where it applies) and the same
    /// route and payer as the Review's paid block.
    fn cost_note(&self, r: &Row, ctx: &Ctx) -> String {
        use super::review::{Payer, other_provider_line, payer, route_for};
        let a = ctx.theme.ascii;
        let mut d = self.draft.clone();
        d.model = Some(ModelChoice {
            provider: r.provider.clone(),
            id: r.id.clone(),
            name: r.name.clone(),
        });
        d.sync_provider_pin(crate::app::launch::config_sets_ai_route(ctx));
        let route = route_for(&d, ctx);
        let mut note = match payer(&d, route.as_ref(), a) {
            Payer::Own(p) => format!("The cost goes to the {p} account in your Pi config."),
            Payer::GatewayModel => "The cost goes to your Vercel AI Gateway account.".into(),
            Payer::BaseUrl => {
                "The cost goes to the service at the Provider base URL you set.".into()
            }
            Payer::GatewayCopy(p) => format!(
                "deepsec sends it through Vercel AI Gateway, which bills it, not your {p} account."
            ),
            Payer::Decided(Some(why)) => {
                format!("Which account pays is decided by deepsec. {why}")
            }
            Payer::Decided(None) | Payer::Unnamed => {
                "Which account pays is decided by deepsec.".into()
            }
        };
        if let Some(l) = other_provider_line(&d, route.as_ref(), a) {
            note = format!("{note} {l}");
        }
        note
    }

    fn detail(&self, ctx: &Ctx, cells: usize) -> Vec<Line<'static>> {
        let t = &ctx.theme;
        let Some(r) = self
            .visible()
            .contains(&self.cursor)
            .then(|| &self.rows[self.cursor])
        else {
            // Empty-state text is never DIM (DESIGN.md §2).
            return vec![Line::raw("No model selected.")];
        };
        let a = t.ascii;
        let mut lines: Vec<Line<'static>> = wrap(&clean_line(&r.slug(), a), cells, 0)
            .into_iter()
            .map(|l| Line::styled(l, t.strong()))
            .collect();
        lines.push(Line::default());
        let mut field = |label: &str, value: String| {
            for (i, l) in wrap(&value, cells.saturating_sub(10), 0)
                .into_iter()
                .enumerate()
            {
                let lab = if i == 0 {
                    pad(label, 10, t)
                } else {
                    " ".repeat(10)
                };
                lines.push(Line::from(vec![Span::raw(lab), Span::raw(l)]));
            }
        };
        field("Name", r.display.clone());
        field(
            "Provider",
            format!(
                "{} {}",
                clean_line(&r.provider, a),
                match r.origin {
                    Origin::Added => "(yours, models.json)",
                    Origin::Changed => "(Pi built-in, changed in models.json)",
                    Origin::BuiltIn => "(Pi built-in)",
                }
            ),
        );
        let levels = if r.levels.is_empty() {
            "not supported; the level has no effect".to_string()
        } else {
            r.levels.join(", ")
        };
        field("Thinking", levels);
        lines.push(Line::default());
        let note = format!(
            "Runs {} with this model through Pi. {}",
            self.draft.command.name(),
            self.cost_note(r, ctx)
        );
        lines.extend(wrap(&note, cells, 0).into_iter().map(Line::raw));
        lines
    }
}

impl Screen for ModelsScreen {
    fn title(&self) -> String {
        "Model".into()
    }

    fn crumbs(&self) -> Vec<String> {
        vec![self.draft.command.name().into(), self.title()]
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.typing {
            return vec![KeyId::Keep, KeyId::Clear, KeyId::F1Help];
        }
        vec![
            KeyId::Move,
            KeyId::Choose,
            KeyId::Back,
            KeyId::Filter,
            KeyId::Quit,
        ]
    }

    fn typing(&self) -> bool {
        self.typing
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        match key {
            KeyId::Move => {
                self.move_cursor(ev);
                Action::None
            }
            KeyId::Choose => self.choose(ctx),
            KeyId::Filter => {
                self.typing = true;
                Action::None
            }
            KeyId::Back if !self.filter.is_empty() => {
                self.filter.clear();
                Action::None
            }
            KeyId::Back => Action::PopWith(Box::new(super::FlowBack(self.draft.clone()))),
            _ => Action::None,
        }
    }

    fn on_return(&mut self, value: Box<dyn std::any::Any>, _ctx: &Ctx) -> Action {
        if let Ok(back) = value.downcast::<super::FlowBack>() {
            self.draft = back.0;
        }
        Action::None
    }

    fn on_text(&mut self, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match ev.code {
            KeyCode::Esc => {
                self.filter.clear();
                self.typing = false;
            }
            KeyCode::Enter => self.typing = false,
            KeyCode::Backspace => {
                self.filter.pop();
                self.snap_cursor();
            }
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                self.move_cursor(ev)
            }
            KeyCode::Char(c) => {
                self.filter.push(c);
                self.snap_cursor();
            }
            _ => {}
        }
        Action::None
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let wide = ctx.wide();
        let list_area = if wide {
            Rect {
                width: area.width.saturating_sub(46),
                ..area
            }
        } else {
            area
        };
        let total = self.rows.len();
        let vis = self.visible().len();
        let right = if self.filter.is_empty() {
            format!("{total} models")
        } else {
            format!("{vis} of {total} match")
        };
        let block = pane(
            t,
            "Models from your Pi config",
            Some(clean_line(&right, t.ascii)),
            true,
        );
        let inner = block.inner(list_area);
        let h = inner.height as usize;
        self.page = h.max(1);
        if vis == 0 {
            f.render_widget(block, list_area);
            let msg = if total == 0 {
                vec![
                    Line::raw("Your Pi config lists no models."),
                    Line::raw("esc goes back."),
                ]
            } else {
                vec![
                    Line::raw(fit(
                        &format!("No models match \"{}\".", clean_line(&self.filter, t.ascii)),
                        inner.width as usize,
                        Fit::Mid,
                        t,
                    )),
                    Line::raw("esc clears the filter."),
                ]
            };
            draw_empty(f, inner, msg);
        } else {
            let rows = row_area(inner);
            let (lines, cur, heads) = self.lines(ctx, rows.width as usize);
            let off = scroll_offset(cur, lines.len(), h);
            let below = lines.len().saturating_sub(off + h);
            f.render_widget(pane_marks(block, t, true, off, below), list_area);
            // The first row of a scrolled list is the heading of the
            // provider its models belong to (screen review #14), unless that
            // row holds the cursor.
            let pin = off > 0 && heads[off] != off && cur != off;
            let mut shown: Vec<Line<'static>> = Vec::new();
            if pin {
                shown.push(lines[heads[off]].clone());
            }
            let skip = off + usize::from(pin);
            shown.extend(lines.into_iter().skip(skip).take(h - usize::from(pin)));
            draw_lines(f, rows, shown);
        }
        if wide {
            let r = Rect::new(
                list_area.right(),
                area.y,
                area.width - list_area.width,
                area.height,
            );
            let b = pane(t, "Selected model", None, false);
            let inner = b.inner(r);
            f.render_widget(b, r);
            let lines = self.detail(ctx, ctx.prose(inner.width as usize));
            draw_lines(
                f,
                inner,
                lines.into_iter().take(inner.height as usize).collect(),
            );
        }
    }

    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        if self.typing || !self.filter.is_empty() {
            let vis = self.visible().len();
            return filter_context(t, &self.filter, vis, self.rows.len(), "models");
        }
        if ctx.wide() {
            Line::raw("Pick the model that does the work. / filters the list.")
        } else {
            // Narrow: the full id of the selected model (it wraps).
            Line::raw(clean_line(&self.selected_slug().unwrap_or_default(), t.ascii).into_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(app: &mut crate::app::App, w: u16, h: u16) -> Vec<String> {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    // A list scrolled into a provider's models keeps that provider's
    // heading on the first row; an empty filter's 'No model selected.' is not DIM (screen review #14 and #15).
    #[test]
    fn scrolled_list_keeps_the_provider_heading() {
        use crate::app::ctx::PiState;
        use crate::config::{self, Baseline};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let models = |p: &str| {
            (0..30)
                .map(|i| serde_json::json!({"id": format!("{p}-model-{i}"), "name": format!("{p} {i}")}))
                .collect::<Vec<_>>()
        };
        let cfg = serde_json::json!({"providers": {
            "alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": models("alpha")},
            "beta": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": models("beta")}
        }});
        std::fs::write(dir.join("models.json"), cfg.to_string()).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            r#"{"defaultModel": "beta/beta-model-20"}"#,
        )
        .unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.agent_dir = dir.clone();
        ctx.pi = PiState::from_load(&dir, config::load(&dir, &Baseline::None));
        ctx.size = (80, 24);
        let draft = Draft::new(crate::deepsec::CommandId::Process);
        let screen = ModelsScreen::new(draft, &ctx);
        let mut app = crate::app::App::new(ctx, Box::new(screen));
        let rows = render(&mut app, 80, 24);
        assert!(
            rows.iter().any(|r| r.contains("beta-model-20")),
            "{}",
            rows.join("\n")
        );
        assert!(
            rows[2].contains("beta") && !rows[2].contains("beta-model"),
            "{}",
            rows.join("\n")
        );
        // Wide: a filter with no match leaves the detail box empty, in default ink.
        app.ctx.size = (120, 36);
        app.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('/'),
            crossterm::event::KeyModifiers::NONE,
        ));
        for c in "zzz".chars() {
            app.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char(c),
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 36)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        let found = (0..36).find_map(|y| {
            let row: String = (0..120).map(|x| buf[(x, y)].symbol()).collect();
            row.find("No model selected.")
                .map(|i| (row[..i].chars().count() as u16, y))
        });
        let (x, y) = found.expect("No model selected.");
        assert!(!buf[(x, y)].modifier.contains(ratatui::style::Modifier::DIM));
    }

    // The detail box names who the cost goes to by the Review's own
    // rule: the model's provider account where the pin applies, Vercel AI
    // Gateway for its own models, and 'decided by deepsec' for init and
    // setup and where the workspace config decides the route.
    #[test]
    fn detail_names_who_pays() {
        use crate::app::ctx::PiState;
        use crate::app::draft::GATEWAY;
        use crate::config::{self, Baseline};
        use crate::deepsec::CommandId;
        let tmp = tempfile::tempdir().unwrap();
        let agent = tmp.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(
            agent.join("models.json"),
            r#"{"providers": {
                "alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [{"id": "a1"}]},
                "vercel-ai-gateway": {"baseUrl": "http://y.invalid", "api": "openai-completions", "models": [{"id": "alpha/a1"}]}}}"#,
        )
        .unwrap();
        let ws = tmp.path().join("w");
        std::fs::create_dir_all(ws.join("data")).unwrap();
        std::fs::write(
            ws.join("deepsec.config.ts"),
            "export default { projects: [] }",
        )
        .unwrap();
        let ctx_with = |config: &str| {
            std::fs::write(ws.join("deepsec.config.ts"), config).unwrap();
            let mut ctx = Ctx::for_tests();
            ctx.pi = PiState::from_load(&agent, config::load(&agent, &Baseline::None));
            ctx.workspace = crate::workspace::discover_with_data_root(&ws, None).ok();
            ctx
        };
        let note = |cmd: CommandId, provider: &str, ctx: &Ctx| {
            let s = ModelsScreen::new(Draft::new(cmd), ctx);
            let r = s.rows.iter().find(|r| r.provider == provider).unwrap();
            s.cost_note(r, ctx)
        };
        let plain = ctx_with("export default { projects: [] }");
        assert_eq!(
            note(CommandId::Process, "alpha", &plain),
            "The cost goes to the alpha account in your Pi config."
        );
        assert_eq!(
            note(CommandId::Process, GATEWAY, &plain),
            "The cost goes to your Vercel AI Gateway account."
        );
        for cmd in [CommandId::Init, CommandId::Setup] {
            let n = note(cmd, "alpha", &plain);
            assert!(
                n.starts_with("Which account pays is decided by deepsec."),
                "{n}"
            );
        }
        let routed =
            ctx_with("import base from './base';\nexport default { ...base, projects: [] }");
        let n = note(CommandId::Process, "alpha", &routed);
        assert!(
            n.starts_with("Which account pays is decided by deepsec."),
            "{n}"
        );
        assert!(n.contains("deepsec.config.ts"), "{n}");
    }

    // Model ids sort naturally (-2 before -10; interface review F15).
    #[test]
    fn natural_sort() {
        let mut v = vec!["m-10", "m-2", "m-1", "m-1b"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["m-1", "m-1b", "m-2", "m-10"]);
    }

    // DESIGN.md §5: smart case.
    #[test]
    fn smart_case_filter() {
        assert!(smart_match("alpha/Sage-3", "sage"));
        assert!(!smart_match("alpha/sage-3", "Sage"));
        assert!(smart_match("alpha/Sage-3", "Sage"));
    }
}
