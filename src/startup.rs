//! What main does with parsed arguments: script mode, or the app.

use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::app::ctx::{Ctx, PiState, ProgramLookup, find_program};
use crate::app::screens::{error::ErrorScreen, first_step, home::HomeScreen};
use crate::app::{App, draft::Draft};
use crate::cli::{Cli, Mode, help_text};
use crate::config::{self, Baseline};
use crate::deepsec::ModelUse;
use crate::script;
use crate::tui::{self, Exit};
use crate::ui::clean::clean;
use crate::ui::theme::{Theme, ThemeEnv};
use crate::workspace;

/// The catalog deepsec itself uses: the Pi copy that deepsec's package
/// loads (deepsec does not use a globally installed Pi). The `deepsec` on
/// PATH is followed through its symlink to `<package>/dist`, and the copy is
/// resolved from `<package>` as Node would ([`config::bundled_baseline`]).
/// Without deepsec or its copy: the Pi on PATH ([`Baseline::Discover`]).
pub fn deepsec_baseline(path_env: Option<&std::ffi::OsStr>) -> Baseline {
    match find_program(std::ffi::OsStr::new("deepsec"), path_env, &[]) {
        ProgramLookup::Found(p) => baseline_of(&p),
        _ => Baseline::Discover,
    }
}

/// The catalog of the Pi copy bundled with this deepsec program (an
/// absolute path, the one every launch starts; audit finding 1).
pub fn baseline_of(program: &Path) -> Baseline {
    // The program's folder alone as PATH finds exactly this program.
    program
        .parent()
        .and_then(|dir| workspace::locate_deepsec_dist(Some(dir.as_os_str())))
        .and_then(|dist| dist.parent().and_then(config::bundled_baseline))
        .map_or(Baseline::Discover, Baseline::Dir)
}

/// One message for stderr, cleaned of control characters (audit finding
/// 2): text from the Pi config, presets or paths cannot drive the terminal.
pub fn err_line(prefix: &str, text: &str, ascii: bool) -> String {
    format!("{prefix}: {}", clean(text, ascii))
}

/// Write to stdout; a closed pipe is not an error (baseline D11).
pub fn write_stdout(text: &str) -> i32 {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|_| out.flush()) {
        Ok(()) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(e) => {
            eprintln!(
                "error: cannot write output: {}",
                clean(&e.to_string(), true)
            );
            1
        }
    }
}

fn absolute(start: &Path, p: PathBuf) -> PathBuf {
    if p.is_absolute() { p } else { start.join(p) }
}

fn load(
    agent_dir: &Path,
    baseline: &Baseline,
    ascii: bool,
) -> Result<config::Config, config::LoadError> {
    let r = config::load(agent_dir, baseline);
    if let Ok(c) = &r {
        for w in &c.warnings {
            eprintln!("{}", err_line("warning", &w.to_string(), ascii));
        }
    }
    r
}

