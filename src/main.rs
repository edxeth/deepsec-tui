mod app;
mod config;
mod output;
mod ui;

use std::path::PathBuf;

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let mut args = std::env::args().skip(1);
    let mut list = false;
    let mut json = false;
    let mut format = String::from("human");
    let mut for_cmd: Option<String> = None;
    let mut agent_dir: PathBuf = config::default_agent_dir();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => list = true,
            "--json" => json = true,
            "--format" => match args.next() {
                Some(f) => format = f,
                None => {
                    eprintln!("--format requires a value: human|slug|deepsec|json");
                    return 2;
                }
            },
            "--for" => match args.next() {
                Some(c)
                    if matches!(
                        c.as_str(),
                        "init" | "setup" | "process" | "revalidate" | "export"
                    ) =>
                {
                    for_cmd = Some(c)
                }
                Some(c) => {
                    eprintln!(
                        "--for must be init, setup, process, revalidate, or export (got {c})"
                    );
                    return 2;
                }
                None => {
                    eprintln!("--for requires a deepsec subcommand name");
                    return 2;
                }
            },
            "--agent-dir" => match args.next() {
                Some(d) => agent_dir = PathBuf::from(d),
                None => {
                    eprintln!("--agent-dir requires a path");
                    return 2;
                }
            },
            other => {
                eprintln!("unknown argument: {other}");
                eprintln!(
                    "usage: deepsec-tui [--list] [--json] [--format human|slug|deepsec|json] [--for init|setup|process|revalidate|export] [--agent-dir <path>]"
                );
                return 2;
            }
        }
    }

    let cfg = match config::load(&agent_dir) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("error: {err}");
            return 2;
        }
    };

    if list || json {
        print!("{}", output::list_text(&cfg, json));
        return 0;
    }

    // The TUI reads keys from stdin and renders on stderr, so the selection
    // can be captured with $(...) while stdout is a pipe.
    if !std::io::IsTerminal::is_terminal(&std::io::stdin())
        || !std::io::IsTerminal::is_terminal(&std::io::stderr())
    {
        eprintln!("error: not a terminal — use --list or --json for non-interactive output");
        return 2;
    }

    // Bare invocation: show the command menu (deepsec-tui then runs deepsec
    // itself). With --for (scripting / the ds wrapper): print-only.
    let menu = for_cmd.is_none();
    match app::run_tui(cfg, &format, for_cmd, menu) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            2
        }
    }
}
