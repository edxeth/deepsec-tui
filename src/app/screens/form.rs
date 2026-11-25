//! Settings form (DESIGN.md §8.4), generated from the command table:
//! common fields, the advanced section, every field kind, errors directly
//! under their field plus a pinned summary, default versus changed marks,
//! the pinned help area with the flag, reset of one field (d) and of the
//! form (x), choice rows with an option list, and the discard dialog.
//! A value is never changed without the user doing it; enter never
//! changes a value (§6 Choice rows and enter).

use std::any::Any;
use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Clear;

use super::FlowBack;
use super::presets::PresetsScreen;
use super::review::ReviewScreen;
use crate::app::ctx::Ctx;
use crate::app::draft::{AI_PROVIDER, Draft, ModelChoice, PINNED, ProviderPin};
use crate::app::input::{InputEvent, LineInput};
use crate::app::keys::{KeyId, apply_nav, horizontal, nav};
use crate::app::launch;
use crate::app::screen::{Action, Note, NoteKind, Screen};
use crate::deepsec::{
    self, Arg, FieldSpec, Group, GroupOption, Kind, Level, Rule, ThinkingLevel, Values,
};
use crate::presets::{self, Settings};
use crate::ui::clean::clean_line;
use crate::ui::text::{Fit, fit, pad, width, wrap};
use crate::ui::theme::Theme;
use crate::ui::widgets::{
    Piece, button, context_clean, dialog, draw_lines, list_row_cols, pane, pane_marks, row_area,
    scroll_offset,
};

/// Label column (labels are at most 30 cells, plus one gap).
const LABEL_W: usize = 31;
/// Value column, counted in the row area (b+1): cursor, marker, blank, label.
const VALUE_X: usize = 3 + LABEL_W;

/// The group a recipe's file list stands in for.
const RECIPE_FILES_GROUP: &str = "group:files";

/// The list-file value the rules see for a recipe draft before the launch
/// writes the real one (any absolute path; it is never run).
const RECIPE_LIST_STANDIN: &str = "/recipe-file-list";

/// The note when an edit drops the link to the recipe.
const RECIPE_DROPPED: &str = "The recipe no longer applies: its list of files is dropped, and this run uses the settings chosen here.";

