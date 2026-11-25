//! Presets (DESIGN.md §8.5, stale presets §8.11): load the last used
//! settings of this command in this workspace or a named preset into the
//! settings form, save the form as a named preset, rename and delete
//! presets. The store is crate::presets; its file is read and written off
//! the UI thread, and a file the store refuses (corrupt, newer version) is
//! shown as an error and never written.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};

use crate::app::ctx::Ctx;
use crate::app::draft::Draft;
use crate::app::input::{InputEvent, LineInput};
use crate::app::keys::{KeyId, apply_nav, horizontal, nav};
use crate::app::screen::{Action, Msg, Note, NoteKind, Screen};
use crate::deepsec::{self, CommandId, Kind, ModelUse, ThinkingLevel};
use crate::presets::{self, ModelRef, Overwrite, PresetError, PresetStore, Settings};
use crate::ui::clean::{CleanText, clean, clean_line};
use crate::ui::text::{Fit, fit, pad, width, wrap, wrap_path};
use crate::ui::theme::Theme;
use crate::ui::widgets::{
    button, dialog, draw_error, draw_lines, list_row, pane, pane_marks, scroll_offset,
};

/// DESIGN.md §4: the list box is 60 wide at 120 columns or more.
const LIST_W: u16 = 60;
/// DESIGN.md §8.5: labels in the detail box take at most 32 cells (the
/// column is sized to the labels shown; screen review 8).
const LABEL_W: usize = 32;
/// "Name  " in front of the dialog input.
const NAME_W: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Save,
    LastUsed,
    Named(String),
}

enum StoreState {
    Loading,
    Ready(PresetStore),
    Failed(PresetError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Input,
    /// Cancel / Keep it: the safe button, always first.
    Safe,
    /// Save preset / Rename / Replace / Delete.
    Act,
}

enum DialogKind {
    Save,
    Rename { old: String },
    Overwrite { name: String },
    Delete { name: String },
}

struct Dialog {
    kind: DialogKind,
    input: LineInput,
    focus: Focus,
    error: Option<String>,
}

impl Dialog {
    fn has_input(&self) -> bool {
        matches!(self.kind, DialogKind::Save | DialogKind::Rename { .. })
    }
    fn confirm(kind: DialogKind) -> Self {
        Dialog {
            kind,
            input: LineInput::default(),
            focus: Focus::Safe,
            error: None,
        }
    }
    fn named(kind: DialogKind, text: &str) -> Self {
        Dialog {
            kind,
            input: LineInput::new(text),
            focus: Focus::Input,
            error: None,
        }
    }
}

/// Result of reading the store (background job).
struct Loaded(Result<PresetStore, PresetError>);

enum Op {
    Save { name: String, overwrite: Overwrite },
    Rename { old: String, new: String },
    Delete { name: String },
}

/// Result of a write (background job): the store after the attempt.
struct Written {
    op: Op,
    store: PresetStore,
    result: Result<(), PresetError>,
}

pub struct PresetsScreen {
    /// What the form holds now.
    current: Settings,
    command: Option<CommandId>,
    /// Where presets.json lives; None when the store has no directory.
    dir: Option<PathBuf>,
    /// The key of 'last used' entries: this workspace.
    workspace: PathBuf,
    state: StoreState,
    cursor: usize,
    dialog: Option<Dialog>,
    /// A write is running; actions wait for it.
    pending: bool,
    page: usize,
}

impl PresetsScreen {
    /// Opened from the settings form with s. settings is what the form
    /// holds now (FormScreen::current_settings). To load a preset into the
    /// form, return Action::PopWith(Box::new(settings)) with a
    /// presets::Settings; the form applies it (FormScreen::apply_settings)
    /// and reports anything it could not apply.
    /// The store is read from ctx.presets_dir() (tests inject a temp dir).
    pub fn new(settings: Settings, ctx: &Ctx) -> Self {
        let dir = ctx.presets_dir();
        let command = CommandId::from_name(&settings.command);
        let (dir, state) = match dir {
            Ok(d) => (Some(d), StoreState::Loading),
            Err(e) => (None, StoreState::Failed(e)),
        };
        PresetsScreen {
            current: settings,
            command,
            dir,
            workspace: last_used_key(ctx),
            state,
            cursor: 0,
            dialog: None,
            pending: false,
            page: 10,
        }
    }

    fn store(&self) -> Option<&PresetStore> {
        match &self.state {
            StoreState::Ready(s) => Some(s),
            _ => None,
        }
    }

    fn cmd(&self) -> &str {
        &self.current.command
    }

    fn uses_model(&self) -> bool {
        self.command.is_some_and(|c| c.spec().model == ModelUse::Pi)
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::Save, Row::LastUsed];
        if let Some(s) = self.store() {
            rows.extend(
                s.list(self.cmd())
                    .into_iter()
                    .map(|p| Row::Named(p.name.clone())),
            );
        }
        rows
    }

    fn selected(&self) -> Row {
        let rows = self.rows();
        rows[self.cursor.min(rows.len() - 1)].clone()
    }

    fn named_count(&self) -> usize {
        self.store().map_or(0, |s| s.list(self.cmd()).len())
    }

    fn last_used(&self) -> Option<&presets::LastUsed> {
        self.store()?.last_used(self.cmd(), &self.workspace)
    }

    /// Settings of the selected row, to load or to show.
    fn row_settings(&self, row: &Row) -> Option<&Settings> {
        match row {
            Row::Save => Some(&self.current),
            Row::LastUsed => self.last_used().map(|l| &l.settings),
            Row::Named(n) => self.store()?.get(self.cmd(), n).map(|p| &p.settings),
        }
    }

    fn select_named(&mut self, name: &str) {
        if let Some(i) = self
            .rows()
            .iter()
            .position(|r| *r == Row::Named(name.into()))
        {
            self.cursor = i;
        }
    }

    /// Load saved settings: drop what no longer applies, say what was
    /// dropped (DESIGN.md §8.11 'Preset with stale fields'), hand the rest
    /// to the form.
    fn load(&self, row: &Row, ctx: &Ctx) -> Action {
        let a = ctx.theme.ascii;
        let Some(saved) = self.row_settings(row) else {
            return Action::note(format!(
                "Nothing saved here yet. The settings are saved each time you launch {}.",
                self.cmd()
            ));
        };
        let (settings, problems) = self.fit_settings(saved, ctx);
        let mut actions = Vec::new();
        if let (Row::Named(name), Some(store)) = (row, self.store()) {
            // The last-used time of a preset is a convenience: a failed
            // write here changes nothing the user relies on.
            let mut s = store.clone();
            let (cmd, name) = (self.cmd().to_string(), name.clone());
            actions.push(Action::spawn(move |_| {
                let _ = s.touch(&cmd, &name, presets::now_unix());
            }));
        }
        actions.push(Action::PopWith(Box::new(settings)));
        actions.push(if problems.is_empty() {
            match row {
                Row::Named(n) => Action::ok(format!("Loaded preset {}.", clean_line(n, a))),
                _ => Action::ok("Loaded your last settings."),
            }
        } else {
            // The whole warning must be readable at 80x24, so it pages (screen review 3).
            Action::NotePaged(Note {
                kind: NoteKind::Warn,
                text: problems.join(&format!("  {} ", ctx.theme.g.warn)),
            })
        });
        Action::Batch(actions)
    }

