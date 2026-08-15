//! Selection and listing output formats.

use crate::app::Selection;
use crate::config::Config;

/// Map a Pi thinking level to the closest deepsec --thinking-level value.
/// deepsec accepts minimal|low|medium|high|xhigh; its own model picker maps
/// `max` -> `xhigh`. `off` has no deepsec equivalent; `minimal` is closest.
pub fn deepsec_thinking(level: &str) -> &str {
    match level {
        "off" => "minimal",
        "max" => "xhigh",
        other => other,
    }
}

pub fn format_selection(sel: &Selection, format: &str) -> String {
    let slug = format!("{}/{}", sel.provider, sel.model_id);
    match format {
        "slug" => match &sel.thinking {
            Some(t) => format!("{slug}:{t}\n"),
            None => format!("{slug}\n"),
        },
        "deepsec" => {
            let mut out = match &sel.thinking {
                Some(t) => format!(
                    "--agent pi --model {slug} --thinking-level {}",
                    deepsec_thinking(t)
                ),
                None => format!("--agent pi --model {slug}"),
            };
            if let Some(c) = sel.concurrency {
                out.push_str(&format!(" --concurrency {c}"));
            }
            if let Some(b) = sel.batch_size {
                out.push_str(&format!(" --batch-size {b}"));
            }
            if let Some(l) = sel.limit {
                out.push_str(&format!(" --limit {l}"));
            }
            out.push('\n');
            out
        }
        "json" => {
            let value = serde_json::json!({
                "provider": sel.provider,
                "model": sel.model_id,
                "name": sel.model_name,
                "thinking": sel.thinking,
                "providerLevel": sel.provider_level,
                "deepsecThinking": sel.thinking.as_deref().map(deepsec_thinking),
                "concurrency": sel.concurrency,
                "batchSize": sel.batch_size,
                "limit": sel.limit,
            });
            format!("{value}\n")
        }
        _ => {
            let mut out = String::new();
            match &sel.model_name {
                Some(name) => out.push_str(&format!("{slug} — {name}\n")),
                None => out.push_str(&format!("{slug}\n")),
            }
            match (&sel.thinking, &sel.provider_level) {
                (Some(t), Some(pl)) => {
                    out.push_str(&format!("thinking: {t} (provider level: {pl})\n"))
                }
                (Some(t), None) => out.push_str(&format!("thinking: {t}\n")),
                _ => out.push_str("thinking: (none)\n"),
            }
            let pi = match &sel.thinking {
                Some(t) => format!("{slug}:{t}"),
                None => slug.clone(),
            };
            out.push_str(&format!("pi:      {pi}\n"));
            let mut deepsec = match &sel.thinking {
                Some(t) => format!(
                    "--agent pi --model {slug} --thinking-level {}",
                    deepsec_thinking(t)
                ),
                None => format!("--agent pi --model {slug}"),
            };
            if let Some(c) = sel.concurrency {
                deepsec.push_str(&format!(" --concurrency {c}"));
            }
            if let Some(b) = sel.batch_size {
                deepsec.push_str(&format!(" --batch-size {b}"));
            }
            if let Some(l) = sel.limit {
                deepsec.push_str(&format!(" --limit {l}"));
            }
            out.push_str(&format!("deepsec: {deepsec}\n"));
            out
        }
    }
}

pub fn list_text(cfg: &Config, json: bool) -> String {
    if json {
        let providers: Vec<_> = cfg
            .providers
            .iter()
            .map(|p| {
                serde_json::json!({
                    "name": p.name,
                    "userDefined": p.user_defined,
                    "models": p.models.iter().map(|m| serde_json::json!({
                        "id": m.entry.id,
                        "name": m.entry.name,
                        "reasoning": m.is_reasoning(),
                        "contextWindow": m.entry.context_window,
                        "thinkingLevels": m.thinking_levels()
                            .into_iter()
                            .map(|(k, v)| (k.to_string(), v.to_string()))
                            .collect::<std::collections::BTreeMap<_, _>>(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        return format!("{}\n", serde_json::json!({ "providers": providers }));
    }
    let mut out = String::new();
    for p in &cfg.providers {
        let tag = if p.user_defined { " ◆" } else { "" };
        out.push_str(&format!("{} ({}){}\n", p.name, p.models.len(), tag));
        for m in &p.models {
            let name = m
                .entry
                .name
                .as_deref()
                .filter(|n| *n != m.entry.id)
                .map(|n| format!(" — {n}"))
                .unwrap_or_default();
            let reasoning = if m.is_reasoning() { " [reasoning]" } else { "" };
            let levels = m.thinking_levels();
            let levels = if levels.is_empty() {
                String::new()
            } else {
                let joined = levels
                    .iter()
                    .map(|(k, v)| {
                        if k == v {
                            (*k).to_string()
                        } else {
                            format!("{k}->{v}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(" thinking: {joined}")
            };
            out.push_str(&format!(
                "  {}{}{}{}\n",
                m.entry.id, name, reasoning, levels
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

    fn sel(thinking: Option<&str>, provider_level: Option<&str>) -> Selection {
        Selection {
            provider: "zai".into(),
            model_id: "glm-5.3".into(),
            model_name: Some("GLM 5.3".into()),
            thinking: thinking.map(String::from),
            provider_level: provider_level.map(String::from),
            concurrency: None,
            batch_size: None,
            limit: None,
        }
    }

    fn sel_tuned() -> Selection {
        Selection {
            provider: "zai".into(),
            model_id: "glm-5.3".into(),
            model_name: None,
            thinking: Some("max".into()),
            provider_level: Some("max".into()),
            concurrency: Some(2),
            batch_size: Some(1),
            limit: Some(4),
        }
    }

    #[test]
    fn deepsec_format_includes_tuning_flags() {
        assert_eq!(
            format_selection(&sel_tuned(), "deepsec"),
            "--agent pi --model zai/glm-5.3 --thinking-level xhigh --concurrency 2 --batch-size 1 --limit 4\n"
        );
    }

    #[test]
    fn deepsec_format_omits_unset_tuning() {
        let text = format_selection(&sel(Some("high"), None), "deepsec");
        assert_eq!(
            text,
            "--agent pi --model zai/glm-5.3 --thinking-level high\n"
        );
        assert!(!text.contains("concurrency"));
    }

    #[test]
    fn deepsec_level_mapping() {
        assert_eq!(deepsec_thinking("max"), "xhigh");
        assert_eq!(deepsec_thinking("off"), "minimal");
        assert_eq!(deepsec_thinking("high"), "high");
    }

    #[test]
    fn human_format() {
        let text = format_selection(&sel(Some("max"), Some("mx")), "human");
        assert!(text.contains("zai/glm-5.3 — GLM 5.3"));
        assert!(text.contains("thinking: max (provider level: mx)"));
        assert!(text.contains("pi:      zai/glm-5.3:max"));
        assert!(text.contains("deepsec: --agent pi --model zai/glm-5.3 --thinking-level xhigh"));
    }

    #[test]
    fn slug_and_deepsec_and_json_formats() {
        assert_eq!(
            format_selection(&sel(Some("high"), Some("hi")), "slug"),
            "zai/glm-5.3:high\n"
        );
        assert_eq!(
            format_selection(&sel(Some("max"), Some("mx")), "deepsec"),
            "--agent pi --model zai/glm-5.3 --thinking-level xhigh\n"
        );
        let json = format_selection(&sel(None, None), "json");
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["model"], "glm-5.3");
        assert_eq!(parsed["thinking"], serde_json::Value::Null);
        assert_eq!(format_selection(&sel(None, None), "slug"), "zai/glm-5.3\n");
    }
}