/// A drawn line and the form row it belongs to (None for errors and gaps).
type RowLine = (Option<usize>, Line<'static>);

/// One row of the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Field(&'static FieldSpec),
    /// An exclusive group (DESIGN.md §8.4): the heading at 120+ columns,
    /// the one choice row below.
    Group(&'static Group),
    /// A radio row of a group (120+ columns): 0 is the default option,
    /// k is options[k - 1].
    Radio(&'static Group, usize),
    /// The value of the chosen group option, indented under it.
    Sub(&'static FieldSpec),
    Advanced,
    Button,
}

/// What an option list sets.
#[derive(Clone, Copy)]
enum Target {
    Field(&'static FieldSpec),
    /// The group option with the index in the list.
    Group(&'static Group),
}

struct Editor {
    field: &'static FieldSpec,
    input: LineInput,
    /// Lines already entered (repeatable fields).
    lines: Vec<String>,
}

/// The option list of a choice or toggle row (DESIGN.md §6).
struct OptionList {
    target: Target,
    title: &'static str,
    /// (stored value or None for the default, shown text)
    options: Vec<(Option<String>, String)>,
    cursor: usize,
}

pub struct FormScreen {
    draft: Draft,
    advanced_open: bool,
    cursor: usize,
    editor: Option<Editor>,
    options: Option<OptionList>,
    /// The values of the last loaded preset: q asks first only when the
    /// values differ from the defaults and from these.
    loaded: Option<Values>,
    page: usize,
    /// The layout of the last draw or key: groups have radio rows at
    /// 120+ columns (DESIGN.md §8.4).
    wide: bool,
    /// A group option chosen whose sub-field has no value yet.
    pending: Option<&'static str>,
    /// The workspace config sets an AI route (no provider pin then).
    config_route: bool,
}

/// What apply_settings could not take over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Field ids this command does not have (dropped).
    pub dropped: Vec<String>,
    /// A thinking level deepsec does not accept (dropped).
    pub bad_thinking: Option<String>,
    /// A saved model that is no longer in the Pi config (the current model
    /// was kept).
    pub missing_model: Option<String>,
}

/// The text of a value in one-line places: cleaned, newlines shown.
fn shown(v: &str, t: &Theme) -> String {
    clean_line(v, t.ascii).into_string()
}

impl FormScreen {
    pub fn new(mut draft: Draft, _ctx: &Ctx) -> Self {
        // The current project is added at launch (launch::with_current_project),
        // so a project picked after the form opened still counts.
        let config_route = launch::config_sets_ai_route(_ctx);
        draft.sync_provider_pin(config_route);
        FormScreen {
            config_route,
            draft,
            advanced_open: false,
            cursor: 0,
            editor: None,
            options: None,
            loaded: None,
            page: 10,
            wide: _ctx.wide(),
            pending: None,
        }
    }

    /// The exclusive groups of this command, from its rules.
    fn groups(&self) -> Vec<&'static Group> {
        self.draft
            .command
            .spec()
            .rules
            .iter()
            .filter_map(|r| match r {
                Rule::OneOf(g) => Some(*g),
                _ => None,
            })
            .collect()
    }

    /// The group a field is an option of.
    fn group_of(&self, id: &str) -> Option<&'static Group> {
        self.groups()
            .into_iter()
            .find(|g| g.fields().any(|f| f == id))
    }

    /// The chosen option of a group: 0 for the default, k for options[k-1].
    fn chosen(&self, g: &'static Group) -> usize {
        if let Some(p) = self.pending
            && let Some(i) = g.options.iter().position(|o| o.field == p)
        {
            return i + 1;
        }
        g.options
            .iter()
            .position(|o| o.chosen(&self.draft.values))
            .map_or(0, |i| i + 1)
    }

    /// The sub-field of a group option: a field that takes a typed value.
    fn sub_field(&self, o: &GroupOption) -> Option<&'static FieldSpec> {
        let f = self.field(o.field)?;
        (o.value.is_none() && f.kind != Kind::Toggle).then_some(f)
    }

    /// Choose option k of a group: every other option is cleared; an
    /// option with a value of its own waits for it in its sub-field.
    fn pick(&mut self, g: &'static Group, k: usize) {
        // Any choice of files replaces the recipe's list.
        if self.recipe_owns(g) {
            self.unlink_recipe();
        }
        let keep = (k > 0).then(|| g.options[k - 1]);
        for o in g.options {
            if keep.is_none_or(|x| x.field != o.field) {
                self.draft.values.remove(o.field);
            }
        }
        self.pending = None;
        let Some(o) = keep else { return };
        match (o.value, self.field(o.field).map(|f| f.kind)) {
            (Some(v), _) => {
                self.draft.values.insert(o.field.into(), v.into());
            }
            (None, Some(Kind::Toggle)) => {
                self.draft.values.insert(o.field.into(), "true".into());
            }
            _ if self.draft.values.contains_key(o.field) => {}
            _ => self.pending = Some(o.field),
        }
    }

    fn group_step(&mut self, g: &'static Group, dir: i32) {
        let n = g.options.len() as i32 + 1;
        let next = (self.chosen(g) as i32 + dir).rem_euclid(n) as usize;
        self.pick(g, next);
    }

    /// Follow the width band: the cursor stays on the same setting.
    fn sync_wide(&mut self, wide: bool) {
        if wide == self.wide {
            return;
        }
        let was = self.selected();
        self.wide = wide;
        let rows = self.rows();
        let same = |r: &Row| match (was, r) {
            (Row::Group(a) | Row::Radio(a, _), Row::Group(b)) => a.id == b.id,
            (a, b) => a == *b,
        };
        if let Some(i) = rows.iter().position(same) {
            self.cursor = i;
        }
    }

    /// Put the cursor on the first field with an error (opening Advanced
    /// when needed). The Review's Back uses this (DESIGN.md §8.11).
    pub fn at_first_error(mut self) -> Self {
        self.select_first_error();
        self
    }

    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    /// Whether this group's row stands for the file list of the recipe the
    /// draft came from: a read-only row in place of the group's choices.
    fn recipe_owns(&self, g: &Group) -> bool {
        g.id == RECIPE_FILES_GROUP && self.draft.recipe_lists_files()
    }

    /// Drop the recipe link: the draft is a plain one from now on.
    fn unlink_recipe(&mut self) {
        self.draft.recipe = None;
        self.draft.recipe_files = None;
    }

    /// What the form holds now, for the presets screen. A draft opened from
    /// a recipe leaves out the values the recipe computed for this launch
    /// (its inputs: list file, wave, export folder, project, comment file,
    /// code folder): they are never saved in a preset.
    pub fn current_settings(&self) -> Settings {
        let mut values = self.draft.user_values();
        if let Some(r) = self
            .draft
            .recipe
            .as_ref()
            .and_then(|r| deepsec::recipe(&r.id))
        {
            for i in r.inputs {
                values.remove(i.field());
            }
        }
        Settings {
            command: self.draft.command.name().to_string(),
            model: self.draft.model.as_ref().map(|m| presets::ModelRef {
                provider: m.provider.clone(),
                id: m.id.clone(),
            }),
            thinking: self.draft.thinking.map(|t| t.as_str().to_string()),
            // Never deepsec-tui's provider pin: it follows the model.
            values,
        }
    }

    /// Load saved settings into the form. Settings of another command are
    /// refused; unknown field ids, an unknown thinking level and a model
    /// that left the Pi config are dropped and reported, never applied
    /// silently. The fields of deepsec::NOT_SAVED (project-id, run-id,
    /// ai-header) are never taken from saved settings: the form keeps its
    /// own values of them.
    pub fn apply_settings(&mut self, s: &Settings, ctx: &Ctx) -> Result<ApplyReport, String> {
        let name = self.draft.command.name();
        if s.command != name {
            return Err(format!("These settings are for {}, not {name}.", s.command));
        }
        let known: Vec<&str> = self
            .draft
            .command
            .spec()
            .fields
            .iter()
            .map(|f| f.id)
            .collect();
        let saved = deepsec::savable(&s.values);
        let (mut kept, dropped) = presets::prune(saved, &known);
        let mut report = ApplyReport {
            dropped: dropped.into_keys().collect(),
            ..ApplyReport::default()
        };
        for (id, v) in &self.draft.values {
            if deepsec::not_saved(id).is_some() {
                kept.insert(id.clone(), v.clone());
            }
        }
        self.draft.values = kept.clone();
        self.loaded = Some(kept);
        self.pending = None;
        // The pin left with the old values; a provider from the preset is
        // the user's.
        if self.draft.pin == ProviderPin::Auto {
            self.draft.pin = ProviderPin::No;
        }
        if self.draft.uses_model() {
            if let Some(m) = &s.model {
                let found = ctx.config().and_then(|c| {
                    c.providers
                        .iter()
                        .find(|p| p.name == m.provider)
                        .and_then(|p| p.models.iter().find(|x| x.entry.id == m.id))
                });
                match found {
                    Some(x) => {
                        self.draft.model = Some(ModelChoice {
                            provider: m.provider.clone(),
                            id: m.id.clone(),
                            name: x.entry.name.clone(),
                        })
                    }
                    None => report.missing_model = Some(format!("{}/{}", m.provider, m.id)),
                }
            }
            match s.thinking.as_deref() {
                None => self.draft.thinking = None,
                Some(raw) => match ThinkingLevel::parse(raw) {
                    Some(l) => self.draft.thinking = Some(l),
                    None => report.bad_thinking = Some(raw.to_string()),
                },
            }
        }
        self.draft
            .sync_provider_pin(launch::config_sets_ai_route(ctx));
        Ok(report)
    }

    fn field(&self, id: &str) -> Option<&'static FieldSpec> {
        self.draft.command.spec().field(id)
    }

    /// The fields of a level that have a row of their own (not group
    /// options).
    /// The fields of a level outside the groups. A recipe that lists the
    /// files leaves out the fields deepsec ignores with a file list (the
    /// file limit, the path filter…), unless one holds a value: that one
    /// stays, with its error.
    fn fields(&self, level: Level) -> impl Iterator<Item = &'static FieldSpec> {
        let groups = self.groups();
        let cmd = self.draft.command;
        let listed = self.draft.recipe_lists_files();
        let values = &self.draft.values;
        cmd.spec().fields.iter().filter(move |f| {
            f.level == level
                && !groups.iter().any(|g| g.fields().any(|x| x == f.id))
                && !(listed
                    && !values.contains_key(f.id)
                    && deepsec::ignored_with_chosen_files(cmd, f.id))
        })
    }

    /// The rows of the groups: first in the form (DESIGN.md §9 order).
    fn group_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for g in self.groups() {
            rows.push(Row::Group(g));
            if self.recipe_owns(g) {
                continue;
            }
            let chosen = self.chosen(g);
            let sub = (chosen > 0)
                .then(|| self.sub_field(&g.options[chosen - 1]))
                .flatten();
            if self.wide {
                for k in 0..=g.options.len() {
                    rows.push(Row::Radio(g, k));
                    if k == chosen
                        && let Some(f) = sub
                    {
                        rows.push(Row::Sub(f));
                    }
                }
            } else if let Some(f) = sub {
                rows.push(Row::Sub(f));
            }
        }
        rows
    }

    pub fn rows(&self) -> Vec<Row> {
        let mut rows = self.group_rows();
        rows.extend(self.fields(Level::Common).map(Row::Field));
        if self.fields(Level::Advanced).next().is_some() {
            rows.push(Row::Advanced);
            if self.advanced_open {
                rows.extend(self.fields(Level::Advanced).map(Row::Field));
            }
        }
        rows.push(Row::Button);
        rows
    }

    pub fn selected(&self) -> Row {
        let rows = self.rows();
        rows[self.cursor.min(rows.len() - 1)]
    }

    /// Whether the option list is open.
    pub fn options_open(&self) -> bool {
        self.options.is_some()
    }

    /// Field id -> messages from deepsec::validate.
    /// A group option chosen without its value is an error too (DESIGN.md
    /// §9 'Error when empty').
    pub fn errors(&self) -> BTreeMap<String, Vec<String>> {
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        // A recipe's file list is filled at launch; the rules see it now,
        // so a setting that would be ignored with it is marked here.
        let mut values = self.draft.values.clone();
        if self.groups().iter().any(|g| self.recipe_owns(g)) {
            values.insert("files-from".into(), RECIPE_LIST_STANDIN.into());
        }
        if let Err(errs) = deepsec::validate(self.draft.command, &values) {
            for e in errs {
                map.entry(e.field).or_default().push(e.message);
            }
        }
        if let Some(p) = self.pending
            && let Some(o) = self
                .group_of(p)
                .and_then(|g| g.options.iter().find(|o| o.field == p))
        {
            map.entry(p.to_string()).or_default().push(o.empty.into());
        }
        map
    }

    /// Labels of the settings with errors, in form order; an option of a
    /// group without a sub-field row is named by its group.
    fn error_labels(&self, errors: &BTreeMap<String, Vec<String>>) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        for f in self.draft.command.spec().fields {
            if !errors.contains_key(f.id) {
                continue;
            }
            let label = match self.group_of(f.id) {
                Some(g) if !self.rows().contains(&Row::Sub(f)) => g.label,
                _ => f.label,
            };
            if !out.contains(&label) {
                out.push(label);
            }
        }
        out
    }

    fn select_field(&mut self, id: &str) {
        let group = self.group_of(id);
        if let Some(f) = self.field(id)
            && f.level == Level::Advanced
            && group.is_none()
        {
            self.advanced_open = true;
        }
        let rows = self.rows();
        let at = rows
            .iter()
            .position(|r| matches!(r, Row::Field(f) | Row::Sub(f) if f.id == id))
            .or_else(|| {
                let g = group?;
                rows.iter()
                    .position(|r| matches!(r, Row::Group(x) if x.id == g.id))
            });
        if let Some(i) = at {
            self.cursor = i;
        }
    }

    fn select_first_error(&mut self) {
        let errors = self.errors();
        let first = self
            .draft
            .command
            .spec()
            .fields
            .iter()
            .find(|f| errors.contains_key(f.id))
            .map(|f| f.id);
        if let Some(id) = first {
            self.select_field(id);
        }
    }

    fn set(&mut self, f: &FieldSpec, value: Option<String>) {
        if f.id == AI_PROVIDER {
            // The user owns the provider now; clearing it declines the pin.
            self.draft.pin = if value.is_some() {
                ProviderPin::No
            } else {
                ProviderPin::Declined
            };
        }
        match value {
            Some(v) => self.draft.values.insert(f.id.to_string(), v),
            None => self.draft.values.remove(f.id),
        };
        // A base URL replaces the pin, and clearing it brings the pin back.
        self.draft.sync_provider_pin(self.config_route);
    }

    fn review(&mut self, ctx: &Ctx) -> Action {
        let errors = self.errors();
        if errors.is_empty() {
            return Action::Push(Box::new(
                ReviewScreen::new(self.draft.clone(), ctx).opened_from_form(),
            ));
        }
        let labels = self.error_labels(&errors);
        self.select_first_error();
        let n = labels.len();
        Action::err(format!(
            "Fix {n} setting{} before the review: {}.",
            if n == 1 { "" } else { "s" },
            labels.join(", ")
        ))
    }

    /// The values a choice or toggle row steps through: the default first.
    /// A choice equal to the default is not offered apart from it:
    /// it would set a flag that changes nothing.
    fn steps(f: &FieldSpec) -> Vec<Option<String>> {
        match f.kind {
            Kind::Choice(opts) => std::iter::once(None)
                .chain(
                    opts.iter()
                        .filter(|o| f.default_choice() != Some(**o))
                        .map(|o| Some(o.to_string())),
                )
                .collect(),
            Kind::Toggle => vec![None, Some("true".into())],
            _ => Vec::new(),
        }
    }

    fn step_text(f: &FieldSpec, v: &Option<String>, t: &Theme) -> String {
        match (f.kind, v) {
            (Kind::Toggle, Some(_)) => format!("{} on", t.g.toggle_on),
            (Kind::Toggle, None) => format!("{} off", t.g.toggle_off),
            (_, Some(v)) => shown(&f.choice_text(v), t),
            // DESIGN.md §6 Default versus changed: the default value alone,
            // in the same words as the choices; no marker says it is one.
            (_, None) => match f.default_choice() {
                Some(d) => f.choice_text(d).to_string(),
                None => f.default.to_string(),
            },
        }
    }

    fn choice_step(&mut self, f: &'static FieldSpec, dir: i32) {
        let steps = Self::steps(f);
        if steps.is_empty() {
            return;
        }
        let cur = self.draft.values.get(f.id).cloned();
        let pos = steps.iter().position(|s| *s == cur).unwrap_or(0) as i32;
        let next = (pos + dir).rem_euclid(steps.len() as i32) as usize;
        self.set(f, steps[next].clone());
    }

    fn open_group_options(&mut self, g: &'static Group) {
        let default = g.default_for(&self.draft.values);
        let options = std::iter::once(&default)
            .chain(g.options)
            .enumerate()
            .map(|(k, o)| (Some(k.to_string()), o.label.to_string()))
            .collect();
        self.options = Some(OptionList {
            target: Target::Group(g),
            title: g.label,
            options,
            cursor: self.chosen(g),
        });
    }

    fn open_options(&mut self, f: &'static FieldSpec, t: &Theme) {
        let steps = Self::steps(f);
        let cur = self.draft.values.get(f.id).cloned();
        let cursor = steps.iter().position(|s| *s == cur).unwrap_or(0);
        let options = steps
            .into_iter()
            .map(|s| {
                let text = Self::step_text(f, &s, t);
                (s, text)
            })
            .collect();
        self.options = Some(OptionList {
            target: Target::Field(f),
            title: f.label,
            options,
            cursor,
        });
    }

    fn start_edit(&mut self, f: &'static FieldSpec) {
        let raw = self.draft.values.get(f.id).cloned().unwrap_or_default();
        let editor = match f.kind {
            Kind::Repeatable(_) => Editor {
                field: f,
                input: LineInput::default().with_controls(),
                lines: if raw.is_empty() {
                    Vec::new()
                } else {
                    raw.split('\n').map(String::from).collect()
                },
            },
            Kind::OptionalInteger { .. } if raw == "true" => Editor {
                field: f,
                input: LineInput::default().with_controls(),
                lines: Vec::new(),
            },
            _ => Editor {
                field: f,
                input: LineInput::new(&raw).with_controls(),
                lines: Vec::new(),
            },
        };
        self.editor = Some(editor);
    }

    fn edit_or_activate(&mut self, ctx: &Ctx) -> Action {
        match self.selected() {
            Row::Button => self.review(ctx),
            Row::Advanced => {
                self.advanced_open = !self.advanced_open;
                Action::None
            }
            Row::Field(f) | Row::Sub(f) => {
                match f.kind {
                    // Enter never changes a value: it opens the option list.
                    Kind::Toggle | Kind::Choice(_) => self.open_options(f, &ctx.theme),
                    _ => self.start_edit(f),
                }
                Action::None
            }
            Row::Group(g) | Row::Radio(g, _) => {
                self.open_group_options(g);
                Action::None
            }
        }
    }

    fn toggle(&mut self, f: &'static FieldSpec) {
        let on = self.draft.values.contains_key(f.id);
        match f.kind {
            Kind::Toggle => self.set(f, (!on).then(|| "true".to_string())),
            Kind::OptionalInteger { .. } => {
                let is_true = self.draft.values.get(f.id).is_some_and(|v| v == "true");
                self.set(f, (!is_true).then(|| "true".to_string()));
            }
            Kind::Choice(_) => self.choice_step(f, 1),
            _ => {}
        }
    }

    /// The value text of a row and whether it is changed. A default reads
    /// as the value alone, in text; a project-id left empty shows the
    /// project the launch will add.
    fn value_text(&self, f: &FieldSpec, selected: bool, ctx: &Ctx) -> (String, bool) {
        let t = &ctx.theme;
        let raw = self.draft.values.get(f.id);
        let changed = raw.is_some();
        let text = match (f.kind, raw) {
            (Kind::OptionalInteger { .. }, Some(v)) if v == "true" => "on, all files".to_string(),
            (Kind::Repeatable(_), Some(v)) => {
                shown(&v.split('\n').collect::<Vec<_>>().join(", "), t)
            }
            (Kind::Toggle, _) | (Kind::Choice(_), _) => Self::step_text(f, &raw.cloned(), t),
            (_, Some(v)) if self.draft.is_pinned(f.id) => {
                format!("{} ({PINNED})", shown(v, t))
            }
            (_, Some(v)) => shown(v, t),
            (_, None) if f.id == "project-id" => {
                let filled = launch::with_current_project(&self.draft, ctx);
                match filled.values.get("project-id") {
                    Some(p) => format!("{} (current project)", shown(p, t)),
                    None => f.default.to_string(),
                }
            }
            // A required field says so in its default text: 'none (required)'.
            (_, None) => f.default.to_string(),
        };
        let text = match f.kind {
            Kind::Choice(_) | Kind::Toggle if selected => {
                format!("{} {text} {}", t.g.choice_l, t.g.choice_r)
            }
            _ => text,
        };
        (text, changed)
    }

    /// Whether the selected row's value is cut in its cell.
    fn value_cut(&self, f: &FieldSpec, ctx: &Ctx, cells: usize) -> Option<String> {
        let (text, _) = self.value_text(f, false, ctx);
        let room = cells.saturating_sub(VALUE_X + 1);
        (width(&text) > room).then_some(text)
    }

    /// The form rows as lines for the row area (b+1): (row index, line).
    /// Errors follow their field. Also the cursor position while typing.
    fn lines(&self, ctx: &Ctx, cells: usize) -> (Vec<RowLine>, Option<(usize, usize)>) {
        let t = &ctx.theme;
        let errors = self.errors();
        let mut out = Vec::new();
        let mut cursor_pos = None;
        // The last cell of the row area is the right padding.
        let value_w = cells.saturating_sub(VALUE_X + 1);
        for (i, row) in self.rows().into_iter().enumerate() {
            let sel = i == self.cursor;
            match row {
                Row::Group(g) if self.recipe_owns(g) => {
                    let marker = Some(Span::styled(t.g.changed, t.changed()));
                    let count = self
                        .draft
                        .recipe_files
                        .as_ref()
                        .map(|f| f.words())
                        .unwrap_or_else(|| "0 files".into());
                    let text = format!("{count} (computed by the recipe)");
                    let spans = vec![
                        Span::raw(pad("Files to read", LABEL_W, t)),
                        Span::styled(fit(&text, value_w, Fit::End, t), t.strong()),
                    ];
                    out.push((Some(i), list_row_cols(t, sel, true, marker, spans, cells)));
                }
                Row::Group(g) => {
                    let chosen = self.chosen(g);
                    let changed = chosen > 0;
                    let marker = changed.then(|| Span::styled(t.g.changed, t.changed()));
                    let mut spans = vec![Span::raw(pad(g.label, LABEL_W, t))];
                    if !self.wide {
                        // Below 120 columns: one choice row with the short
                        // label.
                        let default = g.default_for(&self.draft.values);
                        let o = if chosen == 0 {
                            &default
                        } else {
                            &g.options[chosen - 1]
                        };
                        let mut text = o.short.to_string();
                        if sel {
                            text = format!("{} {text} {}", t.g.choice_l, t.g.choice_r);
                        }
                        let style = if changed { t.strong() } else { t.text() };
                        spans.push(Span::styled(fit(&text, value_w, Fit::End, t), style));
                    }
                    out.push((Some(i), list_row_cols(t, sel, true, marker, spans, cells)));
                    // Errors of options without a sub-field row (two
                    // options set by a preset) go under the group.
                    let shown_sub = (chosen > 0)
                        .then(|| self.sub_field(&g.options[chosen - 1]))
                        .flatten()
                        .map(|f| f.id);
                    let mut msgs: Vec<&String> = Vec::new();
                    for id in g.fields().filter(|id| Some(*id) != shown_sub) {
                        for m in errors.get(id).into_iter().flatten() {
                            if !msgs.contains(&m) {
                                msgs.push(m);
                            }
                        }
                    }
                    for m in msgs {
                        out.extend(error_lines(t, m, cells).into_iter().map(|l| (None, l)));
                    }
                }
                Row::Radio(g, k) => {
                    let on = self.chosen(g) == k;
                    let default = g.default_for(&self.draft.values);
                    let o = if k == 0 { &default } else { &g.options[k - 1] };
                    let radio = if on { t.g.radio_on } else { t.g.radio_off };
                    let text = format!("  {radio} {}", o.label);
                    let style = if on && k > 0 { t.strong() } else { t.text() };
                    let room = cells.saturating_sub(4);
                    let spans = vec![Span::styled(fit(&text, room, Fit::End, t), style)];
                    out.push((Some(i), list_row_cols(t, sel, true, None, spans, cells)));
                }
                Row::Field(f) | Row::Sub(f) => {
                    let editing = self.editor.as_ref().filter(|e| e.field.id == f.id);
                    let changed = self.draft.values.contains_key(f.id);
                    let marker = changed.then(|| Span::styled(t.g.changed, t.changed()));
                    // A sub-field sits under its radio row, indented.
                    let label = match row {
                        Row::Sub(_) => format!("      {}", f.label),
                        _ => f.label.to_string(),
                    };
                    let mut spans = vec![Span::raw(pad(&label, LABEL_W, t))];
                    match editing {
                        Some(e) => {
                            let prefix = if e.lines.is_empty() {
                                String::new()
                            } else {
                                format!("{} {} ", shown(&e.lines.join(", "), t), t.g.dot)
                            };
                            let prefix = fit(&prefix, value_w / 2, Fit::Mid, t);
                            let room = value_w.saturating_sub(width(&prefix)).max(2);
                            // Typed, pasted or preset text is drawn
                            // clean (validation refuses control characters,
                            // but the box shows the value before that); the
                            // cursor counts the cleaned cells.
                            let (shown_text, x) = e.input.view_clean(room - 1, t.ascii);
                            cursor_pos = Some((out.len(), VALUE_X + width(&prefix) + x));
                            spans.push(Span::raw(prefix));
                            spans.push(Span::styled(shown_text, t.input()));
                            let line = list_row_cols(t, sel, false, marker, spans, cells);
                            out.push((Some(i), line));
                        }
                        None => {
                            let (text, _) = self.value_text(f, sel, ctx);
                            let mode = if f.kind == Kind::Path {
                                Fit::Mid
                            } else {
                                Fit::End
                            };
                            let text = fit(&text, value_w, mode, t);
                            let style = if changed { t.strong() } else { t.text() };
                            spans.push(Span::styled(text, style));
                            out.push((Some(i), list_row_cols(t, sel, true, marker, spans, cells)));
                        }
                    }
                    // DESIGN.md §6 Validation: directly under the field,
                    // from the label column: '✗ <label>: <message>'.
                    if let Some(msgs) = errors.get(f.id) {
                        for m in msgs {
                            out.extend(error_lines(t, m, cells).into_iter().map(|l| (None, l)));
                        }
                    }
                }
                Row::Advanced => {
                    let adv: Vec<_> = self.fields(Level::Advanced).collect();
                    let k = adv
                        .iter()
                        .filter(|f| self.draft.values.contains_key(f.id))
                        .count();
                    let bad = adv.iter().filter(|f| errors.contains_key(f.id)).count();
                    let marker = (k > 0).then(|| Span::styled(t.g.changed, t.changed()));
                    let arrow = if self.advanced_open {
                        t.g.open
                    } else {
                        t.g.closed
                    };
                    let mut spans = vec![
                        Span::styled(format!("{arrow} Advanced"), t.strong()),
                        Span::raw(format!(
                            "   {} more {}, {k} changed",
                            adv.len(),
                            if adv.len() == 1 {
                                "setting"
                            } else {
                                "settings"
                            }
                        )),
                    ];
                    if bad > 0 {
                        spans.push(Span::raw("   "));
                        spans.push(Span::styled(t.g.err, t.err()));
                        spans.push(Span::raw(format!(" {bad} to fix")));
                    }
                    out.push((None, Line::default()));
                    out.push((Some(i), list_row_cols(t, sel, true, marker, spans, cells)));
                }
                Row::Button => {
                    out.push((None, Line::default()));
                    let n = errors.len();
                    let label = if ctx.script.is_some() {
                        "Review and print"
                    } else {
                        "Review and run"
                    };
                    let mut spans = vec![button(t, label, sel, n == 0)];
                    if n > 0 {
                        let s = if n == 1 {
                            "1 field needs fixing first".to_string()
                        } else {
                            format!("{n} fields need fixing first")
                        };
                        spans.push(Span::raw(format!("   {s}")));
                    }
                    let cursor = if sel {
                        Span::styled(t.g.sel, t.strong())
                    } else {
                        Span::raw(" ")
                    };
                    let mut all = vec![cursor, Span::raw("  ")];
                    all.extend(spans);
                    out.push((Some(i), Line::from(all)));
                }
            }
        }
        (out, cursor_pos)
    }

    /// The help of the selected row, for the context line and help
    /// (DESIGN.md §8.4): the field or group help, or what the row does.
    fn row_help(&self) -> &'static str {
        match self.selected() {
            Row::Group(g) if self.recipe_owns(g) => {
                "The recipe lists these files again at launch and the review shows them. Choosing other files here drops the recipe."
            }
            Row::Group(g) | Row::Radio(g, _) => g.help,
            Row::Field(f) | Row::Sub(f) => f.help,
            Row::Advanced => "Settings most runs leave alone.",
            Row::Button => {
                "Shows the full command and what it costs. Nothing runs before you confirm there."
            }
        }
    }

    /// The help section of the selected setting (DESIGN.md §8.4): the
    /// whole help text, the flag, the default and, when it is cut in its
    /// row, the full value.
    fn setting_help(&self, ctx: &Ctx) -> Option<crate::ui::help::Section> {
        let mut rows: Vec<(String, String)> = Vec::new();
        let label = match self.selected() {
            Row::Group(g) | Row::Radio(g, _) => {
                rows.push((String::new(), g.help.to_string()));
                let flags: Vec<String> = g
                    .options
                    .iter()
                    .filter_map(|o| option_flag(o, self.field(o.field)))
                    .collect();
                rows.push(("Flags".into(), flags.join(", ")));
                rows.push((
                    "Default".into(),
                    g.default_for(&self.draft.values).label.to_string(),
                ));
                g.label
            }
            Row::Field(f) | Row::Sub(f) => {
                rows.push((String::new(), f.help.to_string()));
                match f.arg {
                    Arg::Flag => rows.push(("Flag".into(), format!("--{}", f.id))),
                    Arg::Positional => rows.push((
                        "Argument".into(),
                        f.id.trim_start_matches("arg:").to_string(),
                    )),
                }
                rows.push(("Default".into(), f.default.to_string()));
                if self.draft.values.contains_key(f.id) {
                    rows.push(("Value".into(), self.value_text(f, false, ctx).0));
                }
                f.label
            }
            Row::Advanced | Row::Button => return None,
        };
        Some((label.to_string(), rows))
    }

    fn command_box(&self, ctx: &Ctx, cells: usize) -> Vec<Line<'static>> {
        let t = &ctx.theme;
        let mut lines = Vec::new();
        match launch::resolve(&self.draft, ctx) {
            Ok((argv, _)) => {
                // The same exact rows as the Review.
                for l in launch::command_rows(&argv, cells, 2, t.g.broken, t.ascii) {
                    lines.push(Line::raw(l));
                }
            }
            Err(launch::LaunchError::Invalid(_)) => {
                for l in wrap(
                    &format!("Fix the settings marked {} to see the command.", t.g.err),
                    cells,
                    0,
                ) {
                    lines.push(Line::raw(l));
                }
            }
            Err(e) => lines.extend(
                wrap(&clean_line(&e.to_string(), t.ascii), cells, 0)
                    .into_iter()
                    .map(Line::raw),
            ),
        }
        // The changed settings are marked on their rows and in this
        // command line; the box does not list them again.
        lines
    }

    /// The line that names the recipe a draft came from.
    fn recipe_line(&self, ctx: &Ctx, cells: usize) -> Option<Line<'static>> {
        let t = &ctx.theme;
        let r = deepsec::recipe(&self.draft.recipe.as_ref()?.id)?;
        let name = fit(r.name, cells.saturating_sub(7), Fit::End, t);
        Some(Line::from(vec![
            Span::raw("Recipe "),
            Span::styled(name, t.strong()),
        ]))
    }

    /// Row 1: 'Model <id>   Thinking <level>' in one row; the model id is
    /// cut in the middle when the row is too narrow. The project is in the
    /// header and on its own row, so the recap leaves it out; a command
    /// without a model has no recap.
    fn recap(&self, ctx: &Ctx, cells: usize) -> Line<'static> {
        let t = &ctx.theme;
        let mut parts: Vec<(String, String)> = Vec::new();
        let mut model_at = None;
        if self.draft.uses_model() {
            model_at = Some(parts.len());
            parts.push((
                "Model".into(),
                shown(&self.draft.model_slug().unwrap_or_else(|| "none".into()), t),
            ));
            parts.push((
                "Thinking".into(),
                self.draft
                    .thinking
                    .map_or("deepsec default (xhigh)", |l| l.as_str())
                    .to_string(),
            ));
        }
        let total: usize = parts
            .iter()
            .map(|(l, v)| width(l) + 1 + width(v))
            .sum::<usize>()
            + 3 * parts.len().saturating_sub(1);
        if total > cells
            && let Some(i) = model_at
        {
            let others = total - width(&parts[i].1);
            let room = cells.saturating_sub(others).max(6);
            parts[i].1 = fit(&parts[i].1, room, Fit::Mid, t);
        }
        let mut spans = Vec::new();
        for (k, (l, v)) in parts.into_iter().enumerate() {
            if k > 0 {
                spans.push(Span::raw("   "));
            }
            spans.push(Span::raw(format!("{l} ")));
            spans.push(Span::raw(v));
        }
        Line::from(spans)
    }

    /// The discard check of q: changed from the defaults and from the
    /// loaded preset.
    fn unsaved(&self) -> usize {
        // deepsec-tui's provider pin is not a change of the user's.
        let values = self.draft.user_values();
        if values.is_empty() || self.loaded.as_ref() == Some(&values) {
            0
        } else {
            values.len()
        }
    }

    fn draw_options(&self, f: &mut Frame, rows: Rect, row_y: Option<u16>, ctx: &Ctx) {
        let Some(list) = &self.options else { return };
        let t = &ctx.theme;
        let h = list.options.len() as u16 + 2;
        let w = list
            .options
            .iter()
            .map(|(_, s)| width(s) + 6)
            .max()
            .unwrap_or(10)
            .max(width(list.title) + 6)
            .min(rows.width as usize) as u16;
        let x = rows.x + (VALUE_X as u16).min(rows.width.saturating_sub(w));
        let ry = row_y.unwrap_or(rows.y);
        // Below the row, or above it when there is no room; never over it.
        let y = if ry + 1 + h <= rows.bottom() {
            ry + 1
        } else {
            ry.saturating_sub(h).max(rows.y)
        };
        let area = Rect::new(x, y, w, h.min(rows.height));
        f.render_widget(Clear, area);
        let block = pane(t, list.title, None, true);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let cells = row_area(inner).width as usize;
        let lines: Vec<Line<'static>> = list
            .options
            .iter()
            .enumerate()
            .map(|(i, (v, text))| {
                let current = match list.target {
                    Target::Field(f) => self.draft.values.get(f.id).cloned() == *v,
                    Target::Group(g) => {
                        !self.recipe_owns(g) && *v == Some(self.chosen(g).to_string())
                    }
                };
                let radio = if current { t.g.radio_on } else { t.g.radio_off };
                list_row_cols(
                    t,
                    i == list.cursor,
                    true,
                    None,
                    vec![Span::raw(format!("{radio} {text}"))],
                    cells,
                )
            })
            .collect();
        let shown: Vec<Line<'static>> = lines
            .into_iter()
            .map(|l| {
                let s = l.to_string();
                if width(&s) > cells {
                    Line::raw(fit(&s, cells, Fit::End, t))
                } else {
                    l
                }
            })
            .collect();
        draw_lines(f, row_area(inner), shown);
    }
}

