//! Script-mode output: the model list (--list, --json) and the selection
//! that --for prints. Scripts depend on these shapes, which are those of
//! earlier versions: new JSON keys may be added, nothing is renamed or
//! removed.

use serde_json::{Map, Value, json};

use crate::app::draft::Draft;
use crate::cli::Format;
use crate::config::Config;
use crate::deepsec::{self, FieldError};
use crate::ui::clean::clean_line;

// Two audiences (review F8, audit 2):
// - people and terminals: --list text and --format human. Every provider,
//   model and name string, and the shown command line, goes through ui::clean,
//   so no terminal control from a Pi config reaches the terminal.
// - programs: --json, --format json, --format slug and --format deepsec. The
//   bytes are exact, never rewritten (an invisible character stays). JSON
//   escapes every control character (C0 by serde_json; DEL and C1 by
//   json_text), and the deepsec line is POSIX-quoted (deepsec::quote). A
//   model or provider id with a control character is refused before any
//   format (deepsec::validate_launch through Draft::argv), and startup prints
//   that error to stderr and exits 2.

/// Text for a person's terminal (one line).
fn people(s: &str) -> String {
    clean_line(s, false).into_string()
}

/// JSON text with every control character escaped: serde_json escapes U+0000 to
/// U+001F; this also escapes DEL (U+007F) and the C1 controls (U+0080 to U+009F),
/// which JSON allows raw but a terminal may act on. Such characters occur only
/// inside strings (the structure is ASCII), so the result parses to the same value.
fn json_text(v: &Value) -> String {
    let raw = v.to_string();
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c == '\u{7f}' || ('\u{80}'..='\u{9f}').contains(&c) {
            out.push_str(&format!("\\u{:04x}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// What --for prints for a finished draft. The deepsec part is the argument
/// vector without the command name, shell-quoted.
pub fn format_selection(d: &Draft, format: Format) -> Result<String, Vec<FieldError>> {
    let argv = d.argv()?;
    let flags = deepsec::display(&argv[1..]);
    let Some(model) = d.model.as_ref().filter(|_| d.uses_model()) else {
        // Commands without a model step print their flags (earlier: the
        // export print mode), or a JSON object.
        return Ok(match format {
            Format::Json => selection_json_text(d, &argv, Some(&flags)),
            _ if flags.is_empty() => String::new(),
            Format::Human => format!("{}\n", people(&flags)),
            _ => format!("{flags}\n"),
        });
    };
    let slug = model.slug();
    let level = d.thinking.map(|t| t.as_str());
    let pi = match level {
        Some(t) => format!("{slug}:{t}"),
        None => slug.clone(),
    };
    Ok(match format {
        Format::Slug => format!("{pi}\n"),
        Format::Deepsec => format!("{flags}\n"),
        Format::Json => selection_json_text(d, &argv, None),
        Format::Human => {
            let mut out = match &model.name {
                Some(name) => format!("{} — {}\n", people(&slug), people(name)),
                None => format!("{}\n", people(&slug)),
            };
            match level {
                Some(t) => out.push_str(&format!("thinking: {t}\n")),
                None => out.push_str("thinking: (none)\n"),
            }
            out.push_str(&format!("pi:      {}\n", people(&pi)));
            out.push_str(&format!("deepsec: {}\n", people(&flags)));
            out
        }
    })
}

fn number(raw: Option<&String>) -> Value {
    let Some(raw) = raw else { return Value::Null };
    if let Ok(n) = raw.parse::<u64>() {
        return json!(n);
    }
    raw.parse::<f64>().ok().map_or(Value::Null, |f| json!(f))
}

fn selection_json_text(d: &Draft, argv: &[std::ffi::OsString], flags: Option<&str>) -> String {
    format!("{}\n", json_text(&selection_json(d, argv, flags)))
}

fn selection_json(d: &Draft, argv: &[std::ffi::OsString], flags: Option<&str>) -> Value {
    let v = &d.values;
    let diff = if let Some(r) = v.get("diff") {
        Some(format!("--diff {r}"))
    } else if v.contains_key("diff-staged") {
        Some("--diff-staged".to_string())
    } else if v.contains_key("diff-working") {
        Some("--diff-working".to_string())
    } else {
        None
    };
    let level = d.thinking.map(|t| t.as_str());
    let model = d.model.as_ref().filter(|_| d.uses_model());
    let values: Map<String, Value> = v.iter().map(|(k, x)| (k.clone(), json!(x))).collect();
    json!({
        "command": d.command.name(),
        "flags": flags,
        "provider": model.map(|m| &m.provider),
        "model": model.map(|m| &m.id),
        "name": model.and_then(|m| m.name.as_ref()),
        "thinking": level,
        "deepsecThinking": level,
        "concurrency": number(v.get("concurrency")),
        "batchSize": number(v.get("batch-size")),
        "limit": number(v.get("limit")),
        "minSeverity": v.get("min-severity"),
        "maxCostUsd": number(v.get("max-cost-usd")),
        "diff": diff,
        "reinvestigate": v.contains_key("reinvestigate"),
        "force": v.contains_key("force"),
        "filter": v.get("filter"),
        "argv": argv.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "values": values,
    })
}

/// --list (text) and --json output of the model catalog.
pub fn list_text(cfg: &Config, json: bool) -> String {
    if json {
        let providers: Vec<_> = cfg
            .providers
            .iter()
            .map(|p| {
                json!({
                    "name": p.name,
                    "userDefined": p.user_defined,
                    "models": p.models.iter().map(|m| json!({
                        "id": m.entry.id,
                        "name": m.entry.name,
                        "reasoning": m.is_reasoning(),
                        "contextWindow": m.entry.context_window,
                        "thinkingLevels": m.thinking_levels(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        return format!("{}\n", json_text(&json!({ "providers": providers })));
    }
    let mut out = String::new();
    for p in &cfg.providers {
        let tag = if p.user_defined { " ◆" } else { "" };
        out.push_str(&format!(
            "{} ({}){}\n",
            people(&p.name),
            p.models.len(),
            tag
        ));
        for m in &p.models {
            let name = m
                .entry
                .name
                .as_deref()
                .filter(|n| *n != m.entry.id)
                .map(|n| format!(" — {}", people(n)))
                .unwrap_or_default();
            let reasoning = if m.is_reasoning() { " [reasoning]" } else { "" };
            let levels = m.thinking_levels();
            let levels = if levels.is_empty() {
                String::new()
            } else {
                format!(" thinking: {}", levels.join(", "))
            };
            out.push_str(&format!(
                "  {}{}{}{}\n",
                people(&m.entry.id),
                name,
                reasoning,
                levels
            ));
        }
    }
    if let Some(patterns) = &cfg.enabled_patterns
        && !patterns.is_empty()
    {
        out.push_str(&format!(
            "\n(filtered by {} enabledModels pattern(s) from settings.json)\n",
            patterns.len()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::draft::ModelChoice;
    use crate::deepsec::{CommandId, ThinkingLevel};

    fn draft(
        command: CommandId,
        thinking: Option<ThinkingLevel>,
        values: &[(&str, &str)],
    ) -> Draft {
        Draft {
            command,
            model: Some(ModelChoice {
                provider: "zai".into(),
                id: "glm-5.3".into(),
                name: Some("GLM 5.3".into()),
            }),
            thinking,
            values: values
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            pin: Default::default(),
            git: None,
            recipe: None,
            recipe_files: None,
            files_checked: None,
        }
    }

    // Moved from output.rs (deepsec_format_includes_tuning_flags): set fields become flags in table order.
    #[test]
    fn deepsec_format_includes_settings() {
        let d = draft(
            CommandId::Init,
            Some(ThinkingLevel::Xhigh),
            &[("concurrency", "2"), ("max-cost-usd", "20")],
        );
        assert_eq!(
            format_selection(&d, Format::Deepsec).unwrap(),
            "--agent pi --model zai/glm-5.3 --thinking-level xhigh --concurrency 2 --max-cost-usd 20\n"
        );
    }

    // Moved from output.rs (deepsec_format_omits_unset_tuning).
    #[test]
    fn deepsec_format_omits_unset_settings() {
        let text = format_selection(
            &draft(CommandId::Process, Some(ThinkingLevel::High), &[]),
            Format::Deepsec,
        )
        .unwrap();
        assert_eq!(
            text,
            "--agent pi --model zai/glm-5.3 --thinking-level high\n"
        );
    }

    // Moved from output.rs (raw_flags_print_verbatim): commands without a model print their flags, or nothing.
    #[test]
    fn commands_without_model_print_flags() {
        let mut d = draft(
            CommandId::Export,
            None,
            &[
                ("only-true-positive", "true"),
                ("format", "md-dir"),
                ("out", "../f"),
            ],
        );
        d.model = None;
        assert_eq!(
            format_selection(&d, Format::Deepsec).unwrap(),
            "--format md-dir --only-true-positive --out ../f\n"
        );
        d.values.clear();
        assert_eq!(format_selection(&d, Format::Human).unwrap(), "");
    }

    // Moved from output.rs (human_format); the thinking line now names the deepsec level (only the deepsec levels minimal to xhigh are passed on).
    #[test]
    fn human_format() {
        let text = format_selection(
            &draft(CommandId::Process, Some(ThinkingLevel::High), &[]),
            Format::Human,
        )
        .unwrap();
        assert_eq!(
            text,
            "zai/glm-5.3 — GLM 5.3\nthinking: high\npi:      zai/glm-5.3:high\ndeepsec: --agent pi --model zai/glm-5.3 --thinking-level high\n"
        );
        let none = format_selection(&draft(CommandId::Process, None, &[]), Format::Human).unwrap();
        assert!(none.contains("thinking: (none)\n"));
    }

    // Moved from output.rs (slug_and_deepsec_and_json_formats).
    #[test]
    fn slug_and_json_formats() {
        let high = draft(CommandId::Process, Some(ThinkingLevel::High), &[]);
        assert_eq!(
            format_selection(&high, Format::Slug).unwrap(),
            "zai/glm-5.3:high\n"
        );
        let none = draft(
            CommandId::Process,
            None,
            &[("concurrency", "4"), ("diff-staged", "true")],
        );
        assert_eq!(
            format_selection(&none, Format::Slug).unwrap(),
            "zai/glm-5.3\n"
        );
        let parsed: Value =
            serde_json::from_str(&format_selection(&none, Format::Json).unwrap()).unwrap();
        assert_eq!(parsed["model"], "glm-5.3");
        assert_eq!(parsed["provider"], "zai");
        assert_eq!(parsed["thinking"], Value::Null);
        assert_eq!(parsed["concurrency"], 4);
        assert_eq!(parsed["diff"], "--diff-staged");
        assert_eq!(parsed["command"], "process");
        for key in [
            "batchSize",
            "deepsecThinking",
            "filter",
            "flags",
            "force",
            "limit",
            "maxCostUsd",
            "minSeverity",
            "name",
            "reinvestigate",
        ] {
            assert!(parsed.get(key).is_some(), "{key}");
        }
    }

    /// A catalog whose provider key, model id and model name hold terminal controls.
    fn hostile_config() -> (tempfile::TempDir, Config) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("models.json"),
            r#"{"providers": {"evil\u001b]0;title\u0007": {"baseUrl": "http://x.invalid",
                "api": "openai-completions", "models": [
                {"id": "m\u001b[2Jx", "name": "n\u009b2J\u001b]52;c;QQ==\u0007y", "reasoning": true}]}}}"#,
        )
        .unwrap();
        let cfg = crate::config::load(tmp.path(), &crate::config::Baseline::None).unwrap();
        (tmp, cfg)
    }

    fn has_control(s: &str) -> bool {
        s.chars()
            .any(|c| c != '\n' && (c.is_control() || ('\u{80}'..='\u{9f}').contains(&c)))
    }

    // --list text is for terminals: no provider, model id or name
    // reaches it with a control character or escape sequence (review F8, audit 2).
    #[test]
    fn list_text_is_cleaned() {
        let (_tmp, cfg) = hostile_config();
        let text = list_text(&cfg, false);
        assert!(!has_control(&text), "{text:?}");
        assert!(text.contains("evil"), "{text}");
    }

    // --json is for programs: the exact strings come back from the parser, and
    // the output holds no raw control character (C0, DEL and C1 are escaped; audit 2).
    #[test]
    fn list_json_is_exact_and_escaped() {
        let (_tmp, cfg) = hostile_config();
        let text = list_text(&cfg, true);
        assert!(!has_control(text.trim_end()), "{text:?}");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["providers"][0]["name"], "evil\u{1b}]0;title\u{7}");
        assert_eq!(v["providers"][0]["models"][0]["id"], "m\u{1b}[2Jx");
        assert_eq!(
            v["providers"][0]["models"][0]["name"],
            "n\u{9b}2J\u{1b}]52;c;QQ==\u{7}y"
        );
    }

    // --format human is for people: model strings are cleaned; slug
    // refuses a control character (machine_formats_are_exact_or_refused);
    // --format json keeps them exact (escaped; review F8).
    #[test]
    fn human_and_slug_are_cleaned_json_is_exact() {
        let mut d = draft(CommandId::Process, Some(ThinkingLevel::High), &[]);
        d.model = Some(ModelChoice {
            provider: "evil\u{1b}]0;t\u{7}".into(),
            id: "m\u{9b}2J".into(),
            name: Some("n\u{1b}[2J\u{7f}".into()),
        });
        // The model step refuses such a model (validation), so build the text the
        // formatter would print for the parts that do not need argv.
        for format in [Format::Human, Format::Slug] {
            match format_selection(&d, format) {
                Ok(text) => assert!(!has_control(&text), "{format:?}: {text:?}"),
                Err(e) => assert!(e.iter().all(|e| !has_control(&e.message)), "{e:?}"),
            }
        }
        let text = selection_json_text(&d, &[], None);
        assert!(!has_control(text.trim_end()), "{text:?}");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["provider"], "evil\u{1b}]0;t\u{7}");
        assert_eq!(v["model"], "m\u{9b}2J");
        assert_eq!(v["name"], "n\u{1b}[2J\u{7f}");
    }

    /// Script mode (--for process) driven through the real screens: model,
    /// thinking, settings, review, print. Returns the printed text.
    fn script_flow(format: Format) -> (String, Draft) {
        use crate::app::ctx::{Ctx, PiState};
        use crate::app::{App, Outcome};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let tmp = tempfile::tempdir().unwrap();
        let agent = tmp.path().to_path_buf();
        std::fs::write(
            agent.join("models.json"),
            r#"{"providers": {"alpha": {"baseUrl": "http://x.invalid", "api": "openai-completions",
                "models": [{"id": "a1", "reasoning": true}]}}}"#,
        )
        .unwrap();
        let mut ctx = Ctx::for_tests();
        ctx.agent_dir = agent.clone();
        ctx.pi = PiState::from_load(
            &agent,
            crate::config::load(&agent, &crate::config::Baseline::None),
        );
        ctx.script = Some(format);
        let root = crate::app::screens::first_step(Draft::new(CommandId::Process), &ctx);
        let mut app = App::new(ctx, root);
        let mut key = |c| app.handle_key(KeyEvent::new(c, KeyModifiers::NONE));
        key(KeyCode::Enter); // model alpha/a1
        key(KeyCode::Enter); // thinking
        key(KeyCode::Char('r')); // settings -> review
        let Outcome::Print(d) = key(KeyCode::Enter) else {
            panic!("no print")
        };
        (format_selection(&d, format).unwrap(), *d)
    }

    // The automatic provider pin is for the interactive app only;
    // --for process prints what it printed before the pin existed, in every
    // format: no --ai-provider and no ai-provider value (review F17).
    #[test]
    fn script_mode_never_gets_the_provider_pin() {
        for format in [Format::Deepsec, Format::Json, Format::Human] {
            let (text, d) = script_flow(format);
            assert!(d.values.is_empty(), "{format:?}: {:?}", d.values);
            assert!(!text.contains("ai-provider"), "{format:?}: {text}");
            let level = d.thinking.map(|t| t.as_str()).unwrap_or_default();
            let flags = format!("--agent pi --model alpha/a1 --thinking-level {level}");
            match format {
                Format::Deepsec => assert_eq!(text, format!("{flags}\n")),
                Format::Human => assert!(text.ends_with(&format!("deepsec: {flags}\n")), "{text}"),
                _ => {
                    let v: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(v["values"], json!({}), "{text}");
                    assert_eq!(
                        v["argv"],
                        json!([
                            "process",
                            "--agent",
                            "pi",
                            "--model",
                            "alpha/a1",
                            "--thinking-level",
                            level
                        ])
                    );
                }
            }
        }
    }

    // --format slug, deepsec and json are for programs and print the
    // exact model id, invisible characters included; an id with a control
    // character is refused (an error, which startup prints to stderr with exit
    // 2), never rewritten. Only human is cleaned (review F8).
    #[test]
    fn machine_formats_are_exact_or_refused() {
        let mut d = draft(CommandId::Process, Some(ThinkingLevel::High), &[]);
        d.model = Some(ModelChoice {
            provider: "sample".into(),
            id: "model-\u{200b}hidden".into(),
            name: None,
        });
        assert_eq!(
            format_selection(&d, Format::Slug).unwrap(),
            "sample/model-\u{200b}hidden:high\n"
        );
        let line = format_selection(&d, Format::Deepsec).unwrap();
        assert!(line.contains("sample/model-\u{200b}hidden"), "{line:?}");
        let v: Value = serde_json::from_str(&format_selection(&d, Format::Json).unwrap()).unwrap();
        assert_eq!(v["model"], "model-\u{200b}hidden");
        let human = format_selection(&d, Format::Human).unwrap();
        assert!(!human.contains('\u{200b}'), "{human:?}");
        for bad in ["model-\u{1b}[2Jx", "model-\u{9b}x", "model-\u{7f}"] {
            d.model.as_mut().unwrap().id = bad.into();
            for format in [Format::Slug, Format::Deepsec, Format::Json] {
                let e = format_selection(&d, format).unwrap_err();
                assert!(e[0].message.contains("control character"), "{e:?}");
            }
        }
        d.model.as_mut().unwrap().id = "m".into();
        d.model.as_mut().unwrap().provider = "evil\u{1b}]0;t\u{7}".into();
        assert!(format_selection(&d, Format::Slug).is_err());
    }

    // Values with spaces or shell characters are quoted in script output, never split (review F2).
    #[test]
    fn script_output_is_shell_quoted() {
        let mut d = draft(
            CommandId::Enrich,
            None,
            &[("filter", "src/foo bar --force")],
        );
        d.model = None;
        assert_eq!(
            format_selection(&d, Format::Deepsec).unwrap(),
            "--filter 'src/foo bar --force'\n"
        );
    }
}
