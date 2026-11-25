//! Building the argument vector and its shell-quoted display form.

use std::borrow::Cow;
use std::ffi::OsString;

use super::Values;
use super::commands::{CommandId, ModelUse};
use super::fields::{Arg, Kind};
use super::thinking::ThinkingLevel;
use super::validate::{FieldError, validate_launch};

/// deepsec's default workspace folder (initCommand: `opts.workspace ??
/// ".deepsec"`, cli.mjs 77902). Emitted when only the second positional of
/// `init` is set, so that it lands in the right place.
const INIT_DEFAULT_WORKSPACE: &str = ".deepsec";

/// Arguments for `deepsec` (without the program name): the command name,
/// then `--agent pi`, `--model` and `--thinking-level` for Pi commands,
/// then each set field in table order as `--flag value` (toggles as
/// `--flag`, repeatable fields once per line), then `--` and the
/// positionals. Refuses to build anything when [`validate_launch`] fails.
pub fn argv(
    command: CommandId,
    model: Option<&str>,
    thinking: Option<ThinkingLevel>,
    values: &Values,
) -> Result<Vec<OsString>, Vec<FieldError>> {
    validate_launch(command, model, thinking, values)?;
    let spec = command.spec();
    let mut out: Vec<OsString> = vec![spec.name.into()];
    if spec.model == ModelUse::Pi {
        out.push("--agent".into());
        out.push("pi".into());
        if let Some(m) = model {
            out.push("--model".into());
            out.push(m.into());
        }
        if let Some(t) = thinking {
            out.push("--thinking-level".into());
            out.push(t.as_str().into());
        }
    }
    for field in spec.flags() {
        let Some(raw) = values.get(field.id) else {
            continue;
        };
        let flag = format!("--{}", field.id);
        match field.kind {
            Kind::Toggle => out.push(flag.into()),
            Kind::OptionalInteger { .. } if raw == "true" => out.push(flag.into()),
            Kind::Repeatable(_) => {
                for line in raw.split('\n') {
                    out.push(flag.clone().into());
                    out.push(line.into());
                }
            }
            _ => {
                out.push(flag.into());
                out.push(raw.into());
            }
        }
    }
    let positionals: Vec<_> = spec.positionals().collect();
    if let Some(last_set) = positionals.iter().rposition(|f| values.contains_key(f.id)) {
        out.push("--".into());
        for field in &positionals[..=last_set] {
            debug_assert_eq!(field.arg, Arg::Positional);
            match values.get(field.id) {
                Some(raw) => out.push(raw.into()),
                None if command == CommandId::Init && field.id == "arg:workspace" => {
                    out.push(INIT_DEFAULT_WORKSPACE.into())
                }
                None => unreachable!("only init has an optional positional before another"),
            }
        }
    }
    Ok(out)
}

/// One line that a POSIX shell splits back into exactly `argv`: items
/// joined by single spaces, each quoted with [`quote`]. Prepend
/// `deepsec ` to get a runnable command. Non-UTF-8 items are shown lossily
/// (the form only holds UTF-8 text, so [`argv`] never produces them).
pub fn display(argv: &[OsString]) -> String {
    argv.iter()
        .map(|a| quote(&a.to_string_lossy()).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// POSIX shell quoting: safe words stay bare, everything else is wrapped in
/// single quotes with each `'` written as `'\''`.
pub fn quote(s: &str) -> Cow<'_, str> {
    let safe = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:,@%+".contains(&b));
    if safe {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(format!("'{}'", s.replace('\'', "'\\''")))
    }
}