    /// The saved settings as the form can take them now, and one sentence
    /// per thing that was left out.
    fn fit_settings(&self, saved: &Settings, ctx: &Ctx) -> (Settings, Vec<String>) {
        let a = ctx.theme.ascii;
        let mut out = saved.clone();
        out.command = self.current.command.clone();
        let mut problems = Vec::new();
        if self.uses_model() {
            let find = |m: &ModelRef| {
                ctx.config().and_then(|c| {
                    c.providers
                        .iter()
                        .find(|p| p.name == m.provider)?
                        .models
                        .iter()
                        .find(|x| x.entry.id == m.id)
                })
            };
            let current_model = self.current.model.as_ref().map(slug);
            if let Some(m) = &saved.model
                && ctx.config().is_some()
                && find(m).is_none()
            {
                problems.push(format!(
                    "Model {} is no longer in your Pi config; kept {}.",
                    clean_line(&slug(m), a),
                    current_model
                        .as_deref()
                        .map_or("no model".to_string(), |s| clean_line(s, a).into_string())
                ));
                out.model = self.current.model.clone();
            }
            if let Some(level) = &saved.thinking {
                let model = out.model.as_ref();
                let offered = ThinkingLevel::parse(level).is_some()
                    && model
                        .and_then(find)
                        .is_none_or(|m| m.thinking_levels().contains(&level.as_str()));
                if !offered {
                    problems.push(format!(
                        "Thinking {} is not offered by {}; kept {}.",
                        clean_line(level, a),
                        model.map_or("deepsec".to_string(), |m| clean_line(&slug(m), a)
                            .into_string()),
                        self.current
                            .thinking
                            .as_deref()
                            .unwrap_or("deepsec default (xhigh)")
                    ));
                    out.thinking = self.current.thinking.clone();
                }
            }
        }
        let known: Vec<&str> = self
            .command
            .map(|c| c.spec().fields.iter().map(|f| f.id).collect())
            .unwrap_or_default();
        // Context and credential fields are never restored (deepsec::NOT_SAVED); the
        // form keeps its own values of them.
        let (kept, dropped) = presets::prune(deepsec::savable(&saved.values), &known);
        out.values = kept;
        if !dropped.is_empty() {
            let ids: Vec<String> = dropped
                .keys()
                .map(|k| clean_line(k, a).into_string())
                .collect();
            problems.push(if ids.len() == 1 {
                format!(
                    "1 saved setting no longer exists and was skipped: {}.",
                    ids[0]
                )
            } else {
                format!(
                    "{} saved settings no longer exist and were skipped: {}.",
                    ids.len(),
                    ids.join(", ")
                )
            });
        }
        (out, problems)
    }

    fn write(&mut self, op: Op) -> Action {
        let Some(store) = self.store() else {
            return Action::None;
        };
        let mut s = store.clone();
        let mut settings = self.current.clone();
        settings.values = deepsec::savable(&settings.values);
        let cmd = self.current.command.clone();
        self.pending = true;
        Action::spawn(move |r| {
            let now = presets::now_unix();
            let result = match &op {
                Op::Save { name, overwrite } => s.save_named(name, settings, *overwrite, now),
                Op::Rename { old, new } => s.rename(&cmd, old, new),
                Op::Delete { name } => s.delete(&cmd, name),
            };
            r.send(Written {
                op,
                store: s,
                result,
            });
        })
    }

    fn written(&mut self, w: Written, ctx: &Ctx) -> Action {
        let a = ctx.theme.ascii;
        self.pending = false;
        match (w.result, w.op) {
            (Ok(()), op) => {
                self.state = StoreState::Ready(w.store);
                self.dialog = None;
                match op {
                    Op::Save { name, .. } => {
                        self.select_named(&name);
                        Action::ok(format!("Saved preset {}.", clean_line(&name, a)))
                    }
                    Op::Rename { old, new } => {
                        self.select_named(&new);
                        Action::ok(format!(
                            "Renamed preset {} to {}.",
                            clean_line(&old, a),
                            clean_line(&new, a)
                        ))
                    }
                    Op::Delete { name } => {
                        self.cursor = self.cursor.min(self.rows().len() - 1);
                        Action::ok(format!("Deleted preset {}.", clean_line(&name, a)))
                    }
                }
            }
            (Err(PresetError::DuplicateName { .. }), Op::Save { name, .. }) => {
                self.dialog = Some(Dialog::confirm(DialogKind::Overwrite { name }));
                Action::None
            }
            (Err(PresetError::DuplicateName { .. }), Op::Rename { new, .. }) => {
                if let Some(d) = &mut self.dialog {
                    d.error = Some(format!(
                        "A preset named {} already exists.",
                        clean_line(&new, a)
                    ));
                    d.focus = Focus::Input;
                }
                Action::None
            }
            (Err(PresetError::InvalidName), _) => {
                if let Some(d) = &mut self.dialog {
                    d.error = Some("Give the preset a name.".into());
                    d.focus = Focus::Input;
                }
                Action::None
            }
            (Err(e @ (PresetError::Corrupt { .. } | PresetError::TooNew { .. })), _) => {
                // The file changed on disk meanwhile: show it, write nothing more.
                self.dialog = None;
                self.state = StoreState::Failed(e);
                Action::err("Nothing was saved: the presets file changed and cannot be read now.")
            }
            (Err(e), _) => {
                self.dialog = None;
                let dir = self
                    .dir
                    .as_deref()
                    .map(|d| clean_line(&d.display().to_string(), a).into_string())
                    .unwrap_or_default();
                Action::err(format!(
                    "Nothing was saved: {}. Check that you can write to {dir}.",
                    clean_line(&e.to_string(), a)
                ))
            }
        }
    }

    fn submit_name(&mut self) -> Action {
        let Some(d) = &mut self.dialog else {
            return Action::None;
        };
        let name = d.input.text().trim().to_string();
        if name.is_empty() {
            d.error = Some("Give the preset a name.".into());
            d.focus = Focus::Input;
            return Action::None;
        }
        match &d.kind {
            DialogKind::Save => self.write(Op::Save {
                name,
                overwrite: Overwrite::No,
            }),
            DialogKind::Rename { old } if *old == name => {
                self.dialog = None;
                Action::note("The name did not change.")
            }
            DialogKind::Rename { old } => {
                let old = old.clone();
                self.write(Op::Rename { old, new: name })
            }
            _ => Action::None,
        }
    }

    fn press(&mut self) -> Action {
        let Some(d) = &self.dialog else {
            return Action::None;
        };
        if self.pending {
            return Action::None;
        }
        match (d.focus, &d.kind) {
            (Focus::Safe, _) => {
                self.dialog = None;
                Action::None
            }
            (Focus::Input, _) => self.submit_name(),
            (Focus::Act, DialogKind::Save | DialogKind::Rename { .. }) => self.submit_name(),
            (Focus::Act, DialogKind::Overwrite { name }) => {
                let name = name.clone();
                self.write(Op::Save {
                    name,
                    overwrite: Overwrite::Yes,
                })
            }
            (Focus::Act, DialogKind::Delete { name }) => {
                let name = name.clone();
                self.write(Op::Delete { name })
            }
        }
    }

    fn move_focus(&mut self, step: i32) {
        let Some(d) = &mut self.dialog else { return };
        let order: &[Focus] = if d.has_input() {
            &[Focus::Input, Focus::Safe, Focus::Act]
        } else {
            &[Focus::Safe, Focus::Act]
        };
        let i = order.iter().position(|f| *f == d.focus).unwrap_or(0) as i32;
        let n = order.len() as i32;
        d.focus = order[((i + step).rem_euclid(n)) as usize];
    }

    // ---- drawing ----