impl Screen for FormScreen {
    fn title(&self) -> String {
        "Settings".into()
    }

    fn heading(&self) -> String {
        format!("Settings for {}", self.draft.command.name())
    }

    fn crumbs(&self) -> Vec<String> {
        if self.draft.uses_model() {
            vec![self.title()]
        } else {
            vec![self.draft.command.name().into(), self.title()]
        }
    }

    fn keys(&self) -> Vec<KeyId> {
        if self.editor.is_some() {
            return vec![KeyId::Save, KeyId::Cancel, KeyId::F1Help];
        }
        if self.options.is_some() {
            return vec![KeyId::Move, KeyId::PickOption, KeyId::Back];
        }
        // DESIGN.md §5 hint priority: help, review and run, move, edit,
        // back, presets, advanced, default, quit. Keys the table does not
        // list (change, toggle, remove changes) come after default.
        let mut k = vec![KeyId::Run, KeyId::Move];
        let mut extra = Vec::new();
        match self.selected() {
            Row::Group(_) | Row::Radio(..) => {
                k.push(KeyId::Edit);
                extra.extend([KeyId::Change, KeyId::Toggle]);
            }
            Row::Field(f) | Row::Sub(f) => {
                k.push(KeyId::Edit);
                match f.kind {
                    Kind::Toggle | Kind::Choice(_) => extra.extend([KeyId::Change, KeyId::Toggle]),
                    Kind::OptionalInteger { .. } => extra.push(KeyId::Toggle),
                    _ => {}
                }
            }
            Row::Advanced => k.push(KeyId::Edit),
            Row::Button => k.push(KeyId::Press),
        }
        k.extend([KeyId::Back, KeyId::Presets, KeyId::Advanced, KeyId::Reset]);
        k.extend(extra);
        k.extend([KeyId::ResetAll, KeyId::Quit]);
        k
    }

