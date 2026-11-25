//! Property tests for the encoders: shell quoting and argv building.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::process::Command;

use proptest::prelude::*;

use super::super::*;

// ---------------------------------------------------------------- quoting

/// Split `line` with a real POSIX shell: `sh -c "printf '%s\0' START <line>"`.
/// (START keeps printf from printing one empty item when `line` is empty.)
fn sh_split(line: &str) -> Vec<String> {
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("printf '%s\\0' START {line}"))
        .output()
        .expect("run sh");
    assert!(
        out.status.success(),
        "sh failed on {line:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut items: Vec<String> = out
        .stdout
        .split(|b| *b == 0)
        .map(|s| String::from_utf8(s.to_vec()).expect("UTF-8"))
        .collect();
    items.pop(); // after the last NUL
    assert_eq!(items.remove(0), "START");
    items
}

/// Strings rich in characters a shell treats specially. NUL cannot be
/// passed to a process, so it is left out (validation refuses it).
fn hostile_string() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>().prop_map(|s| s.replace('\0', "")),
        "[ '\"$`\\\n\t*?~#&;|<>(){}!=a-]{0,12}",
        Just(String::new()),
        Just("'".to_string()),
        Just("-".to_string()),
    ]
}

proptest! {
    // display() is a POSIX-shell encoding of argv: a shell splits the line
    // back into exactly the same items.
    #[test]
    fn display_round_trips_through_sh(items in prop::collection::vec(hostile_string(), 0..6)) {
        let argv: Vec<OsString> = items.iter().map(OsString::from).collect();
        let line = display(&argv);
        prop_assert_eq!(sh_split(&line), items);
    }

    // quote() leaves an item bare only when it has no character a shell
    // would interpret.
    #[test]
    fn bare_items_are_shell_safe(s in hostile_string()) {
        if quote(&s) == s.as_str() {
            prop_assert!(!s.is_empty());
            prop_assert!(s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-./:,@%+".contains(&b)));
        }
    }
}

// ---------------------------------------------------------------- argv

fn valid_value(kind: Kind) -> BoxedStrategy<String> {
    let int = |min: u64, max: u64| {
        prop_oneof![
            (min..=max.min(1_000_000)).prop_map(|n| n.to_string()),
            Just(min.to_string()),
            Just(max.to_string()),
        ]
        .boxed()
    };
    let path_entry = "[A-Za-z0-9 ._/-]{0,8}[A-Za-z0-9_]";
    match kind {
        Kind::Integer { min, max } => int(min, max),
        Kind::OptionalInteger { min, max } => {
            prop_oneof![Just("true".to_string()), int(min, max)].boxed()
        }
        Kind::Usd => prop_oneof![
            (1u32..100_000).prop_map(|n| n.to_string()),
            (0u32..1000, 1u32..100).prop_map(|(a, b)| format!("{a}.{b:02}")),
            Just(".5".to_string()),
        ]
        .boxed(),
        Kind::Choice(list) => prop::sample::select(list).prop_map(String::from).boxed(),
        Kind::Toggle => Just("true".to_string()).boxed(),
        // Valid values hold no control character (C0, DEL, C1; audit 2).
        Kind::Text(TextRule::Plain) | Kind::Path => "[^\\x00-\\x1f\\x7f-\\x9f]{1,16}"
            .prop_filter("- alone is refused", |s| s != "-")
            .boxed(),
        Kind::Text(TextRule::Word) => "[^\\s\\x00-\\x1f\\x7f-\\x9f]{1,16}".boxed(),
        Kind::Text(TextRule::ProjectId) => "[A-Za-z0-9][A-Za-z0-9._-]{0,63}".boxed(),
        Kind::Text(TextRule::GitRef) => "[A-Za-z0-9~^./_][A-Za-z0-9~^./_-]{0,20}".boxed(),
        Kind::Text(TextRule::EnvName) => "[A-Za-z_][A-Za-z0-9_]{0,20}".boxed(),
        Kind::Text(TextRule::Url) => "https?://[a-z0-9.:/_-]{1,30}".boxed(),
        Kind::Text(TextRule::CredentialHeader) => "[A-Za-z-]{1,20}(:bearer|:raw)?".boxed(),
        Kind::List(ListItem::Slug) => "[a-z0-9-]{1,10}(,[a-z0-9-]{1,10}){0,3}".boxed(),
        Kind::List(ListItem::ProjectId) => {
            "[A-Za-z0-9][A-Za-z0-9._-]{0,10}(,[A-Za-z0-9][A-Za-z0-9._-]{0,10}){0,3}".boxed()
        }
        Kind::List(ListItem::Path) => prop::collection::vec(path_entry, 1..4)
            .prop_map(|v| v.join(","))
            .boxed(),
        Kind::Repeatable(LineRule::NameEqualsValue) => {
            prop::collection::vec("[A-Za-z0-9-]{1,10}=[^\\x00-\\x1f\\x7f-\\x9f]{0,10}", 1..4)
                .prop_map(|v| v.join("\n"))
                .boxed()
        }
        Kind::Duration => "[1-9][0-9]{0,3}(\\.[0-9])?(ms|s|m|h)".boxed(),
        Kind::Timestamp => (
            2000u32..2100,
            1u32..=12,
            1u32..=28,
            prop::option::of((0u32..24, 0u32..60)),
        )
            .prop_map(|(y, m, d, t)| match t {
                None => format!("{y:04}-{m:02}-{d:02}"),
                Some((h, mi)) => format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:00Z"),
            })
            .boxed(),
    }
}

/// A request for the encoder: command, model, thinking level, form values.
type Request = (CommandId, Option<String>, Option<ThinkingLevel>, Values);

/// Drops what validation blames until the request is valid. Every round
/// either removes a value, clears the model step, or returns, so the loop
/// ends after at most `values + 2` rounds. A required field is never
/// dropped: when validation blames one, or nothing is left to drop, the
/// generator and the validator disagree, and that is returned as an error
/// for the test to fail on (it used to loop for ever).
fn make_valid(
    cmd: CommandId,
    mut model: Option<String>,
    mut thinking: Option<ThinkingLevel>,
    mut values: Values,
) -> Result<Request, String> {
    let spec = cmd.spec();
    let required = |id: &str| spec.field(id).is_some_and(|f| f.required);
    let rounds = values.len() + 2;
    for _ in 0..=rounds {
        let errors = match validate_launch(cmd, model.as_deref(), thinking, &values) {
            Ok(()) => return Ok((cmd, model, thinking, values)),
            Err(errors) => errors,
        };
        let before = (values.len(), model.is_some(), thinking.is_some());
        for e in &errors {
            match e.field.as_str() {
                MODEL_ID => model = None,
                THINKING_ID => thinking = None,
                f if required(f) => {
                    return Err(format!(
                        "{}: the generated request is invalid in the required field {f}: {} ({values:?})",
                        spec.name, e.message
                    ));
                }
                f => {
                    values.remove(f);
                }
            }
        }
        if before != (values.len(), model.is_some(), thinking.is_some()) {
            continue;
        }
        // A rule can blame a field that is not set (for example a missing
        // provider); then drop the last optional field, else the model step.
        let last = values.keys().rev().find(|k| !required(k)).cloned();
        match last {
            Some(k) => {
                values.remove(&k);
            }
            None if model.is_some() || thinking.is_some() => {
                model = None;
                thinking = None;
            }
            None => {
                return Err(format!(
                    "{}: nothing left to drop and still invalid: {errors:?} ({values:?})",
                    spec.name
                ));
            }
        }
    }
    Err(format!(
        "{}: still invalid after {rounds} rounds",
        spec.name
    ))
}

/// A command, a random subset of its fields with valid values, and a
/// model-step choice; fields named in errors are dropped until it is valid
/// (`make_valid`).
fn valid_request() -> impl Strategy<Value = Result<Request, String>> {
    prop::sample::select(CommandId::ALL.to_vec()).prop_flat_map(|cmd| {
        let spec = cmd.spec();
        let field_values: Vec<_> = spec
            .fields
            .iter()
            .map(|f| prop::option::weighted(0.35, valid_value(f.kind)).prop_map(move |v| (f.id, v)))
            .collect();
        let pi = spec.model == ModelUse::Pi;
        let model = if pi {
            prop::option::of("[a-z]{1,6}/[a-z0-9.-]{1,10}").boxed()
        } else {
            Just(None).boxed()
        };
        let thinking = if pi {
            prop::option::of(prop::sample::select(ThinkingLevel::ALL.to_vec())).boxed()
        } else {
            Just(None).boxed()
        };
        (Just(cmd), model, thinking, field_values).prop_map(|(cmd, model, thinking, fv)| {
            let mut values: Values = fv
                .into_iter()
                .filter_map(|(id, v)| v.map(|v| (id.to_string(), v)))
                .collect();
            if cmd == CommandId::InitProject {
                values
                    .entry("arg:target-root".into())
                    .or_insert_with(|| "../app".into());
            }
            make_valid(cmd, model, thinking, values)
        })
    })
}

/// What `decode` returns: model, thinking level, form values, and the table index of each flag
/// in the order it appeared.
type Decoded = (Option<String>, Option<String>, Values, Vec<usize>);

/// Read an argv back into form values using only the table (an independent
/// decoder): every item after the command is a known flag, the value of a
/// value-taking flag is the next item, positionals follow `--`.
fn decode(cmd: CommandId, argv: &[String]) -> Result<Decoded, String> {
    let spec = cmd.spec();
    if argv.first().map(String::as_str) != Some(spec.name) {
        return Err(format!("argv does not start with {}", spec.name));
    }
    let (mut model, mut thinking, mut values) = (None, None, BTreeMap::<String, String>::new());
    let mut order = Vec::new();
    let mut i = 1;
    while i < argv.len() {
        let item = &argv[i];
        if item == "--" {
            let positionals: Vec<_> = spec.positionals().collect();
            let rest = &argv[i + 1..];
            if rest.len() > positionals.len() {
                return Err("too many positionals".into());
            }
            for (f, v) in positionals.iter().zip(rest) {
                values.insert(f.id.to_string(), v.clone());
            }
            break;
        }
        let Some(id) = item.strip_prefix("--") else {
            return Err(format!("item {i} ({item:?}) is a value without a flag"));
        };
        let next = argv.get(i + 1).cloned();
        match id {
            "agent" | "model" | "thinking-level" if spec.model == ModelUse::Pi => {
                let v = next.ok_or("missing value")?;
                match id {
                    "agent" if v != "pi" => return Err(format!("agent {v}")),
                    "model" => model = Some(v),
                    "thinking-level" => thinking = Some(v),
                    _ => {}
                }
                i += 2;
                continue;
            }
            _ => {}
        }
        let pos = spec
            .fields
            .iter()
            .position(|f| f.id == id && f.arg == Arg::Flag)
            .ok_or(format!("unknown flag {item}"))?;
        order.push(pos);
        let field = &spec.fields[pos];
        let takes_value = match field.kind {
            Kind::Toggle => false,
            Kind::OptionalInteger { .. } => next
                .as_deref()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()) && !n.is_empty()),
            _ => true,
        };
        if takes_value {
            let v = next.ok_or(format!("{item} has no value"))?;
            match values.get_mut(id) {
                Some(prev) if matches!(field.kind, Kind::Repeatable(_)) => {
                    prev.push('\n');
                    prev.push_str(&v);
                }
                Some(_) => return Err(format!("{item} repeated")),
                None => {
                    values.insert(id.to_string(), v);
                }
            }
            i += 2;
        } else {
            if values.insert(id.to_string(), "true".into()).is_some() {
                return Err(format!("{item} repeated"));
            }
            i += 1;
        }
    }
    Ok((model, thinking, values, order))
}