    fn list_lines(&self, ctx: &Ctx, cells: usize) -> Vec<Line<'static>> {
        let t = &ctx.theme;
        let now = presets::now_unix();
        let mut out = Vec::new();
        for (i, row) in self.rows().iter().enumerate() {
            let (label, right) = match row {
                Row::Save => (
                    "+ Save the current settings as a preset".to_string(),
                    String::new(),
                ),
                Row::LastUsed => (
                    "Last used settings".to_string(),
                    self.last_used()
                        .map_or("none yet".to_string(), |l| date_text(l.used_at, now, true)),
                ),
                Row::Named(n) => {
                    let at = self
                        .store()
                        .and_then(|s| s.get(self.cmd(), n))
                        .map_or(0, |p| p.last_used_at);
                    (
                        clean_line(n, t.ascii).into_string(),
                        date_text(at, now, false),
                    )
                }
            };
            // marker (2) + blank + label + gap (2) + date + blank
            let rw = width(&right);
            let label_w = cells.saturating_sub(2 + 1 + 2 + rw + 1);
            let spans = vec![
                Span::raw(" "),
                Span::raw(pad(&fit(&label, label_w, Fit::End, t), label_w, t)),
                Span::raw("  "),
                Span::raw(right),
                Span::raw(" "),
            ];
            out.push(list_row(t, i == self.cursor, true, spans, cells));
        }
        if self.store().is_some() && self.named_count() == 0 {
            out.push(Line::default());
            let text = format!(
                "No presets for {} yet. enter on the first row saves one.",
                self.cmd()
            );
            for l in wrap(&text, cells.saturating_sub(4).max(1), 0) {
                out.push(Line::raw(format!("    {l}")));
            }
        }
        out
    }

    fn detail_lines(&self, ctx: &Ctx, cells: usize) -> Vec<Line<'static>> {
        let t = &ctx.theme;
        let row = self.selected();
        let mut out: Vec<Line<'static>> = Vec::new();
        let para = |out: &mut Vec<Line<'static>>, text: &str| {
            out.extend(wrap(text, cells, 0).into_iter().map(Line::raw));
        };
        match &row {
            Row::Save => {
                // The real file (XDG_CONFIG_HOME is honoured; validation D8).
                // The path is on rows of its own, broken after a '/'
                // (validation 2 defect 8).
                let saves =
                    "Saves the model, the thinking level and every changed setting under a name.";
                match &self.dir {
                    Some(d) => {
                        para(
                            &mut out,
                            &format!("{saves} Presets live in this file, never in the workspace:"),
                        );
                        let file =
                            clean_line(&d.join(presets::FILE_NAME).display().to_string(), t.ascii);
                        out.extend(wrap_path(&file, cells).into_iter().map(Line::raw));
                    }
                    None => para(
                        &mut out,
                        &format!(
                            "{saves} Presets live in the user config folder, never in the workspace."
                        ),
                    ),
                }
                out.push(Line::default());
            }
            Row::LastUsed if self.last_used().is_none() => {
                para(
                    &mut out,
                    &format!(
                        "No settings saved for {} in this workspace yet. They are saved for you each time you launch {}.",
                        self.cmd(),
                        self.cmd()
                    ),
                );
                return out;
            }
            Row::LastUsed => {}
            Row::Named(n) => {
                out.extend(
                    wrap(&clean_line(n, t.ascii), cells, 0)
                        .into_iter()
                        .map(|l| Line::styled(l, t.strong())),
                );
            }
        }
        if let Some(s) = self.row_settings(&row) {
            out.extend(self.settings_lines(s, t, cells));
        }
        out
    }

    fn settings_lines(&self, s: &Settings, t: &Theme, cells: usize) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut kv = |label: &str, value: &str| pairs.push((label.to_string(), value.to_string()));
        if self.uses_model() {
            let model = s
                .model
                .as_ref()
                .map_or("not saved (keeps the current model)".to_string(), |m| {
                    clean_line(&slug(m), t.ascii).into_string()
                });
            kv("Model", &model);
            let level = s
                .thinking
                .as_deref()
                .map_or("deepsec default (xhigh)".to_string(), |l| {
                    clean_line(l, t.ascii).into_string()
                });
            kv("Thinking level", &level);
        }
        let mut held_back = Vec::new();
        for (id, v) in &s.values {
            if deepsec::not_saved(id).is_some() {
                // Only the form's own values reach here (the file never holds them).
                held_back.push(
                    self.command
                        .and_then(|c| c.spec().field(id))
                        .map_or(id.as_str(), |f| f.label),
                );
                continue;
            }
            match self.command.and_then(|c| c.spec().field(id)) {
                Some(f) if f.kind == Kind::Toggle && v == "true" => kv(f.label, "on"),
                Some(f) => kv(f.label, &clean(v, t.ascii)),
                None => kv(
                    &clean_line(id, t.ascii),
                    "no longer exists; skipped when loaded",
                ),
            }
        }
        // The label column is as wide as the longest label
        // plus a gap (at most LABEL_W, and at most half the box), so values
        // get the rest. A value with a word wider than its column goes on
        // rows of its own, indented, instead of splitting inside the word (screen review 8).
        let label_w = pairs
            .iter()
            .map(|(l, _)| width(l) + 2)
            .max()
            .unwrap_or(0)
            .min(LABEL_W)
            .min(cells / 2)
            .max(1);
        let value_w = cells.saturating_sub(label_w).max(1);
        for (label, value) in pairs {
            let fits = value.split_whitespace().all(|w| width(w) <= value_w);
            if fits {
                let label = pad(&label, label_w, t);
                for (i, l) in wrap(&value, value_w, 0).into_iter().enumerate() {
                    if i == 0 {
                        out.push(Line::raw(format!("{label}{l}")));
                    } else {
                        out.push(Line::raw(format!("{}{l}", " ".repeat(label_w))));
                    }
                }
            } else {
                out.push(Line::raw(label));
                for l in wrap(&value, cells.saturating_sub(2).max(1), 0) {
                    out.push(Line::raw(format!("  {l}")));
                }
            }
        }
        out.push(Line::raw("Everything else: deepsec default."));
        if !held_back.is_empty() {
            let text = format!(
                "Never saved (project, run or secret values): {}.",
                held_back.join(", ")
            );
            out.extend(wrap(&text, cells.max(1), 0).into_iter().map(Line::raw));
        }
        out
    }

    fn draw_dialog(&self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let Some(d) = &self.dialog else { return };
        let t = &ctx.theme;
        let a = t.ascii;
        let w = (64.min(area.width.saturating_sub(4)) as usize).saturating_sub(4);
        let (title, text, safe, act, danger) = match &d.kind {
            DialogKind::Save => {
                let n = deepsec::savable(&self.current.values).len();
                let what = if self.uses_model() {
                    format!("the model, the thinking level and {n} changed settings")
                } else {
                    format!("{n} changed settings")
                };
                (
                    "Save as preset".to_string(),
                    format!("Saves {what} for {}.", self.cmd()),
                    "Cancel",
                    "Save preset",
                    false,
                )
            }
            DialogKind::Rename { old } => (
                "Rename preset".to_string(),
                format!("A new name for the preset {}.", clean_line(old, a)),
                "Cancel",
                "Rename",
                false,
            ),
            DialogKind::Overwrite { name } => (
                "Replace preset?".to_string(),
                format!(
                    "A preset named {} already exists for {}. Replace it with the current settings? This cannot be undone.",
                    clean_line(name, a),
                    self.cmd()
                ),
                "Keep it",
                "Replace",
                true,
            ),
            DialogKind::Delete { name } => (
                "Delete preset?".to_string(),
                format!(
                    "Delete the preset {}? This cannot be undone.",
                    clean_line(name, a)
                ),
                "Keep it",
                "Delete",
                true,
            ),
        };
        let mut lines = vec![Line::default()];
        lines.extend(wrap(&text, w.max(1), 0).into_iter().map(Line::raw));
        lines.push(Line::default());
        let mut input_row = None;
        let input_w = w.saturating_sub(NAME_W + 1).max(1);
        if d.has_input() {
            input_row = Some(lines.len());
            // Drawn clean; the input keeps the typed bytes (closure review F19).
            let (shown, _) = d.input.view_clean(input_w, t.ascii);
            lines.push(Line::from(vec![
                Span::raw(pad("Name", NAME_W, t)),
                Span::styled(shown, t.input()),
            ]));
            match &d.error {
                Some(e) => {
                    for (i, l) in wrap(e, w.saturating_sub(2).max(1), 0)
                        .into_iter()
                        .enumerate()
                    {
                        lines.push(Line::from(vec![
                            if i == 0 {
                                Span::styled(t.g.err.to_string(), t.err())
                            } else {
                                Span::raw(" ")
                            },
                            Span::styled(format!(" {l}"), t.strong()),
                        ]));
                    }
                }
                None => lines.push(Line::default()),
            }
        }
        lines.push(Line::default());
        lines.push(Line::from(vec![
            button(t, safe, d.focus == Focus::Safe, true),
            Span::raw("   "),
            button(t, act, d.focus == Focus::Act, true),
        ]));
        let inner = dialog(
            f,
            area,
            t,
            clean_line(&title, t.ascii),
            lines.len() as u16,
            danger,
        );
        if let Some(row) = input_row
            && d.focus == Focus::Input
            && (row as u16) < inner.height
        {
            let (_, x) = d.input.view_clean(input_w, t.ascii);
            f.set_cursor_position(Position::new(
                inner.x + (NAME_W + x) as u16,
                inner.y + row as u16,
            ));
        }
        draw_lines(f, inner, lines);
    }
}

impl Screen for PresetsScreen {
    fn title(&self) -> String {
        "Presets".into()
    }