    fn typing(&self) -> bool {
        self.editor.is_some()
    }

    fn help_available(&self) -> bool {
        self.options.is_none()
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        let linked = self.draft.recipe.is_some();
        let action = self.key(key, ev, ctx);
        if linked && self.draft.recipe.is_none() {
            return match action {
                Action::None | Action::Note(_) => Action::warn(RECIPE_DROPPED),
                other => other,
            };
        }
        action
    }
    fn on_text(&mut self, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        let Some(ed) = self.editor.as_mut() else {
            return Action::None;
        };
        let repeatable = matches!(ed.field.kind, Kind::Repeatable(_));
        if repeatable && ev.code == KeyCode::Backspace && ed.input.text().is_empty() {
            if let Some(last) = ed.lines.pop() {
                ed.input.set(&last);
            }
            return Action::None;
        }
        match ed.input.handle(ev) {
            InputEvent::Cancel => self.editor = None,
            InputEvent::Submit if repeatable && !ed.input.text().is_empty() => {
                ed.lines.push(ed.input.text().to_string());
                ed.input.set("");
            }
            InputEvent::Submit => {
                let ed = self.editor.take().expect("editing");
                let value = if repeatable {
                    ed.lines.join("\n")
                } else {
                    ed.input.text().to_string()
                };
                // An empty value means the deepsec default: the key is removed.
                // A group option keeps waiting for its value (DESIGN.md §9).
                if self.group_of(ed.field.id).is_some() {
                    self.pending = value.is_empty().then_some(ed.field.id);
                }
                self.set(ed.field, (!value.is_empty()).then_some(value));
            }
            InputEvent::Edited | InputEvent::Ignored => {}
        }
        Action::None
    }

