//! Rules between fields. Each rule in the command table cites the deepsec
//! source line it comes from.

use super::Values;

/// A condition on the filled form (and, for the last two, on the model step).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
    /// The field has a value.
    Set(&'static str),
    /// The field has exactly this value.
    Is(&'static str, &'static str),
    /// The field has one of these values.
    In(&'static str, &'static [&'static str]),
    /// At least one of these fields has a value.
    AnySet(&'static [&'static str]),
    /// Every one of these fields has a value.
    AllSet(&'static [&'static str]),
    /// A model was chosen in the model step.
    ModelChosen,
    /// A thinking level was chosen in the model step.
    ThinkingChosen,
}

/// A rule between fields. A broken rule becomes a [`super::FieldError`] on
/// the named field (or on every set field for [`Rule::AtMostOne`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// At most one of these fields may be set.
    AtMostOne {
        fields: &'static [&'static str],
        why: &'static str,
    },
    /// When `when` holds, `needs` must hold too; the error goes on `field`.
    Needs {
        field: &'static str,
        when: Cond,
        needs: Cond,
        why: &'static str,
    },
    /// `field` must not be set while `with` holds (deepsec would ignore one
    /// of them, which changes what the user asked for).
    Conflicts {
        field: &'static str,
        with: Cond,
        why: &'static str,
    },
    /// Mutually exclusive inputs that the form shows as one choice
    /// (DESIGN.md §8.4 exclusive group). Validation allows at most one
    /// chosen option, like [`Rule::AtMostOne`] over the option fields; the
    /// form builds its group rows from the same table.
    OneOf(&'static Group),
}

/// An exclusive group: a default (no flag) plus options, each one field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    /// Group id, never a field id.
    pub id: &'static str,
    /// Label of the group row (≤ 30 cells).
    pub label: &'static str,
    pub help: &'static str,
    /// The default option: no flag.
    pub default: GroupOption,
    pub options: &'static [GroupOption],
    /// The error on each chosen option when more than one is chosen.
    pub why: &'static str,
}

/// One option of a [`Group`]. With `value` the option stores that value in
/// `field` (a choice field); without it the option is the field itself: a
/// toggle stores "true", any other kind takes its value in a sub-field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupOption {
    /// "" for the default option.
    pub field: &'static str,
    pub value: Option<&'static str>,
    /// Radio row label at 120+ columns (≤ 30 cells after the radio mark).
    pub label: &'static str,
    /// Value text of the one choice row below 120 columns.
    pub short: &'static str,
    /// The sub-field error while the option is chosen and its value empty.
    pub empty: &'static str,
}

impl GroupOption {
    /// The option is chosen in these values.
    pub fn chosen(&self, values: &Values) -> bool {
        match (self.field, self.value) {
            ("", _) => false,
            (f, Some(v)) => values.get(f).is_some_and(|x| x == v),
            (f, None) => values.contains_key(f),
        }
    }
}

impl Group {
    /// The option fields, in table order.
    pub fn fields(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.options.iter().map(|o| o.field)
    }

    /// The options chosen in these values, in table order.
    pub fn chosen<'a>(&'a self, values: &'a Values) -> impl Iterator<Item = &'a GroupOption> {
        self.options.iter().filter(|o| o.chosen(values))
    }

    /// The default option as these values make it read: process's files
    /// without a choice are the waiting files, but with Redo finished files
    /// (`--reinvestigate`, a pass) every file is read again (final check
    /// item 3: a pass never reads "All waiting files").
    pub fn default_for(&self, values: &Values) -> GroupOption {
        if self.id == "group:files" && values.contains_key("reinvestigate") {
            return GroupOption {
                label: "All files again (Redo finished files is on)",
                short: "All files again",
                ..self.default
            };
        }
        self.default
    }
}

/// What is known about the model step while checking rules. `None` means
/// "not known yet": rules that depend on it are skipped.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Launch {
    pub model_chosen: bool,
    pub thinking_chosen: bool,
}

impl Cond {
    pub(crate) fn eval(self, values: &Values, launch: Option<Launch>) -> Option<bool> {
        let set = |id: &str| values.contains_key(id);
        Some(match self {
            Cond::Set(id) => set(id),
            Cond::Is(id, v) => values.get(id).is_some_and(|x| x == v),
            Cond::In(id, vs) => values.get(id).is_some_and(|x| vs.contains(&x.as_str())),
            Cond::AnySet(ids) => ids.iter().any(|id| set(id)),
            Cond::AllSet(ids) => ids.iter().all(|id| set(id)),
            Cond::ModelChosen => launch?.model_chosen,
            Cond::ThinkingChosen => launch?.thinking_chosen,
        })
    }
}