    fn heading(&self) -> String {
        format!("Presets for {}", self.cmd())
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.typing() {
            // DESIGN.md §5: a dialog input's type-mode hints; dialogs have no help.
            return vec![KeyId::Save, KeyId::Cancel];
        }
        if self.dialog.is_some() {
            return vec![KeyId::Buttons, KeyId::Press, KeyId::Back];
        }
        if self.store().is_none() {
            return vec![KeyId::Back, KeyId::Quit];
        }
        let mut k = vec![KeyId::Move, KeyId::Load, KeyId::Back, KeyId::Remove];
        if matches!(self.selected(), Row::Named(_)) {
            k.push(KeyId::Rename);
        }
        k.push(KeyId::Quit);
        k
    }

    fn typing(&self) -> bool {
        self.dialog
            .as_ref()
            .is_some_and(|d| d.focus == Focus::Input)
    }

    /// DESIGN.md §5: no help in a dialog.
    fn help_available(&self) -> bool {
        self.dialog.is_none()
    }

    fn on_text(&mut self, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        let Some(d) = &mut self.dialog else {
            return Action::None;
        };
        match ev.code {
            KeyCode::Tab => {
                d.focus = Focus::Safe;
                return Action::None;
            }
            KeyCode::BackTab => {
                d.focus = Focus::Act;
                return Action::None;
            }
            _ => {}
        }
        match d.input.handle(ev) {
            InputEvent::Submit if !self.pending => self.submit_name(),
            InputEvent::Cancel => {
                self.dialog = None;
                Action::None
            }
            InputEvent::Edited => {
                d.error = None;
                Action::None
            }
            _ => Action::None,
        }
    }

    fn on_quit(&mut self, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        // DESIGN.md §5: ctrl+c while typing cancels typing, it never quits.
        if self.typing() && crate::app::keys::is_ctrl_c(ev) {
            self.dialog = None;
            return Action::None;
        }
        Action::Quit(crate::app::QUIT_CODE)
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        if self.dialog.is_some() {
            return match key {
                KeyId::Buttons => {
                    self.move_focus(horizontal(ev));
                    Action::None
                }
                KeyId::Press => self.press(),
                KeyId::Back => {
                    self.dialog = None;
                    Action::None
                }
                _ => Action::None,
            };
        }
        match key {
            KeyId::Back => Action::Pop,
            KeyId::Move => {
                if let Some(n) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, self.rows().len(), self.page, n);
                }
                Action::None
            }
            _ if self.pending || self.store().is_none() => Action::None,
            KeyId::Load => match self.selected() {
                Row::Save => {
                    self.dialog = Some(Dialog::named(DialogKind::Save, ""));
                    Action::None
                }
                row => self.load(&row, ctx),
            },
            KeyId::Remove => match self.selected() {
                Row::Named(name) => {
                    self.dialog = Some(Dialog::confirm(DialogKind::Delete { name }));
                    Action::None
                }
                _ => Action::note("This row cannot be deleted."),
            },
            KeyId::Rename => match self.selected() {
                Row::Named(old) => {
                    // The input starts from the name as drawn: text read
                    // from the file never reaches the screen uncleaned.
                    let text = clean_line(&old, ctx.theme.ascii).into_string();
                    self.dialog = Some(Dialog::named(DialogKind::Rename { old }, &text));
                    Action::None
                }
                _ => Action::None,
            },
            _ => Action::None,
        }
    }

    fn on_enter(&mut self, _ctx: &Ctx) -> Action {
        let Some(dir) = self.dir.clone() else {
            return Action::None;
        };
        Action::spawn(move |r| {
            r.send(Loaded(PresetStore::load(&dir).map(scrub)));
        })
    }

    fn on_message(&mut self, msg: Msg, ctx: &Ctx) -> Action {
        let msg = match msg.downcast::<Loaded>() {
            Ok(l) => {
                self.state = match l.0 {
                    Ok(s) => StoreState::Ready(s),
                    Err(e) => StoreState::Failed(e),
                };
                // DESIGN.md §8.5: the cursor starts on the last used settings.
                self.cursor = usize::from(self.last_used().is_some());
                return Action::None;
            }
            Err(m) => m,
        };
        match msg.downcast::<Written>() {
            Ok(w) => self.written(*w, ctx),
            Err(_) => Action::None,
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        match &self.state {
            StoreState::Failed(e) => {
                let (title, cause, fixes) = error_view(e, t.ascii);
                let fixes: Vec<CleanText> = fixes.iter().map(|x| clean_line(x, t.ascii)).collect();
                draw_error(f, area, t, &title.into(), &clean(&cause, t.ascii), &fixes);
                return;
            }
            StoreState::Loading => {
                f.render_widget(pane(t, "", None, true), area);
                return;
            }
            StoreState::Ready(_) => {}
        }
        let wide = ctx.wide();
        let lines = self.list_lines(ctx, area.width.saturating_sub(2) as usize);
        let (list_r, detail_r) = if wide {
            let l = Rect::new(area.x, area.y, LIST_W, area.height);
            (
                l,
                Rect::new(l.right(), area.y, area.width - LIST_W, area.height),
            )
        } else {
            let h = (lines.len() as u16 + 3)
                .min(area.height / 2)
                .max(5.min(area.height));
            let l = Rect::new(area.x, area.y, area.width, h);
            (
                l,
                Rect::new(area.x, l.bottom(), area.width, area.height - h),
            )
        };
        // The list rows start at the border: '›' sits in column b+1.
        let inner = Rect::new(
            list_r.x + 1,
            list_r.y + 1,
            list_r.width.saturating_sub(2),
            list_r.height.saturating_sub(2),
        );
        let lines = if wide {
            self.list_lines(ctx, inner.width as usize)
        } else {
            lines
        };
        let h = inner.height as usize;
        self.page = h.max(1);
        let off = scroll_offset(self.cursor, lines.len(), h);
        let below = lines.len().saturating_sub(off + h);
        let n = self.named_count();
        let right = if off > 0 || below > 0 {
            None
        } else {
            Some(format!("{n} saved"))
        };
        // The header names the screen ('Presets for <cmd>').
        let block = pane(
            t,
            "",
            right.as_deref().map(|r| clean_line(r, t.ascii)),
            self.dialog.is_none(),
        );
        f.render_widget(
            pane_marks(block, t, self.dialog.is_none(), off, below),
            list_r,
        );
        draw_lines(
            f,
            inner,
            lines.into_iter().skip(off).take(h).collect::<Vec<_>>(),
        );
        if detail_r.height >= 3 {
            let b = pane(t, "What it sets", None, false);
            let di = b.inner(detail_r);
            f.render_widget(b, detail_r);
            let mut d = self.detail_lines(ctx, di.width as usize);
            if d.len() > di.height as usize && di.height > 0 {
                // Values wrap, never cut: say that more follows.
                d.truncate(di.height as usize - 1);
                d.push(Line::styled(
                    format!("{} more in the preset", t.g.down),
                    t.strong(),
                ));
            }
            draw_lines(f, di, d);
        }
        if self.dialog.is_some() {
            self.draw_dialog(f, area, ctx);
        }
    }

    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        match (&self.state, &self.dialog) {
            (StoreState::Loading, _) => Line::raw("Reading the presets file."),
            (StoreState::Failed(_), _) => Line::raw(
                "esc goes back to the settings. Nothing is saved while the file cannot be read.",
            ),
            (_, Some(d)) if d.has_input() => {
                Line::raw("Type a name, then enter. tab moves to the buttons; esc cancels.")
            }
            (_, Some(_)) => Line::default(),
            _ => match self.selected() {
                // The save row and an empty last-used row explain
                // themselves in the detail box; a named preset's name is
                // its row and the detail title, and enter is hinted.
                Row::LastUsed if self.last_used().is_some() => Line::raw(format!(
                    "Your settings from the last {} run. Saved for you after every launch.",
                    self.cmd()
                )),
                Row::Save | Row::LastUsed | Row::Named(_) => Line::default(),
            },
        }
    }
}

/// provider/id
fn slug(m: &ModelRef) -> String {
    format!("{}/{}", m.provider, m.id)
}