proptest! {
    // Every value in argv follows its own flag: decoding argv with the
    // table gives back exactly the form, the model and the thinking level.
    #[test]
    fn argv_decodes_back_to_the_form(request in valid_request()) {
        let (cmd, model, thinking, values) = request.map_err(TestCaseError::fail)?;
        let argv: Vec<String> = argv(cmd, model.as_deref(), thinking, &values)
            .expect("valid request builds")
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        let (m, t, mut decoded, _) = decode(cmd, &argv).map_err(TestCaseError::fail)?;
        if cmd == CommandId::Init && !values.contains_key("arg:workspace") && values.contains_key("arg:target-root") {
            // init's first positional is filled with deepsec's own default.
            prop_assert_eq!(decoded.remove("arg:workspace"), Some(".deepsec".to_string()));
        }
        prop_assert_eq!(m, model);
        prop_assert_eq!(t, thinking.map(|t| t.as_str().to_string()));
        prop_assert_eq!(decoded, values);
    }

    // The order is stable: flags appear in table order.
    #[test]
    fn argv_flags_follow_table_order(request in valid_request()) {
        let (cmd, model, thinking, values) = request.map_err(TestCaseError::fail)?;
        let argv: Vec<String> = argv(cmd, model.as_deref(), thinking, &values)
            .unwrap()
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        let (_, _, _, order) = decode(cmd, &argv).map_err(TestCaseError::fail)?;
        prop_assert!(order.windows(2).all(|w| w[0] <= w[1]), "{:?}", order);
    }

    // An invalid value never reaches argv: a numeric field accepts exactly
    // digit strings within its range, and nothing else is built.
    #[test]
    fn integer_fields_accept_only_in_range_digits(raw in prop_oneof![
        "[0-9]{1,20}",
        "[-+ .0-9a-z]{0,6}",
        any::<String>(),
    ]) {
        let values: Values = [("batch-size".to_string(), raw.clone())].into();
        let expected_ok = !raw.is_empty()
            && raw.bytes().all(|b| b.is_ascii_digit())
            && raw.parse::<u128>().is_ok_and(|n| (1..=MAX_SAFE_INTEGER as u128).contains(&n));
        match argv(CommandId::Process, None, None, &values) {
            Ok(a) => {
                prop_assert!(expected_ok, "accepted {:?}", raw);
                prop_assert_eq!(&a[a.len() - 2..], &[OsString::from("--batch-size"), OsString::from(raw)]);
            }
            Err(e) => {
                prop_assert!(!expected_ok, "rejected {:?}: {:?}", raw, e);
                prop_assert_eq!(&e[0].field, "batch-size");
            }
        }
    }
}
