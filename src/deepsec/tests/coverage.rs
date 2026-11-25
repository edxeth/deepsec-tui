//! Coverage against the installed deepsec: every long flag that
//! `deepsec <command> --help` lists must be a field of the command table,
//! a flag the argument builder sets itself, or in the commented exclusion
//! list below; and every table flag must still exist. Runs `--help` only
//! (no AI, no workspace). Skips when `deepsec` is not on PATH.

use std::collections::BTreeSet;
use std::process::Command;

use super::super::*;

/// Flags deliberately not offered, with the reason.
const EXCLUDED: &[(&str, &str)] = &[
    // Commander's built-in help on every command.
    ("*", "--help"),
    // Codex only: deepsec throws "--cyber-access-program requires --agent
    // codex" (cli.mjs resolveCyberAccessProgram, 73873-73875), and this
    // crate always passes --agent pi.
    ("process", "--cyber-access-program"),
    ("revalidate", "--cyber-access-program"),
    // "Legacy alias for --headless" (help text; shouldUseHeadlessMode treats
    // both the same, cli.mjs 77395-77399). Only --headless is offered.
    ("init", "--non-interactive"),
    ("setup", "--non-interactive"),
    // "Deprecated -- false-positive is now hidden by default; this flag is
    // a no-op" (help text; exportCommand only prints a note, 74393-74397).
    ("export", "--exclude-false-positive"),
];

/// Long flags and the positional names from one help text.
pub(super) fn parse_help(help: &str) -> (BTreeSet<String>, Vec<String>) {
    let mut flags = BTreeSet::new();
    let mut positionals = Vec::new();
    for line in help.lines() {
        if let Some(usage) = line.strip_prefix("Usage: deepsec ") {
            // e.g. "init [options] [workspace] [target-root]"
            for word in usage.split_whitespace().skip(1) {
                let name = word.trim_matches(|c| matches!(c, '[' | ']' | '<' | '>'));
                if name != "options" {
                    positionals.push(name.to_string());
                }
            }
            continue;
        }
        // Option lines are indented by exactly two spaces; wrapped
        // description lines are indented further.
        let Some(rest) = line.strip_prefix("  ") else {
            continue;
        };
        if rest.starts_with(' ') {
            continue;
        }
        let rest = rest
            .strip_prefix("-h, ")
            .or_else(|| rest.strip_prefix("-V, "))
            .unwrap_or(rest);
        if let Some(opt) = rest.strip_prefix("--") {
            let name: String = opt
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            flags.insert(format!("--{name}"));
        }
    }
    (flags, positionals)
}

pub(super) fn deepsec_on_path() -> bool {
    probe(std::ffi::OsStr::new("deepsec"))
}

/// Whether program runs: `<program> --help`, the only real deepsec
/// invocation these tests may make (review F13).
fn probe(program: &std::ffi::OsStr) -> bool {
    Command::new(program)
        .arg("--help")
        .output()
        .is_ok_and(|o| o.status.success())
}

// The availability probe passes only --help to the program (review F13).
#[cfg(unix)]
#[test]
fn availability_probe_only_asks_for_help() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let fake = tmp.path().join("deepsec");
    let log = tmp.path().join("argv");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Another test thread may fork while this script is still open for
    // writing here; the kernel then refuses to run it ("text file busy")
    // until that child has exec'ed. Wait for that, then probe once.
    for _ in 0..200 {
        match Command::new(&fake).arg("--help").output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            _ => break,
        }
    }
    std::fs::remove_file(&log).ok();
    assert!(probe(fake.as_os_str()));
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "--help\n");
}