/// Title, cause and fixes for a store that cannot be used (DESIGN.md §8.10:
/// errors name the cause and the fix). Text from the file system is cleaned.
fn error_view(e: &PresetError, ascii: bool) -> (&'static str, String, Vec<String>) {
    let c = |s: &str| clean_line(s, ascii).into_string();
    let path = |p: &Path| c(&p.display().to_string());
    match e {
        PresetError::NoConfigDir => (
            "No folder for presets",
            "Presets live in $XDG_CONFIG_HOME/deepsec-tui/presets.json, else ~/.config/deepsec-tui/presets.json, and neither XDG_CONFIG_HOME nor HOME is an absolute folder (a relative value is not used).".into(),
            vec!["Set HOME to an absolute folder, or XDG_CONFIG_HOME to an absolute folder, then start deepsec-tui again.".into()],
        ),
        PresetError::Corrupt { path: p, detail } => (
            "The presets file cannot be read",
            format!(
                "{} is not a valid presets file ({}). It was left as it is, and nothing is saved while it cannot be read.",
                path(p),
                c(detail)
            ),
            vec![
                "Fix the file in an editor, or move it away; deepsec-tui then starts a new one.".into(),
                "esc goes back to the settings.".into(),
            ],
        ),
        PresetError::TooNew { path: p, version } => (
            "The presets file is from a newer deepsec-tui",
            format!(
                "{} has format version {version}; this deepsec-tui reads version {}. It was left as it is.",
                path(p),
                presets::FORMAT_VERSION
            ),
            vec![
                "Update deepsec-tui.".into(),
                "Or move the file away to start a new one here.".into(),
            ],
        ),
        PresetError::Io { op, path: p, source } => (
            "The presets file cannot be read",
            format!("Could not {op} {}: {}.", path(p), c(&source.to_string())),
            vec!["Check that you can read and write this file and its folder.".into()],
        ),
        other => (
            "The presets cannot be used",
            c(&other.to_string()),
            Vec::new(),
        ),
    }
}

/// 'Nov 24 13:15' (with time) or 'Nov 24', in local time; the year is
/// added when it is not this year. Empty for time 0.
fn date_text(secs: u64, now: u64, with_time: bool) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if secs == 0 {
        return String::new();
    }
    let (Some(tm), Some(today)) = (local_tm(secs), local_tm(now)) else {
        return String::new();
    };
    let mut s = format!("{} {}", MONTHS[tm.tm_mon.clamp(0, 11) as usize], tm.tm_mday);
    if tm.tm_year != today.tm_year {
        s.push_str(&format!(" {}", tm.tm_year + 1900));
    } else if with_time {
        s.push_str(&format!(" {:02}:{:02}", tm.tm_hour, tm.tm_min));
    }
    s
}

fn local_tm(secs: u64) -> Option<libc::tm> {
    let t: libc::time_t = secs.try_into().ok()?;
    // SAFETY: tm is plain data; localtime_r writes only into it and is
    // thread-safe.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    (!r.is_null()).then_some(tm)
}

/// The workspace key of 'last used' settings: the workspace folder, else
/// the folder deepsec-tui was started in.
pub fn last_used_key(ctx: &Ctx) -> PathBuf {
    ctx.workspace
        .as_ref()
        .map_or_else(|| ctx.start_dir.clone(), |w| w.dir.clone())
}

/// The settings of a draft as the preset store keeps them.
pub fn settings_of(draft: &Draft) -> Settings {
    Settings {
        command: draft.command.name().to_string(),
        model: draft.model.as_ref().map(|m| ModelRef {
            provider: m.provider.clone(),
            id: m.id.clone(),
        }),
        thinking: draft.thinking.map(|t| t.as_str().to_string()),
        // Never the context or credential fields (deepsec::NOT_SAVED), and
        // never deepsec-tui's provider pin, which follows the model.
        values: deepsec::savable(&draft.user_values()),
    }
}

/// Remove values that must not be in the presets file (deepsec::NOT_SAVED)
/// and that an older deepsec-tui wrote there. A failed write leaves the
/// store as read; the values are still never restored.
fn scrub(mut store: PresetStore) -> PresetStore {
    let _ = store.drop_values(&deepsec::not_saved_ids());
    store
}

/// Record the settings of a launched draft as 'last used' for its command
/// in this workspace. App::launch calls this once per launch, with
/// ctx.presets_dir() and presets::now_unix().
pub fn record_last_used(dir: &Path, draft: &Draft, ctx: &Ctx, now: u64) -> Result<(), PresetError> {
    record_settings(dir, &last_used_key(ctx), settings_of(draft), now)
}

/// The file part of [record_last_used], without the Ctx, so that it can run
/// on a background thread: load, scrub, then save `settings` as last used
/// under `key`. It takes the presets lock and can wait up to twice
/// presets::LOCK_WAIT.
pub fn record_settings(
    dir: &Path,
    key: &Path,
    settings: Settings,
    now: u64,
) -> Result<(), PresetError> {
    scrub(PresetStore::load(dir)?).save_last_used(key, settings, now)
}

#[cfg(test)]
mod tests {
    // Trust-git report, still open: a relative HOME is refused now, so the cause says that
    // neither value is an absolute folder (not that HOME is unset) and the fix asks for one.
    #[test]
    fn no_config_folder_names_the_absolute_rule() {
        let (_, cause, fixes) = super::error_view(&crate::presets::PresetError::NoConfigDir, false);
        assert!(
            cause.contains("neither XDG_CONFIG_HOME nor HOME is an absolute folder"),
            "{cause}"
        );
        assert!(fixes[0].contains("HOME to an absolute folder"), "{fixes:?}");
    }
    use std::fs;
    use std::path::{Path, PathBuf};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Modifier;

    use super::*;
    use crate::app::App;
    use crate::app::ctx::{Ctx, PiState};
    use crate::app::draft::{Draft, ModelChoice};
    use crate::app::screen::NoteKind;
    use crate::app::screens::form::FormScreen;
    use crate::config::{self, Baseline};
    use crate::deepsec::CommandId;

    struct Fx {
        _tmp: tempfile::TempDir,
        /// The presets directory (never the real config dir).
        dir: PathBuf,
    }

