//! Thinking levels deepsec accepts, and the choices to offer for a Pi model.
//!
//! deepsec accepts exactly minimal, low, medium, high and xhigh
//! (THINKING_LEVELS, cli.mjs 73802; rejected otherwise at 73846-73849). With
//! no flag, deepsec uses `defaultThinkingLevel` from deepsec.config.ts if
//! set (73844), else the Pi runtime uses xhigh (help text; cli.mjs 69992,
//! 70315). Pi levels deepsec cannot take (off, max, custom names) are listed
//! as unsupported with a reason; none is mapped to another level.

/// A `--thinking-level` value deepsec accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThinkingLevel {
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
}

impl ThinkingLevel {
    /// All levels, lowest effort first.
    pub const ALL: [ThinkingLevel; 5] = [
        ThinkingLevel::Minimal,
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Xhigh,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ThinkingLevel::Minimal => "minimal",
            ThinkingLevel::Low => "low",
            ThinkingLevel::Medium => "medium",
            ThinkingLevel::High => "high",
            ThinkingLevel::Xhigh => "xhigh",
        }
    }

    /// Exact match only: `"max"` and `"off"` are not deepsec levels.
    pub fn parse(s: &str) -> Option<ThinkingLevel> {
        Self::ALL.into_iter().find(|l| l.as_str() == s)
    }
}

/// One row of the thinking step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThinkingChoice {
    /// `None` = emit no flag (deepsec default).
    pub level: Option<ThinkingLevel>,
    pub label: &'static str,
    pub help: &'static str,
}

/// A level the Pi model offers that deepsec cannot take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedLevel {
    pub level: String,
    pub reason: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThinkingChoices {
    /// The deepsec default first, then supported levels, lowest first.
    pub choices: Vec<ThinkingChoice>,
    /// Pi levels of this model that are not offered, in the model's order.
    pub unsupported: Vec<UnsupportedLevel>,
}

/// Choices for a Pi model whose thinking levels are `model_levels` (as Pi
/// reports them, for example `["off", "low", "high", "max"]`).
pub fn thinking_choices(model_levels: &[&str]) -> ThinkingChoices {
    let mut choices = vec![ThinkingChoice {
        level: None,
        label: "deepsec default (xhigh)",
        help: "Send no thinking level: deepsec uses defaultThinkingLevel from deepsec.config.ts if set, else xhigh.",
    }];
    for level in ThinkingLevel::ALL {
        if model_levels.contains(&level.as_str()) {
            choices.push(ThinkingChoice {
                level: Some(level),
                label: level.as_str(),
                help: match level {
                    // DESIGN.md §9 Thinking rows.
                    ThinkingLevel::Minimal => "Least reasoning. Fastest and cheapest.",
                    ThinkingLevel::Low => "Light reasoning. Fast and cheap.",
                    ThinkingLevel::Medium => "Balanced speed, cost and depth.",
                    ThinkingLevel::High => "Deep reasoning. Slower, costs more.",
                    ThinkingLevel::Xhigh => "Deepest, written into the command.",
                },
            });
        }
    }
    let mut unsupported = Vec::new();
    for &raw in model_levels {
        if ThinkingLevel::parse(raw).is_some()
            || unsupported
                .iter()
                .any(|u: &UnsupportedLevel| u.level == raw)
        {
            continue;
        }
        let reason = match raw {
            "off" => "deepsec has no 'off' level; sending no level means xhigh, not off.",
            "max" => "deepsec has no 'max' level, and xhigh is not the same as this model's max.",
            _ => "deepsec accepts only minimal, low, medium, high and xhigh.",
        };
        unsupported.push(UnsupportedLevel {
            level: raw.to_string(),
            reason,
        });
    }
    ThinkingChoices {
        choices,
        unsupported,
    }
}
