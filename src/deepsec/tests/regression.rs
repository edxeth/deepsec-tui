//! Regression tests for the defects this module replaces (review F1, F2,
//! F3, F15, F16; code map D2, D3, D5, D7, D9) and for the rules taken from
//! deepsec's source.

use std::ffi::OsString;

use super::super::*;

pub(super) fn vals(pairs: &[(&str, &str)]) -> Values {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn args(
    cmd: CommandId,
    model: Option<&str>,
    t: Option<ThinkingLevel>,
    pairs: &[(&str, &str)],
) -> Vec<String> {
    argv(cmd, model, t, &vals(pairs))
        .unwrap_or_else(|e| panic!("argv({cmd:?}, {pairs:?}) failed: {e:?}"))
        .into_iter()
        .map(|a| a.into_string().unwrap())
        .collect()
}

fn error_fields(cmd: CommandId, model: Option<&str>, pairs: &[(&str, &str)]) -> Vec<String> {
    match argv(cmd, model, None, &vals(pairs)) {
        Ok(a) => panic!("expected an error for {cmd:?} {pairs:?}, got argv {a:?}"),
        Err(errors) => errors.into_iter().map(|e| e.field).collect(),
    }
}

/// True when `flag` is immediately followed by `value` in `argv`.
fn has_pair(argv: &[String], flag: &str, value: &str) -> bool {
    argv.windows(2).any(|w| w[0] == flag && w[1] == value)
}

// F1 / D3: a fractional spend cap was parsed as u32, failed, became "no cap"
// and the flag was dropped. deepsec accepts positive fractions
// (parsePositiveNumber, cli.mjs 85795).
#[test]
fn f1_fractional_spend_cap_is_emitted_as_given() {
    let a = args(CommandId::Init, None, None, &[("max-cost-usd", "0.5")]);
    assert!(has_pair(&a, "--max-cost-usd", "0.5"), "{a:?}");
    let a = args(CommandId::Setup, None, None, &[("max-cost-usd", "12.75")]);
    assert!(has_pair(&a, "--max-cost-usd", "12.75"), "{a:?}");
}

// F1 / D3: empty, zero, typo and fractional input on numeric rows silently
// became "unlimited" (or 0). Each must be an error on that field instead.
#[test]
fn f1_invalid_numbers_are_errors_not_unlimited() {
    let cases: &[(CommandId, &str, &str)] = &[
        (CommandId::Init, "max-cost-usd", "2a"),
        (CommandId::Init, "max-cost-usd", ""),
        (CommandId::Init, "max-cost-usd", "0"),
        (CommandId::Init, "max-cost-usd", "-1"),
        (CommandId::Init, "max-cost-usd", "1e3"),
        (CommandId::Init, "max-cost-usd", " 5"),
        (CommandId::Process, "concurrency", ""),
        (CommandId::Process, "concurrency", "0"),
        (CommandId::Process, "concurrency", "2a"),
        (CommandId::Process, "concurrency", "0.5"),
        (CommandId::Process, "batch-size", "0"),
        (CommandId::Process, "limit", "0"),
        (CommandId::Process, "limit", "99999999999999999999"),
        (CommandId::Revalidate, "max-turns", "-3"),
        (CommandId::Setup, "max-duration", "0s"),
        (CommandId::Setup, "max-duration", "10"),
        (CommandId::Process, "reinvestigate", "0"),
    ];
    for (cmd, field, value) in cases {
        let fields = error_fields(*cmd, None, &[(field, value)]);
        assert_eq!(fields, vec![field.to_string()], "{cmd:?} {field}={value:?}");
    }
}

// F1: values above the old UI maximum were clamped. Accepted values are
// passed through unchanged.
#[test]
fn f1_large_values_are_not_clamped() {
    let a = args(
        CommandId::Process,
        None,
        None,
        &[
            ("batch-size", "100000"),
            ("concurrency", "1000"),
            ("limit", "9007199254740991"),
        ],
    );
    assert!(has_pair(&a, "--batch-size", "100000"), "{a:?}");
    assert!(has_pair(&a, "--concurrency", "1000"), "{a:?}");
    assert!(has_pair(&a, "--limit", "9007199254740991"), "{a:?}");
}

// F2 / D2: the command was joined into a string and split on whitespace,
// so a filter with a space became several arguments, one of them --force.
#[test]
fn f2_value_with_spaces_stays_one_argv_item() {
    let a = args(
        CommandId::Enrich,
        None,
        None,
        &[("filter", "src/foo bar --force")],
    );
    assert_eq!(a, vec!["enrich", "--filter", "src/foo bar --force"]);
    let a = args(
        CommandId::Export,
        None,
        None,
        &[("out", "../my findings.json")],
    );
    assert_eq!(a, vec!["export", "--out", "../my findings.json"]);
}

// F2: a model id with whitespace must not be split into two arguments.
#[test]
fn f2_model_with_space_is_refused() {
    let fields = error_fields(CommandId::Process, Some("zai/glm 5"), &[]);
    assert_eq!(fields, vec![MODEL_ID.to_string()]);
}

// F2: the preview interpolated raw text, so copying it into a shell could
// run `$(...)`. The display line is single-quoted.
#[test]
fn f2_display_quotes_shell_metacharacters() {
    let a = argv(
        CommandId::Enrich,
        None,
        None,
        &vals(&[("filter", "$(touch x); it's")]),
    )
    .unwrap();
    assert_eq!(display(&a), r#"enrich --filter '$(touch x); it'\''s'"#);
    let plain: Vec<OsString> = vec!["status".into(), "--project-id".into(), "my-app".into()];
    assert_eq!(display(&plain), "status --project-id my-app");
}

// F3 / D9: the UI offered "off" (which launched xhigh), mapped max to xhigh
// and passed custom levels through. Only the five deepsec levels the model
// supports are offered, after a "deepsec default" row that emits no flag.
#[test]
fn f3_thinking_choices_offer_only_deepsec_levels() {
    let c = thinking_choices(&["off", "minimal", "high", "max", "ultra"]);
    let levels: Vec<Option<ThinkingLevel>> = c.choices.iter().map(|c| c.level).collect();
    assert_eq!(
        levels,
        vec![
            None,
            Some(ThinkingLevel::Minimal),
            Some(ThinkingLevel::High)
        ]
    );
    assert!(
        c.choices[0].label.contains("xhigh"),
        "default row must name xhigh"
    );
    let unsupported: Vec<&str> = c.unsupported.iter().map(|u| u.level.as_str()).collect();
    assert_eq!(unsupported, vec!["off", "max", "ultra"]);
}

// D9 / F3: no Pi level string becomes a deepsec level except an exact match.
#[test]
fn d9_only_exact_deepsec_levels_parse() {
    for raw in ["off", "max", "ultra", "XHIGH", " high", ""] {
        assert_eq!(ThinkingLevel::parse(raw), None, "{raw:?}");
    }
    for level in ThinkingLevel::ALL {
        assert_eq!(ThinkingLevel::parse(level.as_str()), Some(level));
    }
}

// F3: the default row emits no --thinking-level; a chosen level is emitted
// verbatim.
#[test]
fn f3_default_thinking_emits_no_flag() {
    let a = args(CommandId::Process, Some("zai/glm-5.2"), None, &[]);
    assert_eq!(
        a,
        vec!["process", "--agent", "pi", "--model", "zai/glm-5.2"]
    );
    let a = args(
        CommandId::Revalidate,
        Some("p/m"),
        Some(ThinkingLevel::Xhigh),
        &[],
    );
    assert!(has_pair(&a, "--thinking-level", "xhigh"), "{a:?}");
}

// F15 / D5: a typed diff ref kept winning over a later preset choice. Here
// two direct-mode inputs at once are an error, never a silent preference.
#[test]
fn f15_typed_ref_and_preset_together_is_an_error() {
    let mut fields = error_fields(
        CommandId::Process,
        None,
        &[("diff", "HEAD~22"), ("diff-staged", "true")],
    );
    fields.sort();
    assert_eq!(fields, vec!["diff", "diff-staged"]);
    let a = args(CommandId::Process, None, None, &[("diff-staged", "true")]);
    assert!(
        a.contains(&"--diff-staged".to_string()) && !a.contains(&"--diff".to_string()),
        "{a:?}"
    );
    let a = args(CommandId::Process, None, None, &[("diff", "HEAD~22")]);
    assert!(has_pair(&a, "--diff", "HEAD~22"), "{a:?}");
}

// D7: export --format md-dir without --out is rejected by deepsec
// (cli.mjs 74363). It must be a validation error on the output path.
#[test]
fn d7_md_dir_without_out_is_an_error() {
    assert_eq!(
        error_fields(CommandId::Export, None, &[("format", "md-dir")]),
        vec!["out"]
    );
    let a = args(
        CommandId::Export,
        None,
        None,
        &[("format", "md-dir"), ("out", "findings")],
    );
    assert_eq!(a, vec!["export", "--format", "md-dir", "--out", "findings"]);
    // json without out is fine (prints to the screen).
    args(CommandId::Export, None, None, &[("format", "json")]);
}

// F16: export settings opened the model picker; enrich was not scriptable;
// an unknown format was accepted. Commands without a model build their argv
// without one, refuse one, and reject values outside their choices.
#[test]
fn f16_settings_commands_need_no_model() {
    let a = args(
        CommandId::Export,
        None,
        None,
        &[("format", "json"), ("only-true-positive", "true")],
    );
    assert_eq!(
        a,
        vec!["export", "--format", "json", "--only-true-positive"]
    );
    assert_eq!(
        error_fields(CommandId::Export, Some("zai/glm-5.2"), &[]),
        vec![MODEL_ID]
    );
    assert_eq!(
        error_fields(CommandId::Export, None, &[("format", "xml")]),
        vec!["format"]
    );
    assert_eq!(CommandId::from_name("enrich"), Some(CommandId::Enrich));
    let a = args(
        CommandId::Enrich,
        None,
        None,
        &[("force", "true"), ("min-severity", "HIGH")],
    );
    assert_eq!(a, vec!["enrich", "--min-severity", "HIGH", "--force"]);
}

// Triage runs on the Claude Agent SDK (cli.mjs 85697, 72495): no --agent, no
// --thinking-level, and --model is a form field holding a Claude model.
#[test]
fn triage_takes_a_claude_model_field_not_the_pi_model() {
    let a = args(
        CommandId::Triage,
        None,
        None,
        &[("model", "claude-sonnet-4-6")],
    );
    assert_eq!(a, vec!["triage", "--model", "claude-sonnet-4-6"]);
    assert_eq!(
        error_fields(CommandId::Triage, Some("zai/glm-5.2"), &[]),
        vec![MODEL_ID]
    );
    let e = argv(
        CommandId::Triage,
        None,
        Some(ThinkingLevel::High),
        &Values::new(),
    )
    .unwrap_err();
    assert_eq!(e[0].field, THINKING_ID);
}

// Pi is the only agent backend: every Pi command gets --agent pi, even
// without a model.
#[test]
fn pi_commands_always_pass_agent_pi() {
    for cmd in CommandId::ALL {
        let mut values = Values::new();
        if cmd == CommandId::InitProject {
            values.insert("arg:target-root".into(), "../app".into());
        }
        let a: Vec<String> = argv(cmd, None, None, &values)
            .unwrap()
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        let pi = cmd.spec().model == ModelUse::Pi;
        assert_eq!(has_pair(&a, "--agent", "pi"), pi, "{cmd:?}: {a:?}");
        assert_eq!(
            a.iter().filter(|x| *x == "--agent").count(),
            usize::from(pi)
        );
    }
}

// process direct mode (cli.mjs 79247-79329): flags that work only in direct
// mode need a direct input; flags direct mode ignores conflict with it.
#[test]
fn process_direct_mode_rules() {
    assert_eq!(
        error_fields(CommandId::Process, None, &[("no-ignore", "true")]),
        vec!["no-ignore"]
    );
    assert_eq!(
        error_fields(CommandId::Process, None, &[("comment-out", "c.md")]),
        vec!["comment-out"]
    );
    for f in [
        "reinvestigate",
        "manifest",
        "limit",
        "filter",
        "only-slugs",
        "skip-slugs",
    ] {
        let v = if f == "reinvestigate" {
            "true"
        } else if f == "limit" {
            "3"
        } else {
            "x"
        };
        assert_eq!(
            error_fields(
                CommandId::Process,
                None,
                &[(f, v), ("diff-working", "true")]
            ),
            vec![f]
        );
    }
    let a = args(
        CommandId::Process,
        None,
        None,
        &[
            ("files", "a.ts,b c.ts"),
            ("no-ignore", "true"),
            ("comment-out", "out.md"),
        ],
    );
    assert_eq!(
        a,
        vec![
            "process",
            "--agent",
            "pi",
            "--files",
            "a.ts,b c.ts",
            "--no-ignore",
            "--comment-out",
            "out.md"
        ]
    );
}

// --reinvestigate [n]: on alone emits the bare flag; a number follows it.
#[test]
fn reinvestigate_optional_value() {
    let a = args(CommandId::Process, None, None, &[("reinvestigate", "true")]);
    assert_eq!(a, vec!["process", "--agent", "pi", "--reinvestigate"]);
    let a = args(CommandId::Process, None, None, &[("reinvestigate", "2")]);
    assert_eq!(a, vec!["process", "--agent", "pi", "--reinvestigate", "2"]);
}

// --ai-header is repeatable: one pair per line (cli.mjs 73804-73820).
#[test]
fn ai_header_emits_one_flag_per_line() {
    let a = args(
        CommandId::Revalidate,
        None,
        None,
        &[("ai-header", "X-A=1\nX-B=two words")],
    );
    assert_eq!(
        a,
        vec![
            "revalidate",
            "--agent",
            "pi",
            "--ai-header",
            "X-A=1",
            "--ai-header",
            "X-B=two words"
        ]
    );
    for bad in ["X-A", "=v", "X-A=1\n", "X A=1"] {
        assert_eq!(
            error_fields(CommandId::Revalidate, None, &[("ai-header", bad)]),
            vec!["ai-header"],
            "{bad:?}"
        );
    }
}

// init/setup model route rules (modelRouteFromCli, cli.mjs 85389-85414).
#[test]
fn init_and_setup_route_rules() {
    for cmd in [CommandId::Init, CommandId::Setup] {
        assert_eq!(
            error_fields(cmd, None, &[("ai-provider", "openai")]),
            vec!["ai-provider"]
        );
        assert_eq!(
            error_fields(cmd, None, &[("model-auth", "direct")]),
            vec!["ai-provider"]
        );
        args(
            cmd,
            None,
            None,
            &[
                ("model-auth", "direct"),
                ("ai-provider", "openai"),
                ("ai-api-key-env", "MY_KEY"),
            ],
        );
        assert_eq!(
            error_fields(
                cmd,
                None,
                &[("model-auth", "custom"), ("ai-provider", "openai")]
            ),
            vec!["model-auth"]
        );
        args(
            cmd,
            None,
            None,
            &[
                ("model-auth", "custom"),
                ("ai-provider", "openai"),
                ("ai-api-key-env", "K"),
                ("ai-base-url", "https://gw.example/v1"),
                ("ai-credential-header", "Authorization:bearer"),
            ],
        );
        assert_eq!(
            error_fields(
                cmd,
                None,
                &[
                    ("model-auth", "direct"),
                    ("ai-provider", "o"),
                    ("ai-credential-header", "X")
                ]
            ),
            vec!["ai-credential-header"]
        );
        // A profile is ignored once a model is chosen (85486, 78039).
        assert_eq!(
            error_fields(cmd, Some("zai/glm-5.2"), &[("model-profile", "best")]),
            vec!["model-profile"]
        );
        args(cmd, None, None, &[("model-profile", "best")]);
    }
}

// init --plan / --scaffold-only and setup --status skip the run, so run
// settings would be ignored (cli.mjs 77911, 78018, 85512).
#[test]
fn modes_that_run_nothing_refuse_run_settings() {
    let mut f = error_fields(
        CommandId::Init,
        None,
        &[("plan", "true"), ("scaffold-only", "true")],
    );
    f.sort();
    assert_eq!(f, vec!["plan", "scaffold-only"]);
    assert_eq!(
        error_fields(
            CommandId::Init,
            None,
            &[("plan", "true"), ("max-cost-usd", "1")]
        ),
        vec!["plan"]
    );
    assert_eq!(
        error_fields(CommandId::Init, Some("p/m"), &[("scaffold-only", "true")]),
        vec!["scaffold-only"]
    );
    assert_eq!(
        error_fields(
            CommandId::Setup,
            None,
            &[("status", "true"), ("through", "login")]
        ),
        vec!["status"]
    );
    assert_eq!(
        error_fields(CommandId::Setup, Some("p/m"), &[("status", "true")]),
        vec!["status"]
    );
    args(
        CommandId::Setup,
        None,
        None,
        &[
            ("status", "true"),
            ("output", "json"),
            ("project-id", "api"),
        ],
    );
    args(
        CommandId::Init,
        Some("p/m"),
        None,
        &[("plan", "true"), ("output", "json")],
    );
}

// Positionals come after "--" so a path starting with "-" is not read as an
// option; init's first positional defaults to .deepsec (cli.mjs 77902).
#[test]
fn positionals_follow_double_dash() {
    let a = args(
        CommandId::InitProject,
        None,
        None,
        &[("arg:target-root", "-odd"), ("id", "api")],
    );
    assert_eq!(a, vec!["init-project", "--id", "api", "--", "-odd"]);
    let a = args(
        CommandId::Init,
        None,
        None,
        &[("arg:target-root", "../app")],
    );
    assert_eq!(a, vec!["init", "--agent", "pi", "--", ".deepsec", "../app"]);
    let a = args(CommandId::Init, None, None, &[("arg:workspace", "audits")]);
    assert_eq!(a, vec!["init", "--agent", "pi", "--", "audits"]);
    assert_eq!(
        error_fields(CommandId::InitProject, None, &[]),
        vec!["arg:target-root"]
    );
}

#[test]
fn unknown_setting_is_an_error() {
    assert_eq!(
        error_fields(CommandId::Status, None, &[("concurrency", "2")]),
        vec!["concurrency"]
    );
    assert_eq!(
        error_fields(CommandId::Process, None, &[("agent", "codex")]),
        vec!["agent"]
    );
}

// export: discovered-today wins over since in deepsec (74374), so both at
// once is an error; since must be a real ISO date or date-time.
#[test]
fn export_time_filters() {
    let mut f = error_fields(
        CommandId::Export,
        None,
        &[("discovered-today", "true"), ("since", "2026-11-24")],
    );
    f.sort();
    assert_eq!(f, vec!["discovered-today", "since"]);
    for good in [
        "2026-11-24",
        "2024-02-29",
        "2026-11-24T08:00",
        "2026-11-24T08:00:00Z",
        "2026-11-24T08:00:00.123+05:30",
        "2026-11-24T23:59:59-08:00",
    ] {
        args(CommandId::Export, None, None, &[("since", good)]);
    }
    for bad in [
        "yesterday",
        "2026-13-01",
        "2025-02-29",
        "2026-11-24T24:00",
        "2026-1-2",
        "2026-11-24T08",
        "2026-11-24 08:00",
    ] {
        assert_eq!(
            error_fields(CommandId::Export, None, &[("since", bad)]),
            vec!["since"],
            "{bad:?}"
        );
    }
}

#[test]
fn text_rules_reject_values_deepsec_would_misread() {
    let cases: &[(CommandId, &str, &str)] = &[
        (CommandId::Process, "diff", "--output=/tmp/x"), // would become a git option
        (CommandId::Process, "diff", "main branch"),
        (CommandId::Status, "project-id", "-x"),
        (CommandId::Status, "project-id", "a b"),
        (CommandId::Export, "project-id", "a,,b"),
        (CommandId::Process, "only-slugs", "xss, sql injection"),
        (CommandId::Process, "files-from", "-"), // stdin is not available here
        (CommandId::Process, "filter", "two\nlines"),
        (CommandId::Process, "ai-api-key-env", "1KEY"),
        (CommandId::Process, "ai-base-url", "gw.example"),
        (CommandId::Setup, "ai-credential-header", "X:basic"),
        (CommandId::Setup, "ai-credential-header", "X:bearer:y"),
        (CommandId::Process, "diff-staged", "yes"),
        (CommandId::Process, "filter", "a\0b"),
    ];
    for (cmd, field, value) in cases {
        let mut fields = error_fields(*cmd, None, &[(field, value)]);
        fields.dedup(); // a value error may come with a rule error on the same field
        assert_eq!(fields, vec![field.to_string()], "{cmd:?} {field}={value:?}");
    }
    // A value starting with "-" is fine for an option value: deepsec's
    // option parser takes the next item as the value.
    let a = args(CommandId::Process, None, None, &[("filter", "-weird/")]);
    assert!(has_pair(&a, "--filter", "-weird/"));
}

#[test]
fn error_messages_name_the_field_in_plain_words() {
    let e = argv(
        CommandId::Process,
        None,
        None,
        &vals(&[("concurrency", "2a")]),
    )
    .unwrap_err();
    assert_eq!(
        e[0].message,
        "Batches in parallel must be a whole number such as 4 (got \"2a\")."
    );
}

// The table must be internally consistent for argv to be correct: unique
// ids, flag ids are long flags, every id named by a rule exists.
#[test]
fn table_is_consistent() {
    for cmd in CommandId::ALL {
        let spec = cmd.spec();
        assert_eq!(spec.id, cmd);
        let mut ids: Vec<&str> = spec.fields.iter().map(|f| f.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(
            ids.len(),
            spec.fields.len(),
            "{cmd:?} has duplicate field ids"
        );
        for f in spec.fields {
            match f.arg {
                Arg::Flag => assert!(!f.id.starts_with('-') && !f.id.contains(':'), "{}", f.id),
                Arg::Positional => assert!(f.id.starts_with("arg:"), "{}", f.id),
            }
        }
        let known = |id: &str| spec.field(id).is_some();
        let cond_ids = |c: &Cond| -> Vec<&'static str> {
            match *c {
                Cond::Set(a) | Cond::Is(a, _) | Cond::In(a, _) => vec![a],
                Cond::AnySet(xs) | Cond::AllSet(xs) => xs.to_vec(),
                Cond::ModelChosen | Cond::ThinkingChosen => vec![],
            }
        };
        for rule in spec.rules {
            let named: Vec<&str> = match rule {
                Rule::AtMostOne { fields, .. } => fields.to_vec(),
                Rule::OneOf(g) => g.fields().collect(),
                Rule::Needs {
                    field, when, needs, ..
                } => [vec![*field], cond_ids(when), cond_ids(needs)].concat(),
                Rule::Conflicts { field, with, .. } => [vec![*field], cond_ids(with)].concat(),
            };
            for id in named {
                assert!(known(id), "{cmd:?}: rule names unknown field {id}");
            }
        }
    }
}

// A base URL cannot carry a credential (user:password@). Node's fetch
// refuses such a URL ("Request cannot be constructed from a URL that includes
// credentials"), and a credential there would be saved in presets (review F9).
#[test]
fn f9_base_url_with_credentials_is_an_error() {
    for url in [
        "https://user:secret@gw.example/v1",
        "https://token@gw.example",
        "http://a@b/c",
    ] {
        let fields = error_fields(CommandId::Process, None, &[("ai-base-url", url)]);
        assert_eq!(fields, vec!["ai-base-url".to_string()], "{url}");
    }
    // An @ after the host (in the path or query) is not a credential.
    let a = args(
        CommandId::Process,
        None,
        None,
        &[("ai-base-url", "https://gw.example/v1/@team?x=a@b")],
    );
    assert!(
        has_pair(&a, "--ai-base-url", "https://gw.example/v1/@team?x=a@b"),
        "{a:?}"
    );
}

// The shown/scripted command line (display, --format deepsec) is
// POSIX-quoted so that sh splits it back into exactly the same values, control
// characters included (ESC, BEL, newline, DEL, a C1 CSI, quotes; audit 2).
#[test]
fn display_round_trips_control_characters_through_sh() {
    let items: Vec<OsString> = [
        "--filter",
        "a\u{1b}]0;title\u{7}b",
        "line1\nline2",
        "x\u{7f}\u{9b}2Jy",
        "it's \"q\" $HOME `id` \\",
        "\u{1b}[31m",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    let line = display(&items);
    let out = std::process::Command::new("sh")
        .args([
            "-c",
            r#"eval "set -- $1"; for a in "$@"; do printf '%s\0' "$a"; done"#,
            "sh",
            &line,
        ])
        .output()
        .expect("sh runs");
    assert!(out.status.success(), "{out:?}");
    let back: Vec<OsString> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| OsString::from(String::from_utf8(s.to_vec()).unwrap()))
        .collect();
    assert_eq!(back, items, "{line:?}");
}

// A value with a control character (C0 other than the newline a
// list of lines uses, DEL, C1) is refused with a message that names the field, so
// no argv, command line or script output can carry one (audit 2 and 4).
#[test]
fn control_characters_in_values_are_errors_naming_the_field() {
    let cases: &[(CommandId, &str, &str)] = &[
        (CommandId::Process, "filter", "src/\u{1b}]0;t\u{7}x"),
        (CommandId::Process, "only-slugs", "xss,\u{9b}2J"),
        (CommandId::Process, "ai-header", "A=b\u{1b}[2J"),
        (CommandId::Process, "ai-header", "A=b\nB=\u{7f}"),
        (CommandId::Process, "files", "a.ts,b\tc.ts"),
        (CommandId::Process, "concurrency", "4\u{7}"),
        (CommandId::Export, "out", "f\u{1b}.json"),
    ];
    for (cmd, field, value) in cases {
        let errors = argv(*cmd, None, None, &vals(&[(field, value)])).unwrap_err();
        assert_eq!(errors.len(), 1, "{field}={value:?}: {errors:?}");
        let e = &errors[0];
        let label = cmd.spec().field(field).unwrap().label;
        assert_eq!(e.field, *field);
        assert!(
            e.message.starts_with(label) && e.message.contains("control character"),
            "{e:?}"
        );
        assert!(!e.message.chars().any(|c| c.is_control()), "{e:?}");
    }
    // A list of lines keeps its newline separator.
    let a = args(CommandId::Process, None, None, &[("ai-header", "A=1\nB=2")]);
    assert!(
        has_pair(&a, "--ai-header", "A=1") && has_pair(&a, "--ai-header", "B=2"),
        "{a:?}"
    );
    // The model chosen in the model step is checked the same way.
    let errors = validate_launch(
        CommandId::Process,
        Some("evil\u{1b}]0;t\u{7}/m"),
        None,
        &vals(&[]),
    )
    .unwrap_err();
    assert_eq!(errors[0].field, MODEL_ID);
    assert!(
        !errors[0].message.chars().any(|c| c.is_control()),
        "{errors:?}"
    );
}

// DESIGN.md §9 Thinking rows: the label and explanation of every row, in order.
#[test]
fn thinking_rows_use_the_design_wording() {
    let rows: Vec<(&str, &str)> = thinking_choices(&["minimal", "low", "medium", "high", "xhigh"])
        .choices
        .iter()
        .map(|c| (c.label, c.help))
        .collect();
    assert_eq!(
        rows,
        [
            (
                "deepsec default (xhigh)",
                "Send no thinking level: deepsec uses defaultThinkingLevel from deepsec.config.ts if set, else xhigh."
            ),
            ("minimal", "Least reasoning. Fastest and cheapest."),
            ("low", "Light reasoning. Fast and cheap."),
            ("medium", "Balanced speed, cost and depth."),
            ("high", "Deep reasoning. Slower, costs more."),
            ("xhigh", "Deepest, written into the command."),
        ]
    );
}