    fn fixture() -> (Fx, Ctx) {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let agent = root.join("agent");
        fs::create_dir_all(&agent).unwrap();
        fs::write(
            agent.join("models.json"),
            r#"{"providers": {"alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [
                {"id": "a1", "reasoning": true},
                {"id": "a2"}]}}}"#,
        )
        .unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".deepsec/data/web-store")).unwrap();
        fs::write(
            repo.join(".deepsec/deepsec.config.ts"),
            "export default { projects: [{ id: \"web-store\", root: \"..\" }] };",
        )
        .unwrap();
        fs::write(
            repo.join(".deepsec/data/web-store/project.json"),
            r#"{"projectId":"web-store","rootPath":"/x"}"#,
        )
        .unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.workspace = crate::workspace::discover_with_data_root(&repo, None).ok();
        assert!(ctx.workspace.is_some(), "fixture workspace must load");
        ctx.start_dir = repo;
        ctx.agent_dir = agent.clone();
        ctx.pi = PiState::from_load(&agent, config::load(&agent, &Baseline::None));
        assert!(ctx.config().is_some(), "fixture Pi config must load");
        let dir = root.join("cfg").join("deepsec-tui");
        (Fx { _tmp: tmp, dir }, ctx)
    }

    fn draft(values: &[(&str, &str)]) -> Draft {
        let mut d = Draft::new(CommandId::Process);
        d.model = Some(ModelChoice {
            provider: "alpha".into(),
            id: "a1".into(),
            name: None,
        });
        for (k, v) in values {
            d.values.insert(k.to_string(), v.to_string());
        }
        d
    }

    fn named(values: &[(&str, &str)], model: Option<(&str, &str)>) -> Settings {
        Settings {
            command: "process".into(),
            model: model.map(|(p, i)| ModelRef {
                provider: p.into(),
                id: i.into(),
            }),
            thinking: None,
            values: values
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn seed(dir: &Path, name: &str, s: Settings) {
        let mut store = PresetStore::load(dir).unwrap();
        store
            .save_named(name, s, Overwrite::No, 1_700_000_000)
            .unwrap();
    }

    /// The form with this draft at the bottom, the presets screen on top.
    fn open(fx: &Fx, ctx: Ctx, d: Draft) -> App {
        let form = FormScreen::new(d, &ctx);
        let cur = form.current_settings();
        let mut ctx = ctx;
        ctx.presets_dir = Some(fx.dir.clone());
        let mut app = App::new(ctx, Box::new(form));
        let screen = PresetsScreen::new(cur, &app.ctx);
        app.push(Box::new(screen));
        app.wait_jobs();
        app
    }

    fn key(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        app.wait_jobs();
    }

    fn typ(app: &mut App, s: &str) {
        for c in s.chars() {
            key(app, KeyCode::Char(c));
        }
    }

    fn render(app: &mut App, w: u16, h: u16) -> (Vec<String>, ratatui::buffer::Buffer) {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        let rows = (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect();
        (rows, buf)
    }

    fn screen_text(app: &mut App) -> String {
        render(app, 120, 36).0.join("\n")
    }

    fn note(app: &App) -> (NoteKind, String) {
        let n = app.note().expect("a note");
        (n.kind, n.text.clone())
    }

    // Saving the form as a named preset writes it; reopening the screen lists it (name trimmed).
    #[test]
    fn saved_preset_is_listed_after_reopening() {
        let (fx, ctx) = fixture();
        let mut app = open(&fx, ctx, draft(&[("concurrency", "4")]));
        key(&mut app, KeyCode::Enter); // save row: no last used, cursor on row 0
        assert!(screen_text(&mut app).contains("Save as preset"));
        typ(&mut app, "  nightly  ");
        key(&mut app, KeyCode::Enter);
        assert_eq!(note(&app), (NoteKind::Ok, "Saved preset nightly.".into()));
        let store = PresetStore::load(&fx.dir).unwrap();
        let p = store
            .get("process", "nightly")
            .expect("saved under the trimmed name");
        assert_eq!(
            p.settings.values.get("concurrency").map(String::as_str),
            Some("4")
        );
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.titles().last().map(String::as_str), Some("Settings"));
        let ctx = std::mem::replace(&mut app.ctx, Ctx::for_tests());
        let mut app = open(&fx, ctx, draft(&[]));
        let text = screen_text(&mut app);
        assert!(text.contains("  nightly "), "{text}");
        assert!(text.contains("1 saved"), "{text}");
    }

    // DESIGN.md §5: a dialog shows no '? help' and ? or F1 do nothing there; its name input shows
    // the type-mode hints 'enter save   esc cancel' (no help: the dialog has none).
    #[test]
    fn dialogs_offer_no_help_and_inputs_show_type_hints() {
        let (fx, ctx) = fixture();
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Enter); // the save dialog, focus in the name input
        let hints = render(&mut app, 80, 24).0[23].clone();
        assert!(hints.contains("enter save   esc cancel"), "{hints}");
        assert!(!hints.contains("help"), "{hints}");
        key(&mut app, KeyCode::F(1));
        assert!(!app.help_open());
        key(&mut app, KeyCode::Tab); // focus on [ Cancel ]: browse mode inside the dialog
        let hints = render(&mut app, 80, 24).0[23].clone();
        assert!(!hints.contains("help"), "{hints}");
        key(&mut app, KeyCode::Char('?'));
        assert!(!app.help_open());
        assert!(screen_text(&mut app).contains("Save as preset"));
    }

    // An empty name is refused under the input; nothing is written.
    #[test]
    fn empty_name_is_refused() {
        let (fx, ctx) = fixture();
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Enter);
        typ(&mut app, "   ");
        key(&mut app, KeyCode::Enter);
        assert!(screen_text(&mut app).contains("Give the preset a name."));
        assert!(!fx.dir.join(presets::FILE_NAME).exists());
    }

    // enter on a preset pops to the form, which then holds the preset's values.
    #[test]
    fn loading_a_preset_returns_its_values_to_the_form() {
        let (fx, ctx) = fixture();
        seed(
            &fx.dir,
            "nightly",
            named(&[("concurrency", "7")], Some(("alpha", "a2"))),
        );
        let mut app = open(&fx, ctx, draft(&[("concurrency", "2")]));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.titles().last().map(String::as_str), Some("Settings"));
        assert_eq!(note(&app), (NoteKind::Ok, "Loaded preset nightly.".into()));
        let text = screen_text(&mut app);
        assert!(text.contains("--concurrency 7"), "{text}");
        assert!(text.contains("alpha/a2"), "{text}");
    }

    // DESIGN.md §8.11: a saved field the command no longer has is dropped and named.
    #[test]
    fn stale_field_is_dropped_and_named() {
        let (fx, ctx) = fixture();
        seed(
            &fx.dir,
            "old",
            named(&[("concurrency", "3"), ("files-per-batch-gone", "9")], None),
        );
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        let (kind, text) = note(&app);
        assert_eq!(kind, NoteKind::Warn);
        assert!(
            text.contains(
                "1 saved setting no longer exists and was skipped: files-per-batch-gone."
            ),
            "{text}"
        );
        let screen = screen_text(&mut app);
        assert!(screen.contains("--concurrency 3"), "{screen}");
        assert!(!screen.contains("files-per-batch-gone 9"), "{screen}");
    }

    // DESIGN.md §8.11: a model that left the Pi config is not applied; the current one stays.
    #[test]
    fn missing_model_is_left_out_and_said() {
        let (fx, ctx) = fixture();
        seed(
            &fx.dir,
            "gone",
            named(&[("concurrency", "5")], Some(("ghost", "m9"))),
        );
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        let (kind, text) = note(&app);
        assert_eq!(kind, NoteKind::Warn);
        assert_eq!(
            text,
            "Model ghost/m9 is no longer in your Pi config; kept alpha/a1."
        );
        // The body (header and form, without the context and hint lines).
        let screen = render(&mut app, 120, 36).0[..34].join("\n");
        assert!(screen.contains("alpha/a1"), "{screen}");
        assert!(!screen.contains("ghost"), "{screen}");
        assert!(screen.contains("--concurrency 5"), "{screen}");
    }

    // Run-id and project-id (context) and ai-header (may hold a
    // credential) are never written: not as last-used settings, not as a named preset (review F6 and F9).
    #[test]
    fn context_and_credential_values_are_never_written() {
        let (fx, ctx) = fixture();
        let values = [
            ("run-id", "past-run-id"),
            ("project-id", "web-store"),
            ("ai-header", "Authorization=Bearer SYNTHETIC_SECRET"),
            ("concurrency", "4"),
        ];
        record_last_used(&fx.dir, &draft(&values), &ctx, 1_700_000_000).unwrap();
        let mut app = open(&fx, ctx, draft(&values));
        key(&mut app, KeyCode::Up); // save row
        key(&mut app, KeyCode::Enter);
        typ(&mut app, "nightly");
        key(&mut app, KeyCode::Enter);
        assert_eq!(note(&app), (NoteKind::Ok, "Saved preset nightly.".into()));
        let text = fs::read_to_string(fx.dir.join(presets::FILE_NAME)).unwrap();
        for word in [
            "run-id",
            "past-run-id",
            "project-id",
            "ai-header",
            "SYNTHETIC_SECRET",
        ] {
            assert!(!text.contains(word), "{word} in {text}");
        }
        assert_eq!(text.matches("\"concurrency\"").count(), 2, "{text}");
    }

    // Such values in a file from an older version are not restored;
    // the form keeps its own, and opening the presets removes them from the file (review F6 and F9).
    #[test]
    fn context_and_credential_values_are_never_restored() {
        let (fx, ctx) = fixture();
        seed(
            &fx.dir,
            "old",
            named(
                &[
                    ("run-id", "past-run-id"),
                    ("ai-header", "Authorization=Bearer SYNTHETIC_SECRET"),
                    ("concurrency", "3"),
                ],
                None,
            ),
        );
        let mut app = open(&fx, ctx, draft(&[("ai-header", "X-Mine=1")]));
        let text = fs::read_to_string(fx.dir.join(presets::FILE_NAME)).unwrap();
        assert!(!text.contains("SYNTHETIC_SECRET"), "{text}");
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        assert_eq!(note(&app), (NoteKind::Ok, "Loaded preset old.".into()));
        // Wide enough that the command line (with the provider pin) keeps
        // --concurrency and its value on one row.
        let screen = render(&mut app, 200, 50).0.join("\n");
        assert!(screen.contains("--concurrency 3"), "{screen}");
        assert!(!screen.contains("past-run-id"), "{screen}");
        assert!(!screen.contains("SYNTHETIC"), "{screen}");
        assert!(screen.contains("X-Mine=1"), "{screen}");
    }

    // The last used settings of this command in this workspace come first and load like a preset.
    #[test]
    fn last_used_settings_are_offered_first() {
        let (fx, ctx) = fixture();
        record_last_used(
            &fx.dir,
            &draft(&[("concurrency", "6")]),
            &ctx,
            1_700_000_000,
        )
        .unwrap();
        let mut app = open(&fx, ctx, draft(&[]));
        // The cursor starts on 'Last used settings'.
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            note(&app),
            (NoteKind::Ok, "Loaded your last settings.".into())
        );
        assert!(screen_text(&mut app).contains("--concurrency 6"));
    }

    // A name that exists asks before it is replaced; the safe answer keeps the file.
    #[test]
    fn duplicate_name_asks_before_overwrite() {
        let (fx, ctx) = fixture();
        seed(&fx.dir, "nightly", named(&[("concurrency", "1")], None));
        let file = fx.dir.join(presets::FILE_NAME);
        let before = fs::read(&file).unwrap();
        let mut app = open(&fx, ctx, draft(&[("concurrency", "4")]));
        key(&mut app, KeyCode::Up); // save row
        key(&mut app, KeyCode::Enter);
        typ(&mut app, "nightly");
        key(&mut app, KeyCode::Enter);
        assert!(screen_text(&mut app).contains("Replace preset?"));
        assert_eq!(
            fs::read(&file).unwrap(),
            before,
            "nothing written before the answer"
        );
        key(&mut app, KeyCode::Enter); // focus starts on [ Keep it ]
        assert!(!screen_text(&mut app).contains("Replace preset?"));
        assert_eq!(fs::read(&file).unwrap(), before);
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Enter);
        typ(&mut app, "nightly");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Enter);
        let store = PresetStore::load(&fx.dir).unwrap();
        let p = store.get("process", "nightly").unwrap();
        assert_eq!(
            p.settings.values.get("concurrency").map(String::as_str),
            Some("4")
        );
    }

    // Delete asks in a dialog whose safe button is focused first; only the second button deletes.
    #[test]
    fn delete_asks_with_safe_button_focused() {
        let (fx, ctx) = fixture();
        seed(&fx.dir, "old", named(&[], None));
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Char('x'));
        assert_eq!(note(&app).1, "This row cannot be deleted.");
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Char('x'));
        let (rows, buf) = render(&mut app, 120, 36);
        let (y, line) = rows
            .iter()
            .enumerate()
            .find(|(_, l)| l.contains("[ Keep it ]"))
            .expect("dialog shown");
        let col = line
            .find("[ Keep it ]")
            .map(|b| line[..b].chars().count())
            .unwrap() as u16;
        assert!(
            buf[(col, y as u16)].modifier.contains(Modifier::REVERSED),
            "safe button focused"
        );
        let del = line
            .find("[ Delete ]")
            .map(|b| line[..b].chars().count())
            .unwrap() as u16;
        assert!(!buf[(del, y as u16)].modifier.contains(Modifier::REVERSED));
        key(&mut app, KeyCode::Enter);
        assert!(
            PresetStore::load(&fx.dir)
                .unwrap()
                .get("process", "old")
                .is_some()
        );
        key(&mut app, KeyCode::Char('x'));
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Enter);
        assert!(
            PresetStore::load(&fx.dir)
                .unwrap()
                .get("process", "old")
                .is_none()
        );
        assert_eq!(note(&app), (NoteKind::Ok, "Deleted preset old.".into()));
    }

    // n renames the selected preset; a name in use is refused under the input.
    #[test]
    fn rename_changes_the_name() {
        let (fx, ctx) = fixture();
        seed(&fx.dir, "a", named(&[], None));
        seed(&fx.dir, "b", named(&[], None));
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Char('n'));
        key(&mut app, KeyCode::Backspace);
        typ(&mut app, "b");
        key(&mut app, KeyCode::Enter);
        assert!(screen_text(&mut app).contains("A preset named b already exists."));
        key(&mut app, KeyCode::Backspace);
        typ(&mut app, "zz");
        key(&mut app, KeyCode::Enter);
        let store = PresetStore::load(&fx.dir).unwrap();
        assert!(store.get("process", "a").is_none());
        assert!(store.get("process", "zz").is_some());
    }

    // A corrupt file is shown with its path and stays byte-identical whatever the user presses.
    #[test]
    fn corrupt_file_is_shown_and_left_untouched() {
        let (fx, ctx) = fixture();
        fs::create_dir_all(&fx.dir).unwrap();
        let file = fx.dir.join(presets::FILE_NAME);
        fs::write(&file, b"{ not json").unwrap();
        let mut app = open(&fx, ctx, draft(&[("concurrency", "4")]));
        let text = screen_text(&mut app);
        assert!(text.contains("The presets file cannot be read"), "{text}");
        assert!(text.contains("presets.json"), "{text}");
        for c in [
            KeyCode::Enter,
            KeyCode::Char('x'),
            KeyCode::Char('n'),
            KeyCode::Down,
            KeyCode::Enter,
        ] {
            key(&mut app, c);
        }
        typ(&mut app, "name");
        key(&mut app, KeyCode::Enter);
        assert_eq!(fs::read(&file).unwrap(), b"{ not json");
        assert_eq!(app.titles().last().map(String::as_str), Some("Presets"));
    }

    // A file from a newer version is refused the same way.
    #[test]
    fn newer_file_is_shown_and_left_untouched() {
        let (fx, ctx) = fixture();
        fs::create_dir_all(&fx.dir).unwrap();
        let file = fx.dir.join(presets::FILE_NAME);
        let body = br#"{"version": 9, "presets": []}"#;
        fs::write(&file, body).unwrap();
        let mut app = open(&fx, ctx, draft(&[]));
        let text = screen_text(&mut app);
        assert!(text.contains("newer deepsec-tui"), "{text}");
        key(&mut app, KeyCode::Enter);
        typ(&mut app, "x");
        key(&mut app, KeyCode::Enter);
        assert_eq!(fs::read(&file).unwrap(), body);
    }

    // A write that fails is reported with the folder; the list keeps what is on disk.
    #[test]
    fn write_failure_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let (fx, ctx) = fixture();
        seed(&fx.dir, "keep", named(&[], None));
        let mut app = open(&fx, ctx, draft(&[]));
        fs::set_permissions(&fx.dir, fs::Permissions::from_mode(0o500)).unwrap();
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Enter);
        typ(&mut app, "new");
        key(&mut app, KeyCode::Enter);
        fs::set_permissions(&fx.dir, fs::Permissions::from_mode(0o700)).unwrap();
        let (kind, text) = note(&app);
        assert_eq!(kind, NoteKind::Err);
        assert!(text.starts_with("Nothing was saved:"), "{text}");
        assert!(text.contains(&fx.dir.display().to_string()), "{text}");
        assert!(
            PresetStore::load(&fx.dir)
                .unwrap()
                .get("process", "new")
                .is_none()
        );
    }

    // DESIGN.md §6: a preset name read from disk is drawn without its escape sequence.
    #[test]
    fn escape_in_preset_name_is_drawn_clean() {
        let (fx, ctx) = fixture();
        seed(
            &fx.dir,
            "evil\u{1b}[31mred",
            named(&[("concurrency", "2\u{1b}]0;t\u{7}")], None),
        );
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        for (w, h) in [(120, 36), (80, 24)] {
            let (rows, _) = render(&mut app, w, h);
            let text = rows.join("\n");
            assert!(!text.contains('\u{1b}'), "{text}");
            assert!(!text.contains("[31m"), "{text}");
            assert!(text.contains("evil\u{FFFD}red"), "{text}");
        }
        // The rename input starts from the name as drawn, never the raw bytes.
        key(&mut app, KeyCode::Char('n'));
        let text = screen_text(&mut app);
        assert!(text.contains("Rename preset"), "{text}");
        assert!(!text.contains('\u{1b}') && !text.contains("[31m"), "{text}");
    }

    // The name being typed is drawn through clean: a pasted overlay mark or
    // escape sequence never reaches a cell, the typed bytes are what is saved, and the cursor
    // sits after the cleaned text (closure review F19).
    #[test]
    fn typed_preset_name_is_drawn_clean_and_saved_as_typed() {
        let (fx, ctx) = fixture();
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Enter); // save row: the name dialog
        let typed = "ab\u{20DD}c\u{1b}[31md";
        typ(&mut app, typed);
        let mut t = Terminal::new(TestBackend::new(120, 36)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        let rows: Vec<String> = (0..36u16)
            .map(|y| {
                (0..120u16)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect();
        let text = rows.join("\n");
        assert!(!text.contains('\u{20DD}'), "{text}");
        assert!(!text.contains('\u{1b}') && !text.contains("[31m"), "{text}");
        // The cursor is right after the last cleaned character on the Name row.
        let shown = crate::ui::clean::clean_line(typed, false);
        let row = rows
            .iter()
            .position(|r| r.contains(shown.as_str()))
            .unwrap();
        let start = rows[row].find(shown.as_str()).unwrap();
        let col = rows[row][..start].chars().count() + crate::ui::text::width(&shown);
        let pos = t.get_cursor_position().unwrap();
        assert_eq!((pos.x as usize, pos.y as usize), (col, row), "{text}");
        key(&mut app, KeyCode::Enter);
        let store = PresetStore::load(&fx.dir).unwrap();
        assert!(
            store.get("process", typed).is_some(),
            "{:?}",
            store.list("process")
        );
    }

    // DESIGN.md §4 clip rule: at every size rows fit their box; a long name is cut with the ellipsis.
    #[test]
    fn layout_fits_at_each_size() {
        let (fx, ctx) = fixture();
        let long = "a-very-long-preset-name-that-cannot-fit-in-the-list-column-at-any-size-of-the-terminal-from-80-to-120-columns";
        seed(
            &fx.dir,
            long,
            named(&[("only-slugs", &"src/deep/path/".repeat(12))], None),
        );
        seed(&fx.dir, "short", named(&[], None));
        let mut app = open(&fx, ctx, draft(&[]));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        for (w, h) in [(120u16, 36u16), (100, 30), (80, 24)] {
            let (rows, _) = render(&mut app, w, h);
            let text = rows.join("\n");
            // The list box: the left 60 columns when wide, the whole width when narrow.
            let list_w = if w >= 120 { 60 } else { w as usize };
            let list: Vec<String> = rows
                .iter()
                .map(|l| l.chars().take(list_w).collect())
                .collect();
            let row = list
                .iter()
                .find(|l| l.contains("a-very-long-preset"))
                .unwrap_or_else(|| panic!("{w}x{h}: {text}"));
            assert!(
                row.contains('…'),
                "{w}x{h}: name cut without ellipsis: {row}"
            );
            assert!(!row.contains(long), "{w}x{h}");
            // The list box closes with its border on the right of the date.
            let list_right = if w >= 120 { 59 } else { w as usize - 1 };
            for l in rows.iter().filter(|l| l.contains("short")) {
                let c: Vec<char> = l.chars().collect();
                assert!(matches!(c[list_right], '┃' | '│'), "{w}x{h}: {l}");
                assert_eq!(c[list_right - 1], ' ', "{w}x{h}: text on the border: {l}");
            }
            // The full name and the whole value are in the detail box, wrapped.
            assert!(text.contains("What it sets"), "{w}x{h}");
            assert!(text.contains("a-very-long-preset-name-that"), "{w}x{h}");
            assert!(
                text.contains("Everything else: deepsec default.")
                    || text.contains("more in the preset"),
                "{w}x{h}: {text}"
            );
        }
    }

    // The empty state names how to make the first preset.
    #[test]
    fn empty_state_says_how_to_save() {
        let (fx, ctx) = fixture();
        let mut app = open(&fx, ctx, draft(&[]));
        let text = screen_text(&mut app);
        assert!(text.contains("No presets for process yet."), "{text}");
        assert!(text.contains("none yet"), "{text}");
    }

    // The detail label column fits its labels, and a value
    // never splits inside a word when a row of its own can hold it (screen review 8).
    #[test]
    fn detail_values_do_not_split_mid_word() {
        let (_fx, ctx) = fixture();
        let s = Settings {
            command: "process".into(),
            model: Some(ModelRef {
                provider: "northwind".into(),
                id: "northwind-model-3-extended-preview".into(),
            }),
            thinking: Some("high".into()),
            values: [("concurrency".to_string(), "4".to_string())].into(),
        };
        let screen = PresetsScreen::new(s.clone(), &ctx);
        for cells in [58usize, 76] {
            let lines: Vec<String> = screen
                .settings_lines(&s, &ctx.theme, cells)
                .iter()
                .map(|l| l.spans.iter().map(|x| x.content.as_ref()).collect())
                .collect();
            assert!(
                lines
                    .iter()
                    .any(|l| l.contains("northwind/northwind-model-3-extended-preview")),
                "{cells}: {lines:#?}"
            );
            // The label column is as wide as the longest label plus a gap.
            let row = lines
                .iter()
                .find(|l| l.starts_with("Thinking level"))
                .unwrap();
            let col = "Batches in parallel".len() + 2; // the longest label here
            assert_eq!(row.find("high"), Some(col), "{row:?}");
        }
    }

    // A preset file edited by hand to set ai-provider gives the user's
    // value: the form shows it as a change of the user's, never as deepsec-tui's provider pin,
    // also when it names the model's own provider (the pin's value; validation 2 defect 9).
    #[test]
    fn hand_set_ai_provider_in_a_preset_is_a_user_value() {
        for provider in ["alpha", "custom-route"] {
            let (fx, ctx) = fixture();
            seed(
                &fx.dir,
                "hand",
                named(&[("ai-provider", provider)], Some(("alpha", "a1"))),
            );
            // The form starts pinned: process with alpha/a1 sets ai-provider alpha itself.
            let mut app = open(&fx, ctx, draft(&[]));
            key(&mut app, KeyCode::Down);
            key(&mut app, KeyCode::Down);
            key(&mut app, KeyCode::Enter);
            assert_eq!(app.titles().last().map(String::as_str), Some("Settings"));
            key(&mut app, KeyCode::Char('a')); // the advanced section holds the provider row
            let text = screen_text(&mut app);
            assert!(
                text.contains(&format!("--ai-provider {provider}")),
                "{text}"
            );
            assert!(
                !text.contains(crate::app::draft::PINNED),
                "{provider}: {text}"
            );
            // It is a change of the user's: its row carries the changed marker.
            assert!(
                text.contains("● Provider for the overrides"),
                "{provider}: {text}"
            );
        }
    }

    // The presets path in the detail box breaks only after a '/', never
    // inside a folder or file name (validation 2 defect 8).
    #[test]
    fn presets_path_breaks_after_a_slash() {
        let (mut fx, ctx) = fixture();
        fx.dir = fx.dir.join("settings-for-tools").join("deepsec-tui");
        let path = fx.dir.join(presets::FILE_NAME).display().to_string();
        let mut app = open(&fx, ctx, draft(&[]));
        for (w, h) in [(120u16, 36u16), (100, 30), (80, 24)] {
            let (rows, _) = render(&mut app, w, h);
            // The cells of the detail box (the right one when wide), trimmed.
            let parts: Vec<String> = rows
                .iter()
                .map(|r| {
                    let r: String = if w >= 120 {
                        r.chars().skip(60).collect()
                    } else {
                        r.clone()
                    };
                    r.trim_matches(|c| matches!(c, '│' | '┃' | ' ')).to_string()
                })
                .collect();
            let first = parts
                .iter()
                .position(|p| path.starts_with(p.as_str()) && !p.is_empty())
                .unwrap_or_else(|| panic!("{w}x{h}: no path line\n{}", rows.join("\n")));
            let mut joined = String::new();
            for p in &parts[first..] {
                joined.push_str(p);
                if joined.len() >= path.len() {
                    break;
                }
                assert!(
                    p.ends_with('/'),
                    "{w}x{h}: broken inside a name: {p:?}\n{}",
                    rows.join("\n")
                );
            }
            assert!(joined.starts_with(&path), "{w}x{h}: {joined}");
        }
    }

    // The presets screen names the real presets file (validation D8).
    #[test]
    fn save_row_names_the_real_presets_path() {
        let (fx, ctx) = fixture();
        let mut app = open(&fx, ctx, draft(&[]));
        let text: String = screen_text(&mut app)
            .chars()
            .filter(|c| !matches!(c, '\n' | ' ' | '│' | '┃'))
            .collect();
        let path = fx
            .dir
            .join(presets::FILE_NAME)
            .display()
            .to_string()
            .replace(' ', "");
        assert!(text.contains(&path), "{text}");
        assert!(!text.contains("~/.config/deepsec-tui"), "{text}");
    }
}