pub fn run(cli: Cli) -> i32 {
    match cli.mode {
        Mode::Help => return write_stdout(&help_text()),
        Mode::Version => {
            return write_stdout(&format!("deepsec-tui {}\n", env!("CARGO_PKG_VERSION")));
        }
        _ => {}
    }
    let theme = Theme::detect(&ThemeEnv::from_process(), cli.no_color, cli.ascii);
    let ascii = theme.ascii;
    let start_dir = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!(
                "{}",
                err_line(
                    "error",
                    &format!("cannot read the current folder: {e}"),
                    ascii
                )
            );
            return 2;
        }
    };
    let path_env = std::env::var_os("PATH");
    let agent_dir = absolute(
        &start_dir,
        cli.agent_dir
            .clone()
            .unwrap_or_else(config::default_agent_dir),
    );
    // deepsec is resolved once, to an absolute path; launches, the bundled
    // catalog and the existence check all use it (audit finding 1).
    let program = find_program(
        std::ffi::OsStr::new("deepsec"),
        path_env.as_deref(),
        &[&start_dir],
    );
    let baseline = match &program {
        ProgramLookup::Found(p) => baseline_of(p),
        _ => Baseline::Discover,
    };

    if let Mode::List { json } = cli.mode {
        return match load(&agent_dir, &baseline, ascii) {
            Ok(cfg) => write_stdout(&script::list_text(&cfg, json)),
            Err(e) => {
                eprintln!("{}", err_line("error", &e.to_string(), ascii));
                2
            }
        };
    }

    let script_cmd = match cli.mode {
        Mode::Script { command } => Some(command),
        _ => None,
    };
    let pi = match script_cmd {
        // A model command in script mode cannot do without the catalog.
        Some(c) if c.spec().model == ModelUse::Pi => match load(&agent_dir, &baseline, ascii) {
            Ok(cfg) => PiState::Loaded(std::sync::Arc::new(cfg)),
            Err(e) => {
                eprintln!("{}", err_line("error", &e.to_string(), ascii));
                return 2;
            }
        },
        Some(_) => PiState::Missing {
            agent_dir: agent_dir.clone(),
        },
        None => PiState::from_load(&agent_dir, load(&agent_dir, &baseline, ascii)),
    };

    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        eprintln!("error: not a terminal — use --list or --json for non-interactive output");
        return 2;
    }

    let mut ctx = Ctx::for_tests();
    ctx.theme = theme;
    ctx.start_dir = start_dir.clone();
    ctx.agent_dir = agent_dir;
    ctx.pi = pi;
    ctx.baseline = baseline;
    ctx.program = match program {
        ProgramLookup::Found(p) => p.into_os_string(),
        _ => OsString::from("deepsec"),
    };
    ctx.path_env = path_env;
    // The real presets folder (Ctx::for_tests points at a temp folder).
    ctx.presets_dir = None;
    ctx.cache_dir = None;
    ctx.script = script_cmd.map(|_| cli.format);
    // Recipe file lists a crashed copy of the tool left behind.
    if let Ok(cache) = ctx.cache_dir() {
        crate::app::launch::sweep_lists(&cache);
    }

    let app = match script_cmd {
        Some(command) => {
            let root = first_step(Draft::new(command), &ctx);
            App::new(ctx, root)
        }
        None => {
            ctx.workspace = workspace::discover(&start_dir).ok();
            let mut errors: Vec<ErrorScreen> = Vec::new();
            if !matches!(ctx.pi, PiState::Loaded(_)) {
                errors.push(ErrorScreen::pi(&ctx, false));
            }
            if ctx.workspace.is_none() {
                errors.push(ErrorScreen::no_workspace(&ctx, true));
            }
            if !ctx.program_found() {
                errors.push(ErrorScreen::no_deepsec(&ctx));
            }
            let mut app = App::new(ctx, Box::new(HomeScreen::new()));
            for e in errors {
                app.push(Box::new(e));
            }
            app
        }
    };
    let format = cli.format;
    match tui::run(app) {
        Ok(Exit::Code(c)) => c,
        Ok(Exit::Signal(sig)) => 128 + sig,
        Ok(Exit::Print(draft)) => match script::format_selection(&draft, format) {
            Ok(text) => write_stdout(&text),
            Err(errs) => {
                for e in errs {
                    eprintln!("{}", err_line("error", &e.to_string(), ascii));
                }
                2
            }
        },
        Err(e) => {
            // The terminal may be gone: a failed write is not a panic.
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                err_line("error", &format!("terminal: {e}"), ascii)
            );
            2
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn touch(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A global node_modules with deepsec, a deepsec link in bin/, and a Pi
    /// catalog under each of `catalogs` (relative to node_modules).
    fn install(catalogs: &[&str]) -> (TempDir, std::ffi::OsString) {
        let tmp = TempDir::new().unwrap();
        let nm = tmp.path().join("node_modules");
        let dist = nm.join("deepsec/dist");
        touch(&dist.join("cli.mjs"), "#!/usr/bin/env node\n");
        // npm and bun install the bin target executable; only an
        // executable deepsec is launched, so only its bundle counts.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dist.join("cli.mjs"), fs::Permissions::from_mode(0o755)).unwrap();
        touch(&dist.join("config.mjs"), "");
        for c in catalogs {
            touch(&nm.join(c).join(".manifest.json"), "{}");
        }
        let bin = tmp.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(dist.join("cli.mjs"), bin.join("deepsec")).unwrap();
        let path = std::env::join_paths([bin]).unwrap();
        (tmp, path)
    }

    fn found(tmp: &TempDir, path: &std::ffi::OsStr) -> Option<PathBuf> {
        match deepsec_baseline(Some(path)) {
            Baseline::Dir(d) => Some(
                d.strip_prefix(fs::canonicalize(tmp.path()).unwrap())
                    .unwrap()
                    .to_path_buf(),
            ),
            Baseline::Discover => None,
            Baseline::None => panic!("deepsec_baseline never returns None"),
        }
    }

    // A start-up warning or error from the Pi config reaches
    // stderr without terminal controls (audit finding 2).
    #[test]
    fn stderr_messages_are_cleaned() {
        let w = "settings.json: No models match pattern \"a\u{1b}]52;c;Ww==\u{7}b\u{1b}[2J\"";
        let line = err_line("warning", w, true);
        assert!(!line.chars().any(|c| c.is_control()), "{line:?}");
        assert!(line.starts_with("warning: settings.json: No models match"));
    }

    const NESTED: &str = "deepsec/node_modules/@earendil-works/pi-coding-agent/node_modules/@earendil-works/pi-ai/dist/providers/data";

    // The catalog is the pi-ai that deepsec's own Pi copy loads: Pi's nested
    // pi-ai first, even when a global Pi is installed next to deepsec.
    #[test]
    fn baseline_is_the_pi_copy_bundled_with_deepsec() {
        let (tmp, path) = install(&[NESTED, "@earendil-works/pi-ai/dist/providers/data"]);
        fs::create_dir_all(
            tmp.path()
                .join("node_modules/@earendil-works/pi-coding-agent"),
        )
        .unwrap();
        assert_eq!(
            found(&tmp, &path),
            Some(PathBuf::from("node_modules").join(NESTED))
        );
    }

    // A hoisted install (Pi and pi-ai next to deepsec, as npm or bun may lay
    // it out) is found the way Node resolves it.
    #[test]
    fn baseline_follows_node_resolution_for_a_hoisted_install() {
        let (tmp, path) = install(&["@earendil-works/pi-ai/dist/providers/data"]);
        fs::create_dir_all(
            tmp.path()
                .join("node_modules/@earendil-works/pi-coding-agent"),
        )
        .unwrap();
        assert_eq!(
            found(&tmp, &path),
            Some(PathBuf::from(
                "node_modules/@earendil-works/pi-ai/dist/providers/data"
            ))
        );
    }

    // deepsec missing at start and installed later: the app's
    // next tick takes the absolute path by the start rule and reloads the
    // Pi catalog from that program's bundled Pi (audit A1).
    #[test]
    fn deepsec_found_later_is_adopted_with_its_catalog() {
        use crate::app::ctx::{Ctx, PiState};
        let (tmp, path) = install(&[NESTED]);
        fs::create_dir_all(
            tmp.path()
                .join("node_modules/@earendil-works/pi-coding-agent"),
        )
        .unwrap();
        let agent = tmp.path().join("agent");
        fs::create_dir_all(&agent).unwrap();
        fs::write(
            agent.join("models.json"),
            r#"{"providers": {"alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions", "models": [{"id": "a1"}]}}}"#,
        )
        .unwrap();
        let empty = TempDir::new().unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.agent_dir = agent.clone();
        ctx.pi = PiState::Missing { agent_dir: agent };
        ctx.path_env = Some(empty.path().as_os_str().to_owned());
        let mut app = crate::app::App::new(ctx, Box::new(HomeScreen::new()));
        app.tick();
        assert_eq!(app.ctx.program, OsString::from("deepsec"));
        assert!(matches!(app.ctx.baseline, Baseline::None));
        app.ctx.path_env = Some(path);
        app.tick();
        let program = PathBuf::from(&app.ctx.program);
        assert!(program.is_absolute(), "{program:?}");
        assert_eq!(program, tmp.path().join("bin/deepsec"));
        match &app.ctx.baseline {
            Baseline::Dir(d) => assert!(d.ends_with(NESTED), "{d:?}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(app.ctx.pi, PiState::Loaded(_)));
    }

    // Without deepsec's Pi copy (or without deepsec), the Pi on PATH is used.
    #[test]
    fn baseline_falls_back_to_the_pi_on_path() {
        let (tmp, path) = install(&[]);
        assert_eq!(found(&tmp, &path), None);
        let empty = TempDir::new().unwrap();
        assert!(matches!(
            deepsec_baseline(Some(empty.path().as_os_str())),
            Baseline::Discover
        ));
        assert!(matches!(deepsec_baseline(None), Baseline::Discover));
    }
}