    fn on_quit(&mut self, _ev: &KeyEvent, ctx: &Ctx) -> Action {
        if self.options.is_some() {
            return Action::None;
        }
        // DESIGN.md §5: q with changed settings asks first.
        let n = self.unsaved();
        if n > 0 && ctx.script.is_none() {
            return Action::Push(Box::new(DiscardDialog::new(n)));
        }
        Action::Quit(crate::app::QUIT_CODE)
    }

    fn on_return(&mut self, value: Box<dyn Any>, ctx: &Ctx) -> Action {
        let value = match value.downcast::<FlowBack>() {
            Ok(back) => {
                // Back from the review: keep what was confirmed there, and
                // put the cursor on the first error (DESIGN.md §8.11).
                self.draft = back.0;
                self.pending = None;
                self.select_first_error();
                return Action::None;
            }
            Err(v) => v,
        };
        let Ok(settings) = value.downcast::<Settings>() else {
            return Action::None;
        };
        // Saved settings replace the recipe's.
        let was_recipe = self.draft.recipe.is_some();
        self.unlink_recipe();
        let current_model = self.draft.model_slug().unwrap_or_else(|| "none".into());
        let current_level = self
            .draft
            .thinking
            .map_or("deepsec default (xhigh)", |l| l.as_str())
            .to_string();
        match self.apply_settings(&settings, ctx) {
            Err(e) => Action::err(e),
            Ok(r)
                if r.dropped.is_empty()
                    && r.bad_thinking.is_none()
                    && r.missing_model.is_none() =>
            {
                if was_recipe {
                    Action::warn(format!("Loaded the saved settings. {RECIPE_DROPPED}"))
                } else {
                    Action::ok("Loaded the saved settings.")
                }
            }
            Ok(r) => {
                // DESIGN.md §8.11 stale preset: one sentence per problem.
                let t = &ctx.theme;
                let mut parts = Vec::new();
                if let Some(m) = &r.missing_model {
                    parts.push(format!(
                        "{} Model {} is no longer in your Pi config; kept {}.",
                        t.g.warn,
                        shown(m, t),
                        shown(&current_model, t)
                    ));
                }
                if let Some(l) = &r.bad_thinking {
                    parts.push(format!(
                        "{} Thinking {} is not offered by {}; kept {current_level}.",
                        t.g.warn,
                        shown(l, t),
                        shown(&self.draft.model_slug().unwrap_or_default(), t)
                    ));
                }
                if !r.dropped.is_empty() {
                    let n = r.dropped.len();
                    let ids: Vec<String> = r.dropped.iter().map(|d| shown(d, t)).collect();
                    parts.push(format!(
                        "{} {n} saved setting{} no longer exist{} and {} skipped: {}.",
                        t.g.warn,
                        if n == 1 { "" } else { "s" },
                        if n == 1 { "s" } else { "" },
                        if n == 1 { "was" } else { "were" },
                        ids.join(", ")
                    ));
                }
                Action::NotePaged(Note {
                    kind: NoteKind::Plain,
                    text: parts.join(" "),
                })
            }
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let wide = ctx.wide();
        self.sync_wide(wide);
        let form_area = if wide {
            Rect {
                width: 78.min(area.width),
                ..area
            }
        } else {
            area
        };
        // The header names the screen ('Settings for <cmd>'), so the box
        // has no title of its own.
        let block = pane(t, "", None, true);
        let inner = block.inner(form_area);
        let rows_full = row_area(inner);
        let w = inner.width as usize;
        let cells = rows_full.width as usize;
        let (lines, cursor_pos) = self.lines(ctx, cells);
        // The recap row and a blank row, for commands with a model.
        let mut heads: Vec<Line<'static>> = self.recipe_line(ctx, w).into_iter().collect();
        let recap = self.recap(ctx, w);
        if recap.width() > 0 {
            heads.push(recap);
        }
        // The head rows and a blank row.
        let head = if heads.is_empty() { 0 } else { heads.len() + 1 };
        let list_h = (inner.height as usize).saturating_sub(head);
        self.page = list_h.max(1);
        let cur_line = lines
            .iter()
            .position(|(i, _)| *i == Some(self.cursor))
            .unwrap_or(0);
        // The focused row and its error lines stay on screen.
        let err_after = lines[cur_line + 1..]
            .iter()
            .take_while(|(i, _)| i.is_none())
            .count()
            .min(list_h.saturating_sub(1));
        let mut off = scroll_offset(cur_line, lines.len(), list_h);
        if cur_line + err_after >= off + list_h {
            off = cur_line + err_after + 1 - list_h;
        }
        let below = lines.len().saturating_sub(off + list_h);
        f.render_widget(pane_marks(block, t, true, off, below), form_area);
        if head > 0 {
            let rows = (head as u16 - 1).min(inner.height);
            draw_lines(f, Rect::new(inner.x, inner.y, inner.width, rows), heads);
        }
        let list_rect = Rect::new(
            rows_full.x,
            inner.y + head as u16,
            rows_full.width,
            list_h as u16,
        );
        let mut sel_y = None;
        let shown_lines: Vec<Line> = lines
            .into_iter()
            .enumerate()
            .skip(off)
            .take(list_h)
            .map(|(k, (_, l))| {
                if k == cur_line {
                    sel_y = Some(list_rect.y + (k - off) as u16);
                }
                l
            })
            .collect();
        draw_lines(f, list_rect, shown_lines);
        if let Some((line, x)) = cursor_pos
            && line >= off
            && line < off + list_h
        {
            f.set_cursor_position(Position::new(
                list_rect.x + x as u16,
                list_rect.y + (line - off) as u16,
            ));
        }
        if wide {
            let r = Rect::new(
                form_area.right(),
                area.y,
                area.width - form_area.width,
                area.height,
            );
            let b = pane(t, "Command line", None, false);
            let bi = b.inner(r);
            f.render_widget(b, r);
            let lines = self.command_box(ctx, bi.width as usize);
            draw_lines(f, bi, lines.into_iter().take(bi.height as usize).collect());
        }
        self.draw_options(f, list_rect, sel_y, ctx);
    }

    /// DESIGN.md §8.4: the help of the selected row (up to 3 rows; the
    /// whole text is under ?), after the full value when the row cuts it.
    /// The keys are on the hint line, so the context line does not repeat
    /// them.
    fn context(&self, ctx: &Ctx) -> Line<'static> {
        let t = &ctx.theme;
        let cols = ctx.size.0;
        let help = vec![Piece::raw(self.row_help())];
        if let Some(e) = &self.editor
            && matches!(e.field.kind, Kind::Repeatable(_))
        {
            let how = "Type one line; enter adds it, enter on an empty line saves them all.";
            return context_clean(vec![vec![Piece::raw(how)], help], t, cols);
        }
        if self.editor.is_some() || self.options.is_some() {
            return context_clean(vec![help], t, cols);
        }
        let cut = match self.selected() {
            Row::Field(f) | Row::Sub(f) => {
                let cells = if ctx.wide() { 78 } else { cols as usize };
                // The row area: the box border and padding off each side,
                // plus the cursor cell.
                self.value_cut(f, ctx, cells.saturating_sub(2))
            }
            _ => None,
        };
        let mut parts = Vec::new();
        if let Some(full) = cut {
            // Already cleaned (value_text).
            parts.push(vec![
                Piece::raw("Value "),
                Piece::raw(clean_line(&full, t.ascii)),
            ]);
        }
        parts.push(help);
        context_clean(parts, t, cols)
    }

