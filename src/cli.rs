//! Command-line arguments. Script mode (--list, --json, --for, --format)
//! keeps the output shapes of earlier versions; see src/script.rs.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::deepsec::{CommandId, ModelUse};

/// What --for prints after the wizard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Human,
    Slug,
    Deepsec,
    Json,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        Some(match s {
            "human" => Format::Human,
            "slug" => Format::Slug,
            "deepsec" => Format::Deepsec,
            "json" => Format::Json,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The app: Home and every command.
    Interactive,
    /// --list or --json: print the model catalog.
    List {
        json: bool,
    },
    /// --for <command>: run the wizard for one command and print the
    /// selection in the chosen format instead of running deepsec.
    Script {
        command: CommandId,
    },
    Help,
    Version,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cli {
    pub mode: Mode,
    pub format: Format,
    pub agent_dir: Option<PathBuf>,
    pub ascii: bool,
    pub no_color: bool,
}

/// Every command of the command table that has a form.
pub fn script_commands() -> Vec<CommandId> {
    CommandId::ALL
        .into_iter()
        .filter(|c| !c.spec().fields.is_empty() || c.spec().model == ModelUse::Pi)
        .collect()
}

fn command_names() -> String {
    script_commands()
        .iter()
        .map(|c| c.name())
        .collect::<Vec<_>>()
        .join("|")
}

/// What an option does once parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flag {
    List,
    Json,
    For,
    Format,
    AgentDir,
    Ascii,
    NoColor,
    Help,
    Version,
}

/// One command-line option: the parser accepts exactly these names, and
/// --help and the usage line are written from the same rows.
struct OptSpec {
    flag: Flag,
    names: &'static [&'static str],
    /// The value placeholder for an option that takes one.
    value: Option<&'static str>,
    /// One plain line for --help.
    help: &'static str,
}

const OPTIONS: [OptSpec; 9] = [
    OptSpec {
        flag: Flag::List,
        names: &["--list"],
        value: None,
        help: "Print the Pi models deepsec can use, as text, and exit.",
    },
    OptSpec {
        flag: Flag::Json,
        names: &["--json"],
        value: None,
        help: "Print the same model list as JSON, and exit.",
    },
    OptSpec {
        flag: Flag::For,
        names: &["--for"],
        value: Some("<command>"),
        help: "Walk the steps for one command and print the choice; nothing runs.",
    },
    OptSpec {
        flag: Flag::Format,
        names: &["--format"],
        value: Some("<format>"),
        help: "What --for prints: human (default), slug, deepsec or json.",
    },
    OptSpec {
        flag: Flag::AgentDir,
        names: &["--agent-dir"],
        value: Some("<path>"),
        help: "Pi config folder to read; deepsec gets the same folder.",
    },
    OptSpec {
        flag: Flag::Ascii,
        names: &["--ascii"],
        value: None,
        help: "Draw with ASCII characters only.",
    },
    OptSpec {
        flag: Flag::NoColor,
        names: &["--no-color"],
        value: None,
        help: "Draw without colour.",
    },
    OptSpec {
        flag: Flag::Help,
        names: &["-h", "--help"],
        value: None,
        help: "Show this help and exit.",
    },
    OptSpec {
        flag: Flag::Version,
        names: &["--version"],
        value: None,
        help: "Show the version and exit.",
    },
];

fn option_named(name: &str) -> Option<&'static OptSpec> {
    OPTIONS.iter().find(|o| o.names.contains(&name))
}

fn option_label(o: &OptSpec) -> String {
    let names = o.names.join(", ");
    match o.value {
        Some(v) => format!("{names} {v}"),
        None => names,
    }
}

pub fn usage() -> String {
    let parts: Vec<String> = OPTIONS
        .iter()
        .map(|o| {
            let name = o.names.last().copied().unwrap_or_default();
            match (o.flag, o.value) {
                (Flag::For, _) => format!("[{name} {}]", command_names()),
                (Flag::Format, _) => format!("[{name} human|slug|deepsec|json]"),
                (_, Some(v)) => format!("[{name} {v}]"),
                (_, None) => format!("[{name}]"),
            }
        })
        .collect();
    format!("usage: deepsec-tui {}", parts.join(" "))
}