/// Compare one command's help against the table. Returns the problems.
fn problems_for(cmd: CommandId, help: &str, fields: &[FieldSpec]) -> Vec<String> {
    let name = cmd.name();
    let spec = cmd.spec();
    let (help_flags, help_positionals) = parse_help(help);
    let mut problems = Vec::new();
    if help_flags.is_empty() {
        problems.push(format!(
            "{name}: no flags parsed from --help; parser or help format changed"
        ));
    }
    let table_flags: BTreeSet<String> = fields.iter().filter_map(|f| f.flag()).collect();
    let builder: BTreeSet<String> = spec.builder_flags().iter().map(|s| s.to_string()).collect();
    let excluded = |flag: &str| {
        EXCLUDED
            .iter()
            .any(|(c, f)| (*c == "*" || *c == name) && *f == flag)
    };
    for flag in &help_flags {
        if !table_flags.contains(flag) && !builder.contains(flag) && !excluded(flag) {
            problems.push(format!(
                "{name}: {flag} is in --help but not in the table or the exclusion list"
            ));
        }
    }
    for flag in table_flags.iter().chain(&builder) {
        if !help_flags.contains(flag) {
            problems.push(format!("{name}: {flag} is in the table but not in --help"));
        }
    }
    let table_positionals: Vec<String> = fields
        .iter()
        .filter(|f| f.arg == Arg::Positional)
        .map(|f| f.id.trim_start_matches("arg:").to_string())
        .collect();
    if table_positionals != help_positionals {
        problems.push(format!(
            "{name}: positionals {table_positionals:?} differ from --help {help_positionals:?}"
        ));
    }
    problems
}

pub(super) fn all_help() -> Vec<(CommandId, String)> {
    // One thread per command: each --help start takes a few seconds.
    let handles: Vec<_> = CommandId::ALL
        .into_iter()
        .map(|cmd| {
            std::thread::spawn(move || {
                let out = Command::new("deepsec")
                    .args([cmd.name(), "--help"])
                    .output()
                    .unwrap_or_else(|e| panic!("running deepsec {} --help: {e}", cmd.name()));
                assert!(
                    out.status.success(),
                    "deepsec {} --help exited with {}",
                    cmd.name(),
                    out.status
                );
                (cmd, String::from_utf8(out.stdout).expect("help is UTF-8"))
            })
        })
        .collect();
    handles.into_iter().map(|h| h.join().unwrap()).collect()
}

// Requirement: every local deepsec 2.3.16 flag is either offered or
// excluded with a reason, and the table names no flag deepsec lacks.
#[test]
fn every_help_flag_is_covered() {
    if !deepsec_on_path() {
        eprintln!("SKIP every_help_flag_is_covered: `deepsec` is not on PATH");
        return;
    }
    let mut problems = Vec::new();
    for (cmd, help) in all_help() {
        problems.extend(problems_for(cmd, &help, cmd.spec().fields));
    }
    assert!(
        problems.is_empty(),
        "flag coverage problems:\n{}",
        problems.join("\n")
    );
}

// The parser must find the flags of a known help text, including the
// `-h, --help` form and optional-value flags, and skip wrapped lines.
#[test]
fn parse_help_reads_option_lines_only() {
    let help = "Usage: deepsec process [options]\n\nOptions:\n  --project-id <id>   Project identifier (default: the only\n                      project; see --not-a-flag)\n  --reinvestigate [n] Re-investigate\n  -h, --help          display help\n";
    let (flags, positionals) = parse_help(help);
    let expected: BTreeSet<String> = ["--project-id", "--reinvestigate", "--help"]
        .map(String::from)
        .into();
    assert_eq!(flags, expected);
    assert!(positionals.is_empty());
    let (_, positionals) = parse_help("Usage: deepsec init [options] [workspace] [target-root]\n");
    assert_eq!(positionals, vec!["workspace", "target-root"]);
}

// Proof that the coverage check fails when a field is missing from the
// table: drop one field from process and compare against the real help.
#[test]
fn coverage_check_fails_when_a_field_is_removed() {
    if !deepsec_on_path() {
        eprintln!("SKIP coverage_check_fails_when_a_field_is_removed: `deepsec` is not on PATH");
        return;
    }
    let out = Command::new("deepsec")
        .args(["process", "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8(out.stdout).unwrap();
    let spec = CommandId::Process.spec();
    let without: Vec<FieldSpec> = spec
        .fields
        .iter()
        .copied()
        .filter(|f| f.id != "batch-size")
        .collect();
    assert!(problems_for(CommandId::Process, &help, spec.fields).is_empty());
    let problems = problems_for(CommandId::Process, &help, &without);
    assert_eq!(
        problems,
        vec![
            "process: --batch-size is in --help but not in the table or the exclusion list"
                .to_string()
        ]
    );
}