    fn help_extra(&self, ctx: &Ctx) -> Vec<crate::ui::help::Section> {
        let mut out: Vec<_> = self.setting_help(ctx).into_iter().collect();
        out.extend(super::review::glossary_help(self.draft.command));
        out
    }
}

impl FormScreen {
    fn key(&mut self, key: KeyId, ev: &KeyEvent, ctx: &Ctx) -> Action {
        self.sync_wide(ctx.wide());
        if let Some(list) = &mut self.options {
            match key {
                KeyId::Move => {
                    if let Some(n) = nav(ev) {
                        list.cursor = apply_nav(list.cursor, list.options.len(), 10, n);
                    }
                }
                KeyId::PickOption => {
                    let target = list.target;
                    let v = list.options[list.cursor].0.clone();
                    self.options = None;
                    match target {
                        Target::Field(f) => self.set(f, v),
                        Target::Group(g) => {
                            let k = v.and_then(|v| v.parse().ok()).unwrap_or(0);
                            self.pick(g, k);
                        }
                    }
                }
                KeyId::Back => self.options = None,
                _ => {}
            }
            return Action::None;
        }
        match key {
            KeyId::Move => {
                if let Some(n) = nav(ev) {
                    self.cursor = apply_nav(self.cursor, self.rows().len(), self.page, n);
                }
                Action::None
            }
            KeyId::Edit | KeyId::Press => self.edit_or_activate(ctx),
            KeyId::Toggle => {
                match self.selected() {
                    Row::Field(f) => self.toggle(f),
                    Row::Group(g) => self.group_step(g, 1),
                    Row::Radio(g, k) => self.pick(g, k),
                    _ => {}
                }
                Action::None
            }
            KeyId::Change => {
                match self.selected() {
                    Row::Field(f) => self.choice_step(f, horizontal(ev)),
                    Row::Group(g) | Row::Radio(g, _) => self.group_step(g, horizontal(ev)),
                    _ => {}
                }
                Action::None
            }
            KeyId::Run => self.review(ctx),
            KeyId::Presets => {
                Action::Push(Box::new(PresetsScreen::new(self.current_settings(), ctx)))
            }
            KeyId::Advanced => {
                let on_adv_field =
                    matches!(self.selected(), Row::Field(f) if f.level == Level::Advanced);
                self.advanced_open = !self.advanced_open;
                if on_adv_field || self.cursor >= self.rows().len() {
                    self.cursor = self
                        .rows()
                        .iter()
                        .position(|r| *r == Row::Advanced)
                        .unwrap_or(0);
                }
                Action::None
            }
            KeyId::Reset => match self.selected() {
                Row::Field(f) => {
                    self.set(f, None);
                    Action::None
                }
                Row::Group(g) | Row::Radio(g, _) => {
                    self.pick(g, 0);
                    Action::None
                }
                Row::Sub(f) => {
                    if let Some(g) = self.group_of(f.id) {
                        self.pick(g, 0);
                        self.select_field(g.id);
                    }
                    Action::None
                }
                _ => Action::note("Select a setting first; d sets it back to the deepsec default."),
            },
            KeyId::ResetAll => {
                if self.draft.user_values().is_empty() && self.draft.pin != ProviderPin::Declined {
                    return Action::note("Every setting already uses its default.");
                }
                self.draft.values.clear();
                self.pending = None;
                // The recipe's own values are gone with the others.
                self.unlink_recipe();
                // deepsec-tui's provider pin is a default too: it comes back.
                self.draft.pin = ProviderPin::No;
                self.draft.sync_provider_pin(self.config_route);
                match self.draft.values.get(AI_PROVIDER) {
                    Some(p) => Action::ok(format!(
                        "Every setting is back to its default: the deepsec default, and Provider for the key and URL {} ({PINNED}).",
                        shown(p, &ctx.theme)
                    )),
                    None => Action::ok("Every setting is back to the deepsec default."),
                }
            }
            KeyId::Back => Action::PopWith(Box::new(FlowBack(self.draft.clone()))),
            _ => Action::None,
        }
    }
}