pub fn help_text() -> String {
    let width = OPTIONS
        .iter()
        .map(|o| option_label(o).len())
        .max()
        .unwrap_or(0);
    let options: String = OPTIONS
        .iter()
        .map(|o| format!("  {:<width$}  {}\n", option_label(o), o.help))
        .collect();
    format!(
        "deepsec-tui {version}: pick a deepsec command, its model and settings, review the exact command line, and run it.

{usage}

Modes:
  app          No mode option: open on Home in this terminal. The interface is
               drawn on stderr, so stdout stays free for deepsec's own output.
  model list   --list or --json: print the models and exit. No terminal needed.
  script       --for <command>: walk the steps on the terminal, then print the
               choice on stdout. Nothing runs.
  help         -h or --help: print this text and exit.
  version      --version: print the version and exit.

On Home:
  The top block names the next step. Recipes are ready-made checks for
  everyday cases (a first audit that stops before the AI reads files one by
  one, your uncommitted changes, what you are about to push); each opens with
  its settings filled in, and nothing runs before you confirm on its review.
  The guide explains how deepsec works, step by step. Home reads the project
  again by itself while it is on top: every 2 seconds it looks for a change
  without running git; with git hints on, git runs on a change and at least
  every 2 minutes. After 5 minutes without a key or a focus report it looks
  every 30 seconds and runs git only on a change.
  Git hints (reminders about changed files deepsec has not reviewed, and the
  recipes that check them) are off until you trust a project's code folder
  with t on Home. The trust list is trusted.json in the presets folder. Only
  then does deepsec-tui run read-only git commands there, only in the
  repository that was trusted; it needs git {git_major}.{git_minor} or newer.

Stopping a run:
  esc or ctrl+c in the run view asks first. The stop sends SIGINT (deepsec
  marks its run as ended) and SIGKILL 2 seconds later, because deepsec goes
  on with its batches after an interrupt. A batch that finishes before the
  SIGKILL is kept; a batch still running then is lost, also one deepsec
  started in those 2 seconds. deepsec records no cost for a lost batch; the
  provider may still charge for the part it did. The stop reaches every
  process of deepsec's process group; one it could not end is named with
  its process id. A SIGTERM or SIGHUP to deepsec-tui during a run ends it
  the same way.

Options:
{options}
Commands for --for: {commands}.

Script formats (--format, for --for):
  human    the model and its name, the thinking level, the Pi model with level
           (provider/model:level) and the deepsec flags, one per line (default)
  slug     only the Pi model with level, such as zai/glm-5.3:high; only for
           commands that use a model
  deepsec  only the deepsec flags, shell-quoted, without the command name
  json     one JSON object: command, provider, model, thinking, argv, values
           and the chosen settings
  A command without a model prints its flags for human and deepsec.
  slug, deepsec and json print the ids exactly; an id with a control
  character is refused (exit 2). human is cleaned for the terminal.
  Script mode never adds the provider pin (--ai-provider) that the app sets
  for process and revalidate: the flags hold it only when you set it.

Environment:
  PI_CODING_AGENT_DIR  Pi config folder when --agent-dir is not given (~ allowed).
  PI_AGENT_DIR         Older name, read when PI_CODING_AGENT_DIR is unset or empty;
                       else ~/.pi/agent.
  DEEPSEC_DATA_ROOT    deepsec's data folder, relative to the workspace; else data.
  DEEPSEC_DATA_BRANCH  Branch that enrich pushes, shown on its review; else main.
  XDG_CONFIG_HOME      Presets and trusted.json live in $XDG_CONFIG_HOME/deepsec-tui
                       (an absolute path), else ~/.config/deepsec-tui. The
                       folder may be a link to a folder of your own.
  XDG_CACHE_HOME       The file lists that recipes pass to deepsec are written to
                       $XDG_CACHE_HOME/deepsec-tui/lists (an absolute path),
                       else ~/.cache/deepsec-tui/lists; each is removed after
                       its run. The cache folder may be a link to a folder of
                       your own; it is resolved once for each list. Pull-request comments without a path of your
                       own go to pr-comment-*.md files in that cache folder,
                       one per run; they are never removed, so delete them
                       when you no longer need them.
  NO_COLOR             Set and not empty: draw without colour, like --no-color.
  DEEPSEC_TUI_ASCII    1: draw with ASCII, like --ascii. ASCII is also used with
                       TERM=linux or dumb, a locale that is not UTF-8, or a zh,
                       ja or ko locale. TERM=dumb also drops colour.
  PATH                 Where deepsec and pi are found.
If a symbol shows as a box or a question mark, start with --ascii.

Exit codes:
  0        help, version, the model list or the script choice was printed
  1        you quit with q or ctrl+c (except on a finished run), --for was
           cancelled, or stdout could not be written
  2        bad arguments, a Pi config that cannot be read (--list, --json,
           --for with a model), a script choice deepsec would refuse, not a
           terminal, or a terminal error
  <code>   q on a finished run in the run view: deepsec's own exit code
  74       q on a finished run that deepsec ended with 0, when the copy of
           its output to a redirected stdout failed or did not finish (a
           reader that closed the pipe keeps deepsec's code)
  128+n    ended by signal n (129: the terminal went away)

Examples:
  deepsec-tui                       app
  deepsec-tui --list                model list (--json > models.json for JSON)
  eval \"deepsec process $(deepsec-tui --for process --format deepsec)\"
                                    script: choose, then run it yourself
  deepsec-tui --help                help
  deepsec-tui --version             version
",
        version = env!("CARGO_PKG_VERSION"),
        usage = usage(),
        commands = command_names().replace('|', ", "),
        git_major = crate::gitfacts::MIN_VERSION.0,
        git_minor = crate::gitfacts::MIN_VERSION.1,
    )
}

/// Parse the arguments (without the program name). An error is the message
/// to print before the usage line; the exit code is 2.
pub fn parse<I: IntoIterator<Item = OsString>>(args: I) -> Result<Cli, String> {
    let mut args = args.into_iter();
    let mut list = false;
    let mut json = false;
    let mut format: Option<Format> = None;
    let mut for_cmd: Option<CommandId> = None;
    let mut agent_dir = None;
    let mut ascii = false;
    let mut no_color = false;
    let mut help = false;
    let mut version = false;
    while let Some(raw) = args.next() {
        let Some(arg) = raw.to_str() else {
            return Err(format!("unknown argument: {}", raw.to_string_lossy()));
        };
        let Some(opt) = option_named(arg) else {
            return Err(format!("unknown argument: {arg}"));
        };
        match opt.flag {
            Flag::List => list = true,
            Flag::Json => json = true,
            Flag::Ascii => ascii = true,
            Flag::NoColor => no_color = true,
            Flag::Help => help = true,
            Flag::Version => version = true,
            Flag::Format => {
                let Some(v) = args.next() else {
                    return Err("--format requires a value: human|slug|deepsec|json".into());
                };
                let v = v.to_string_lossy();
                format = Some(Format::parse(&v).ok_or_else(|| {
                    format!("--format must be human, slug, deepsec or json (got {v})")
                })?);
            }
            Flag::For => {
                let Some(v) = args.next() else {
                    return Err("--for requires a deepsec subcommand name".into());
                };
                let v = v.to_string_lossy();
                let cmd = CommandId::from_name(&v)
                    .filter(|c| script_commands().contains(c))
                    .ok_or_else(|| {
                        format!(
                            "--for must be one of {} (got {v})",
                            command_names().replace('|', ", ")
                        )
                    })?;
                for_cmd = Some(cmd);
            }
            Flag::AgentDir => {
                let Some(v) = args.next() else {
                    return Err("--agent-dir requires a path".into());
                };
                agent_dir = Some(PathBuf::from(v));
            }
        }
    }
    if let (Some(cmd), Some(Format::Slug)) = (for_cmd, format)
        && cmd.spec().model != ModelUse::Pi
    {
        return Err(format!(
            "--format slug prints a model, and {} uses none; use human, deepsec or json",
            cmd.name()
        ));
    }
    let mode = if help {
        Mode::Help
    } else if version {
        Mode::Version
    } else if list || json {
        Mode::List { json }
    } else if let Some(command) = for_cmd {
        Mode::Script { command }
    } else {
        Mode::Interactive
    };
    Ok(Cli {
        mode,
        format: format.unwrap_or(Format::Human),
        agent_dir,
        ascii,
        no_color,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Cli, String> {
        parse(args.iter().map(OsString::from))
    }

    // --help, -h and --version were "unknown argument" (exit 2).
    #[test]
    fn help_and_version_are_modes() {
        assert_eq!(p(&["--help"]).unwrap().mode, Mode::Help);
        assert_eq!(p(&["-h"]).unwrap().mode, Mode::Help);
        assert_eq!(p(&["--version"]).unwrap().mode, Mode::Version);
    }

    // An unknown --format was silently treated as human.
    #[test]
    fn unknown_format_is_refused() {
        let e = p(&["--format", "xml"]).unwrap_err();
        assert!(e.contains("xml"), "{e}");
        assert_eq!(p(&["--format", "json"]).unwrap().format, Format::Json);
    }

    // --for accepts every command with a form (enrich was refused), and slug needs a model.
    #[test]
    fn for_accepts_every_form_command() {
        for c in CommandId::ALL {
            let cli = p(&["--for", c.name()]).unwrap();
            assert_eq!(cli.mode, Mode::Script { command: c });
        }
        assert!(p(&["--for", "sandbox"]).is_err());
        assert!(p(&["--for", "export", "--format", "slug"]).is_err());
        assert!(p(&["--for", "process", "--format", "slug"]).is_ok());
    }

    // --help lists every option the parser accepts, each on its own line with
    // its help sentence, and the parser accepts every name the help lists.
    #[test]
    fn help_lists_every_accepted_option() {
        let help = help_text();
        for o in &OPTIONS {
            let line = format!("  {} ", option_label(o));
            assert!(
                help.lines()
                    .any(|l| l.starts_with(&line) && l.ends_with(o.help)),
                "no help line for {}",
                option_label(o)
            );
            for name in o.names {
                let mut args = vec![*name];
                match o.flag {
                    Flag::For => args.push("process"),
                    Flag::Format => args.push("json"),
                    Flag::AgentDir => args.push("/tmp/pi"),
                    _ => {}
                }
                assert!(p(&args).is_ok(), "{name} is refused");
                assert!(usage().contains(o.names.last().unwrap()), "{name}");
            }
        }
        // Every `--x` word in the help names an accepted option.
        for word in help.split(|c: char| c.is_whitespace() || c == ',' || c == '[' || c == ']') {
            if word.starts_with("--")
                && word.len() > 2
                && word
                    .chars()
                    .skip(2)
                    .all(|c| c.is_ascii_lowercase() || c == '-')
            {
                assert!(
                    option_named(word).is_some(),
                    "help names unknown option {word}"
                );
            }
        }
    }

    // The help names what the app reads besides deepsec: git (off until a code folder is trusted,
    // with the git version the reader needs), the recipes and the guide, and the folders and
    // variables of its own files (trust list, cache).
    #[test]
    fn help_names_git_hints_recipes_and_the_cache() {
        let help = help_text();
        let (major, minor) = crate::gitfacts::MIN_VERSION;
        for words in [
            "Git hints",
            "trusted.json",
            "recipes",
            "guide",
            "XDG_CACHE_HOME",
            &format!("git {major}.{minor} or newer"),
        ] {
            assert!(help.contains(words), "{words} missing:\n{help}");
        }
    }

    // Script contract: missing values and unknown arguments are errors.
    #[test]
    fn missing_values_and_unknown_arguments() {
        assert_eq!(
            p(&["--format"]).unwrap_err(),
            "--format requires a value: human|slug|deepsec|json"
        );
        assert_eq!(
            p(&["--for"]).unwrap_err(),
            "--for requires a deepsec subcommand name"
        );
        assert_eq!(
            p(&["--agent-dir"]).unwrap_err(),
            "--agent-dir requires a path"
        );
        assert_eq!(p(&["--bogus"]).unwrap_err(), "unknown argument: --bogus");
        assert_eq!(
            p(&["--list", "--json"]).unwrap().mode,
            Mode::List { json: true }
        );
        assert_eq!(p(&[]).unwrap().mode, Mode::Interactive);
    }
}
