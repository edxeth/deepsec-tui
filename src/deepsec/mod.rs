//! deepsec 2.3.16 command and flag domain: which commands exist, which
//! flags each one takes, how to check what the user typed, and how to turn
//! a filled form into an argument vector. No UI, no terminal, no file access.
//!
//! Contract shared with the form and the preset store: a filled form is [`Values`], field id ->
//! raw text exactly as typed. A missing key means "deepsec default, emit no
//! flag". Toggles store `"true"`. Repeatable fields store one value per line.
//! The child process is started from the `Vec<OsString>` that [`argv`]
//! returns; [`display`] is only for showing or copying the command line.

mod argv;
mod commands;
mod fields;
mod recipes;
mod rules;
mod thinking;
mod validate;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

pub use argv::{argv, display, quote};
pub use commands::{
    CommandId, CommandSpec, ModelUse, NOT_SAVED, NotSaved, files_chosen, ignored_with_chosen_files,
    not_saved, not_saved_ids, savable,
};
pub use fields::{Arg, FieldSpec, Kind, Level, LineRule, ListItem, MAX_SAFE_INTEGER, TextRule};
pub use recipes::{
    FAILED_LIMIT, FileList, FileSet, Input, LIST_SUFFIX, Recipe, RecipeContext, RecipeError,
    RecipeSettings, Unfit, ids as recipe_ids, list_file_name, list_line_unfit,
    parse_list_file_name, recipe, recipe_of_source, recipes, settings_for,
};
pub use rules::{Cond, Group, GroupOption, Rule};
pub use thinking::{
    ThinkingChoice, ThinkingChoices, ThinkingLevel, UnsupportedLevel, thinking_choices,
};
pub use validate::{FieldError, validate, validate_launch};

/// A filled form: field id -> raw text as the user typed it.
pub type Values = BTreeMap<String, String>;

/// Field id used in [`FieldError`] for the model chosen in the model step.
pub const MODEL_ID: &str = "model";
/// Field id used in [`FieldError`] for the thinking level chosen in the
/// model step.
pub const THINKING_ID: &str = "thinking-level";
