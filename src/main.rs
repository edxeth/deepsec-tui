use std::io::Write;

use deepsec_tui::{cli, startup};

fn main() {
    let code = match cli::parse(std::env::args_os().skip(1)) {
        Ok(c) => startup::run(c),
        Err(e) => {
            eprintln!("{e}");
            eprintln!("{}", cli::usage());
            2
        }
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}