/// The discard dialog of q on Settings and Review (DESIGN.md §5,
/// `56-discard-dialog`): safe button first and focused; danger border.
pub struct DiscardDialog {
    changed: usize,
    /// 0: Keep editing, 1: Discard and quit.
    focus: usize,
}

impl DiscardDialog {
    pub fn new(changed: usize) -> Self {
        DiscardDialog { changed, focus: 0 }
    }
}

impl Screen for DiscardDialog {
    fn title(&self) -> String {
        "Discard settings".into()
    }

    fn crumbs(&self) -> Vec<String> {
        Vec::new()
    }

    fn keys(&self) -> Vec<KeyId> {
        vec![KeyId::Buttons, KeyId::Press, KeyId::Back]
    }

    fn help_available(&self) -> bool {
        false
    }

    fn overlay(&self) -> bool {
        true
    }

    fn on_key(&mut self, key: KeyId, ev: &KeyEvent, _ctx: &Ctx) -> Action {
        match key {
            KeyId::Buttons => {
                self.focus = (self.focus as i32 + horizontal(ev)).clamp(0, 1) as usize;
                Action::None
            }
            KeyId::Press if self.focus == 1 => Action::Quit(crate::app::QUIT_CODE),
            KeyId::Press | KeyId::Back => Action::Pop,
            _ => Action::None,
        }
    }

    fn on_quit(&mut self, _ev: &KeyEvent, _ctx: &Ctx) -> Action {
        // q again does not discard; the dialog's buttons decide.
        Action::None
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx) {
        let t = &ctx.theme;
        let n = self.changed;
        let title = format!(
            "Discard {n} changed setting{}?",
            if n == 1 { "" } else { "s" }
        );
        let w = (64.min(area.width.saturating_sub(4)) as usize).saturating_sub(4);
        let text = wrap(
            "They are not saved. s on the settings screen saves them as a preset.",
            w.max(10),
            0,
        );
        let rows = text.len() as u16 + 2;
        let inner = dialog(f, area, t, clean_line(&title, t.ascii), rows, true);
        let mut lines: Vec<Line<'static>> = text.into_iter().map(Line::raw).collect();
        lines.push(Line::default());
        lines.push(Line::from(vec![
            button(t, "Keep editing", self.focus == 0, true),
            Span::raw("   "),
            button(t, "Discard and quit", self.focus == 1, true),
        ]));
        draw_lines(f, inner, lines);
    }

    fn context(&self, _ctx: &Ctx) -> Line<'static> {
        if self.focus == 0 {
            Line::raw("enter goes back to the settings.")
        } else {
            Line::raw("enter quits deepsec-tui; the changed settings are lost.")
        }
    }
}

/// The error lines of a field or group, from the label column:
/// '✗ <message>' wrapped (DESIGN.md §6 Validation).
fn error_lines(t: &Theme, m: &str, cells: usize) -> Vec<Line<'static>> {
    let room = cells.saturating_sub(3 + 2).max(10);
    wrap(m, room, 0)
        .into_iter()
        .enumerate()
        .map(|(j, l)| {
            let lead = if j == 0 {
                Span::styled(t.g.err, t.err())
            } else {
                Span::raw(" ")
            };
            Line::from(vec![
                Span::raw("   "),
                lead,
                Span::raw(" "),
                Span::styled(l, t.strong()),
            ])
        })
        .collect()
}

