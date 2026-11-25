//! Checking a filled form, alone or together with the model step.

use std::fmt;

use super::commands::{CommandId, ModelUse};
use super::rules::{Launch, Rule};
use super::thinking::ThinkingLevel;
use super::{MODEL_ID, THINKING_ID, Values};

/// One problem with one field, in plain words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    /// Field id (`concurrency`, `arg:workspace`), or [`MODEL_ID`] /
    /// [`THINKING_ID`] for the model step.
    pub field: String,
    /// What is wrong and how to fix it. Starts with the field's label.
    pub message: String,
}

impl fmt::Display for FieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Check a filled form. Rules that depend on the model step are skipped;
/// use [`validate_launch`] before launching.
pub fn validate(command: CommandId, values: &Values) -> Result<(), Vec<FieldError>> {
    finish(check(command, values, None))
}

/// Check a filled form together with the model step: everything
/// [`validate`] checks, plus whether this command takes a model and
/// thinking level, and the rules that depend on them.
pub fn validate_launch(
    command: CommandId,
    model: Option<&str>,
    thinking: Option<ThinkingLevel>,
    values: &Values,
) -> Result<(), Vec<FieldError>> {
    let spec = command.spec();
    let mut errors = Vec::new();
    if let Some(m) = model {
        if spec.model == ModelUse::None {
            let extra = if command == CommandId::Triage {
                " Triage uses a Claude model; set it in the form instead."
            } else {
                ""
            };
            errors.push(FieldError {
                field: MODEL_ID.into(),
                message: format!(
                    "Model: {} does not use an AI model from Pi.{extra}",
                    spec.name
                ),
            });
        } else if m.chars().any(super::fields::is_control_char) {
            errors.push(FieldError {
                field: MODEL_ID.into(),
                message: "Model: the model name contains a control character that a terminal could act on; check the model id in your Pi config.".into(),
            });
        } else if m.is_empty() || m.chars().any(char::is_whitespace) || m.contains('\0') {
            errors.push(FieldError {
                field: MODEL_ID.into(),
                message: format!(
                    "Model: \"{m}\" is not a model name (it must be one word such as zai/glm-5.2)."
                ),
            });
        }
    }
    if thinking.is_some() && spec.model == ModelUse::None {
        errors.push(FieldError {
            field: THINKING_ID.into(),
            message: format!(
                "Thinking level: {} has no thinking level setting.",
                spec.name
            ),
        });
    }
    let launch = Launch {
        model_chosen: model.is_some(),
        thinking_chosen: thinking.is_some(),
    };
    errors.extend(check(command, values, Some(launch)));
    finish(errors)
}

fn finish(errors: Vec<FieldError>) -> Result<(), Vec<FieldError>> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn check(command: CommandId, values: &Values, launch: Option<Launch>) -> Vec<FieldError> {
    let spec = command.spec();
    let mut errors = Vec::new();
    for key in values.keys() {
        if spec.field(key).is_none() {
            errors.push(FieldError {
                field: key.clone(),
                message: format!("\"{key}\" is not a setting of {}.", spec.name),
            });
        }
    }
    for field in spec.fields {
        match values.get(field.id) {
            None if field.required => errors.push(FieldError {
                field: field.id.into(),
                message: format!("{} is required.", field.label),
            }),
            None => {}
            Some(raw) => {
                if let Err(e) = field.check(raw) {
                    errors.push(FieldError {
                        field: field.id.into(),
                        message: format!("{} {e}.", field.label),
                    });
                }
            }
        }
    }
    for rule in spec.rules {
        match *rule {
            Rule::AtMostOne { fields, why } => {
                let set: Vec<&str> = fields
                    .iter()
                    .copied()
                    .filter(|f| values.contains_key(*f))
                    .collect();
                if set.len() > 1 {
                    for f in set {
                        errors.push(FieldError {
                            field: f.into(),
                            message: why.into(),
                        });
                    }
                }
            }
            Rule::OneOf(group) => {
                let set: Vec<&str> = group.chosen(values).map(|o| o.field).collect();
                if set.len() > 1 {
                    for f in set {
                        errors.push(FieldError {
                            field: f.into(),
                            message: group.why.into(),
                        });
                    }
                }
            }
            Rule::Needs {
                field,
                when,
                needs,
                why,
            } => {
                if when.eval(values, launch) == Some(true)
                    && needs.eval(values, launch) == Some(false)
                {
                    errors.push(FieldError {
                        field: field.into(),
                        message: why.into(),
                    });
                }
            }
            Rule::Conflicts { field, with, why } => {
                if values.contains_key(field) && with.eval(values, launch) == Some(true) {
                    errors.push(FieldError {
                        field: field.into(),
                        message: why.into(),
                    });
                }
            }
        }
    }
    errors
}