/// The flag of a group option: '--format md-dir', '--diff <value>',
/// '--diff-staged'.
fn option_flag(o: &GroupOption, f: Option<&FieldSpec>) -> Option<String> {
    let f = f?;
    Some(match (o.value, f.kind) {
        (Some(v), _) => format!("--{} {v}", f.id),
        (None, Kind::Toggle) => format!("--{}", f.id),
        (None, _) => format!("--{} <value>", f.id),
    })
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::app::App;
    use crate::deepsec::CommandId;

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn form_rows(cmd: CommandId) -> Vec<String> {
        let ctx = Ctx::for_tests();
        let form = FormScreen::new(Draft::new(cmd), &ctx);
        let mut app = App::new(ctx, Box::new(form));
        screen(&mut app, 120, 36)
            .lines()
            .map(str::to_string)
            .collect()
    }

    // The Advanced row counts its settings in the right
    // number: '1 more setting' (triage, enrich), '<n> more settings' (screen review #11).
    #[test]
    fn advanced_count_uses_the_right_plural() {
        for (cmd, want) in [
            (CommandId::Enrich, "1 more setting, 0 changed"),
            (CommandId::Process, "more settings, 0 changed"),
        ] {
            let rows = form_rows(cmd);
            assert!(rows.iter().any(|r| r.contains(want)), "{cmd:?}: {rows:#?}");
            assert!(
                !rows.iter().any(|r| r.contains("1 more settings")),
                "{cmd:?}"
            );
        }
    }

    // A default value is written once and carries no mark (screen review #11; owner
    // decision 2026-11-25: the word '(default)' goes, DESIGN.md §6 Default versus changed).
    #[test]
    fn default_values_are_written_once_without_a_mark() {
        for cmd in [CommandId::Init, CommandId::InitProject] {
            let rows = form_rows(cmd);
            let f = cmd
                .spec()
                .fields
                .iter()
                .find(|f| f.label == "Code folder")
                .unwrap();
            let row = rows
                .iter()
                .find(|r| r.contains("Code folder"))
                .unwrap_or_else(|| panic!("{cmd:?}: no Code folder row: {rows:#?}"));
            assert_eq!(row.matches(f.default).count(), 1, "{cmd:?}: {row}");
            assert!(!row.contains("(default)"), "{cmd:?}: {row}");
        }
    }

    // DESIGN.md §5: one meaning per key, x removes. The form's x is hinted as
    // removing the changes, not under a label of its own.
    #[test]
    fn reset_all_is_hinted_as_remove() {
        let label = KeyId::ResetAll.def().label;
        assert!(label.starts_with("remove"), "{label}");
        assert_eq!(KeyId::ResetAll.def().key, KeyId::Remove.def().key);
    }

    // The edit box draws its text through clean: an escape sequence in a
    // value (from a preset or a paste) shows as one mark, never as its letters.
    #[test]
    fn edit_box_draws_clean_text() {
        let ctx = Ctx::for_tests();
        let mut draft = Draft::new(CommandId::Scan);
        draft
            .values
            .insert("project-id".into(), "ab\u{1b}[2Jcd".into());
        let form = FormScreen::new(draft, &ctx);
        let mut app = App::new(ctx, Box::new(form));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let text = screen(&mut app, 120, 36);
        assert!(!text.contains("[2J"), "{text}");
        assert!(text.contains("ab\u{FFFD}cd"), "{text}");
    }

    // A tab or another control character typed or pasted into a field
    // (a paste arrives as keys: tab, or ctrl+letter for C0 bytes) is kept, not dropped, so the
    // field shows the same refusal as a preset value with that character (validation 2 defect 5).
    #[test]
    fn typed_control_characters_are_refused_not_dropped() {
        for (key, cp) in [
            (KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), "U+0009"),
            (
                KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
                "U+0007",
            ),
        ] {
            let ctx = Ctx::for_tests();
            let form = FormScreen::new(Draft::new(CommandId::Scan), &ctx);
            let mut app = App::new(ctx, Box::new(form));
            let k =
                |app: &mut App, c: KeyCode| app.handle_key(KeyEvent::new(c, KeyModifiers::NONE));
            k(&mut app, KeyCode::Enter);
            k(&mut app, KeyCode::Char('x'));
            app.handle_key(key);
            k(&mut app, KeyCode::Char('y'));
            // While typing, the character is drawn as a mark, never raw.
            let typing = screen(&mut app, 120, 36);
            assert!(
                !typing.lines().any(|l| l.chars().any(|c| c.is_control())),
                "{typing}"
            );
            k(&mut app, KeyCode::Enter);
            let text = screen(&mut app, 120, 36);
            let want = format!("Project contains a control character ({cp})");
            assert!(text.contains(&want), "{cp}: {text}");
        }
    }

    // Stepping from the default never lands on a value equal to the
    // default (export Format json, init Output format human, triage Severity
    // MEDIUM): the first step picks the next real choice, and stepping back to the
    // default leaves the field unset (no flag, no changed mark).
    #[test]
    fn choice_equal_to_default_is_never_set() {
        let ctx = Ctx::for_tests();
        for (cmd, id, default) in [
            (CommandId::Export, "format", "json"),
            (CommandId::Init, "output", "human"),
            (CommandId::Triage, "severity", "MEDIUM"),
            (CommandId::Metrics, "min-severity", "LOW"),
        ] {
            let mut form = FormScreen::new(Draft::new(cmd), &ctx);
            let f = cmd.spec().field(id).unwrap();
            let Kind::Choice(opts) = f.kind else { panic!() };
            for _ in 0..opts.len() + 2 {
                form.choice_step(f, 1);
                let v = form.draft().values.get(id).map(String::as_str);
                assert_ne!(v, Some(default), "{cmd:?} {id}");
            }
            // One full turn returns to the default: unset.
            let mut form = FormScreen::new(Draft::new(cmd), &ctx);
            form.choice_step(f, 1);
            form.choice_step(f, -1);
            assert_eq!(form.draft().values.get(id), None, "{cmd:?} {id}");
            assert_eq!(f.default_choice(), Some(default), "{cmd:?} {id}");
        }
    }

    // DESIGN.md §9 wording tables: severity choices read 'Critical and up' (a lowest
    // severity) or 'High bug' (an exact one); the flag keeps deepsec's value.
    #[test]
    fn severity_choices_use_the_design_wording() {
        let ctx = Ctx::for_tests();
        let t = &ctx.theme;
        let cases = [
            (
                CommandId::Export,
                "min-severity",
                "CRITICAL",
                "Critical and up",
            ),
            (
                CommandId::Export,
                "min-severity",
                "HIGH_BUG",
                "High bug and up",
            ),
            (CommandId::Export, "min-severity", "LOW", "Low"),
            (CommandId::Export, "only-severity", "HIGH_BUG", "High bug"),
            (CommandId::Enrich, "min-severity", "MEDIUM", "Medium and up"),
            (CommandId::Triage, "severity", "BUG", "Bug"),
        ];
        for (cmd, id, value, text) in cases {
            let f = cmd.spec().field(id).unwrap();
            assert_eq!(FormScreen::step_text(f, &Some(value.into()), t), text);
            let mut d = Draft::new(cmd);
            d.values.insert(id.into(), value.into());
            let argv = d.argv().unwrap();
            let flag = format!("--{id}");
            assert!(
                argv.windows(2)
                    .any(|w| w[0] == flag.as_str() && w[1] == value),
                "{argv:?}"
            );
        }
        let f = CommandId::Triage.spec().field("severity").unwrap();
        assert_eq!(FormScreen::step_text(f, &None, t), "Medium");
    }

    // The wide 'Command line' box shows every argument byte for byte, as the
    // Review does (launch::command_rows): two spaces in a value stay two
    // spaces (for the form).
    #[test]
    fn command_box_keeps_every_byte_of_an_argument() {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join(".deepsec/data")).unwrap();
        std::fs::write(
            root.join(".deepsec/deepsec.config.ts"),
            "export default {};",
        )
        .unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.start_dir = root.clone();
        ctx.workspace = crate::workspace::discover_with_data_root(&root, None).ok();
        assert!(ctx.workspace.is_some());
        let mut draft = Draft::new(CommandId::Process);
        draft.values.insert("filter".into(), "src/a  b".into());
        let form = FormScreen::new(draft, &ctx);
        let text: String = form
            .command_box(&ctx, 60)
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("--filter 'src/a  b'"), "{text}");
    }

    // The provider pin is a default (user decision 2026-11-25): x removes the
    // user's changes and a cleared pin, and the pin comes back.
    #[test]
    fn reset_all_keeps_the_provider_pin() {
        let ctx = Ctx::for_tests();
        let mut draft = Draft::new(CommandId::Process);
        draft.model = Some(ModelChoice {
            provider: "zai".into(),
            id: "m1".into(),
            name: None,
        });
        let mut form = FormScreen::new(draft, &ctx);
        assert!(form.draft().is_pinned(AI_PROVIDER));
        let f = CommandId::Process.spec().field(AI_PROVIDER).unwrap();
        form.set(f, None);
        form.set(
            CommandId::Process.spec().field("concurrency").unwrap(),
            Some("2".into()),
        );
        assert_eq!(form.draft().values.get(AI_PROVIDER), None);
        let x = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        form.on_key(KeyId::ResetAll, &x, &ctx);
        assert_eq!(form.draft().values.len(), 1);
        assert!(form.draft().is_pinned(AI_PROVIDER));
        assert_eq!(form.unsaved(), 0);
    }
}
