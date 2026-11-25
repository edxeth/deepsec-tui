//! Theme tokens and glyphs (DESIGN.md §2 and §3).
//!
//! Words use the terminal's own foreground; colour goes only on one-cell
//! markers, borders and the progress fill. Two variants: neutral and mono
//! (NO_COLOR, TERM=dumb, --no-color), where no style sets a foreground or
//! background. Glyphs have a Unicode and an ASCII set.

use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;

use crate::workspace::{Severity, Verdict};

/// What the theme is chosen from. Read once at start; tests build it by hand.
#[derive(Clone, Debug, Default)]
pub struct ThemeEnv {
    pub no_color: Option<String>,
    pub term: Option<String>,
    pub lc_all: Option<String>,
    pub lc_ctype: Option<String>,
    pub lang: Option<String>,
    /// DEEPSEC_TUI_ASCII: "1" forces the ASCII glyph set (DESIGN.md §3).
    pub ascii_env: Option<String>,
}

impl ThemeEnv {
    pub fn from_process() -> Self {
        let var = |k: &str| std::env::var(k).ok();
        ThemeEnv {
            no_color: var("NO_COLOR"),
            term: var("TERM"),
            lc_all: var("LC_ALL"),
            lc_ctype: var("LC_CTYPE"),
            lang: var("LANG"),
            ascii_env: var("DEEPSEC_TUI_ASCII"),
        }
    }
}

/// The style tokens and glyph set for one run of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub mono: bool,
    pub ascii: bool,
    pub g: &'static Glyphs,
}

impl Default for Theme {
    fn default() -> Self {
        Theme::neutral()
    }
}

impl Theme {
    /// neutral + Unicode: the default.
    pub fn neutral() -> Self {
        Theme::new(false, false)
    }

    pub fn new(mono: bool, ascii: bool) -> Self {
        Theme {
            mono,
            ascii,
            g: if ascii { &ASCII } else { &UNICODE },
        }
    }

    /// DESIGN.md §2/§3: mono when NO_COLOR is set and not empty, with
    /// TERM=dumb or --no-color; ASCII with --ascii, DEEPSEC_TUI_ASCII=1,
    /// TERM=linux|dumb, when no locale variable names UTF-8, or when the
    /// locale language is zh, ja or ko (box drawing, arrows and the bullet
    /// are East-Asian-ambiguous width and draw two cells wide there).
    pub fn detect(env: &ThemeEnv, no_color_flag: bool, ascii_flag: bool) -> Self {
        let term = env.term.as_deref().unwrap_or("");
        let mono = no_color_flag
            || env.no_color.as_deref().is_some_and(|v| !v.is_empty())
            || term == "dumb";
        let utf8 = [&env.lc_all, &env.lc_ctype, &env.lang]
            .into_iter()
            .flatten()
            .any(|v| {
                let v = v.to_ascii_lowercase();
                v.contains("utf-8") || v.contains("utf8")
            });
        // The locale that applies is the first one set, in POSIX order.
        let cjk = [&env.lc_all, &env.lc_ctype, &env.lang]
            .into_iter()
            .flatten()
            .find(|v| !v.is_empty())
            .is_some_and(|v| {
                let lang = v.to_ascii_lowercase();
                ["zh", "ja", "ko"].iter().any(|p| {
                    lang == *p
                        || lang.starts_with(&format!("{p}_"))
                        || lang.starts_with(&format!("{p}."))
                })
            });
        let forced = env.ascii_env.as_deref() == Some("1");
        let ascii = ascii_flag || forced || term == "linux" || term == "dumb" || !utf8 || cjk;
        Theme::new(mono, ascii)
    }

    fn color(&self, base: Style, c: Color) -> Style {
        if self.mono { base } else { base.fg(c) }
    }

    /// A coloured one-cell marker (DESIGN.md §2): neutral sets only the
    /// colour, never BOLD (bold-as-bright terminals would swap the colour);
    /// mono has no colour and shows the marker in BOLD instead.
    fn marker(&self, c: Color) -> Style {
        if self.mono {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(c)
        }
    }

    /// The style of a cell on a selected row (DESIGN.md §2 and §10): DIM
    /// is removed from every cell of a selected row, and on a REVERSED row
    /// (focused pane) a coloured marker drops its colour, so it shows in the
    /// row's reversed default ink like the words beside it. A reversed
    /// coloured cell would otherwise become a coloured block whose glyph is
    /// drawn in the background colour, with contrast that no theme promises.
    pub fn on_selected(&self, style: Style, reversed: bool) -> Style {
        let mut s = style.remove_modifier(Modifier::DIM);
        if reversed {
            s.fg = None;
            s.bg = None;
        }
        s
    }

    pub fn text(&self) -> Style {
        Style::default()
    }
    pub fn dim(&self) -> Style {
        Style::default().add_modifier(Modifier::DIM)
    }
    pub fn strong(&self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }
    pub fn head(&self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }
    /// Selected row of the focused pane.
    pub fn sel(&self) -> Style {
        Style::default().add_modifier(Modifier::REVERSED)
    }
    /// The marker of a selected row in a pane without focus.
    pub fn sel_unfocused(&self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }
    pub fn border(&self) -> Style {
        Style::default().add_modifier(Modifier::DIM)
    }
    /// Fixed wording (key labels, help texts, notes) for the glyph set in
    /// use: with ASCII the few non-ASCII signs in it become their ASCII
    /// forms (DESIGN.md §3). Text from outside goes through clean() instead.
    pub fn words(&self, s: &str) -> String {
        if !self.ascii || s.is_ascii() {
            return s.to_string();
        }
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '…' => out.push_str("..."),
                '·' | '—' | '–' => out.push('-'),
                '←' => out.push_str("left"),
                '→' => out.push_str("right"),
                '↑' => out.push_str("up"),
                '↓' => out.push_str("down"),
                c if c.is_ascii() => out.push(c),
                _ => out.push('?'),
            }
        }
        out
    }

    /// Words drawn on a border line (pane titles, title right, scroll
    /// marks). The cells there carry the border style, which the words
    /// must not take: they are in the default ink, never DIM, and BOLD only
    /// when s says so (DESIGN.md §2). mono sets no colour.
    pub fn on_border(&self, s: Style) -> Style {
        let base = Style::default().remove_modifier(Modifier::DIM | Modifier::BOLD);
        let base = if self.mono {
            base
        } else {
            base.fg(Color::Reset)
        };
        base.patch(s)
    }
    /// Focused border: cyan in neutral (no BOLD, §2 'coloured cells never
    /// BOLD'); the thick set plus BOLD in mono.
    pub fn border_focus(&self) -> Style {
        self.marker(Color::Cyan)
    }
    pub fn button(&self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }
    pub fn button_focus(&self) -> Style {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    }
    pub fn button_off(&self) -> Style {
        Style::default().add_modifier(Modifier::DIM)
    }
    pub fn input(&self) -> Style {
        Style::default().add_modifier(Modifier::UNDERLINED)
    }
    /// A search match that is not the current one (the guide); the current
    /// match is `sel`.
    pub fn found(&self) -> Style {
        Style::default().add_modifier(Modifier::UNDERLINED)
    }
    pub fn changed(&self) -> Style {
        self.marker(Color::Cyan)
    }
    pub fn cost(&self) -> Style {
        self.marker(Color::Yellow)
    }
    pub fn err(&self) -> Style {
        self.marker(Color::Red)
    }
    pub fn ok(&self) -> Style {
        self.marker(Color::Green)
    }
    pub fn warn(&self) -> Style {
        self.marker(Color::Yellow)
    }
    pub fn danger(&self) -> Style {
        self.marker(Color::Red)
    }
    pub fn fill(&self) -> Style {
        self.color(Style::default(), Color::Cyan)
    }

    /// Border glyph set: plain without focus, thick with focus.
    pub fn border_set(&self, focused: bool) -> border::Set<'static> {
        match (self.ascii, focused) {
            (false, false) => border::PLAIN,
            (false, true) => border::THICK,
            (true, false) => ASCII_PLAIN,
            (true, true) => ASCII_THICK,
        }
    }

    /// Severity marker, its style, the 4-letter list word and the detail
    /// name (DESIGN.md §3). Unknown text shows as itself with the marker ?.
    pub fn severity(&self, s: &Severity) -> SeverityLook {
        let plain = Style::default();
        let (uni, asc, word, name, style) = match s {
            Severity::Critical => ("◆", "!", "CRIT", "Critical", self.marker(Color::Red)),
            Severity::High => ("▲", "^", "HIGH", "High", self.color(plain, Color::Red)),
            Severity::Medium => ("■", "#", "MED", "Medium", self.color(plain, Color::Yellow)),
            Severity::HighBug => (
                "●",
                "@",
                "HBUG",
                "High bug",
                self.color(plain, Color::Magenta),
            ),
            Severity::Bug => ("○", "o", "BUG", "Bug", self.color(plain, Color::Magenta)),
            Severity::Low => ("▼", "v", "LOW", "Low", self.color(plain, Color::Blue)),
            Severity::Other(raw) => {
                return SeverityLook {
                    marker: "?",
                    style: plain,
                    word: raw.clone(),
                    name: raw.clone(),
                };
            }
        };
        SeverityLook {
            marker: if self.ascii { asc } else { uni },
            style,
            word: word.to_string(),
            name: name.to_string(),
        }
    }

    /// Check-result marker (revalidation verdict; None = not checked).
    pub fn verdict(&self, v: Option<&Verdict>) -> VerdictLook {
        let dim = self.dim();
        let (uni, asc, word, code, style) = match v {
            Some(Verdict::TruePositive) => {
                ("✗", "x", "true positive", "TP", self.marker(Color::Red))
            }
            Some(Verdict::Uncertain) => (
                "?",
                "?",
                "uncertain",
                "UNC",
                self.color(Style::default(), Color::Yellow),
            ),
            None => ("·", ".", "not checked", "NC", dim),
            Some(Verdict::Fixed) => (
                "✓",
                "+",
                "fixed",
                "FIX",
                self.color(Style::default(), Color::Green),
            ),
            Some(Verdict::AcceptedRisk) => (
                "~",
                "~",
                "accepted risk",
                "ACC",
                self.color(Style::default(), Color::Yellow),
            ),
            Some(Verdict::Duplicate) => ("=", "=", "duplicate", "DUP", dim),
            Some(Verdict::FalsePositive) => ("–", "-", "false positive", "FP", dim),
            Some(Verdict::Other(raw)) => {
                return VerdictLook {
                    marker: "?",
                    style: Style::default(),
                    word: raw.clone(),
                    code: raw.clone(),
                };
            }
        };
        VerdictLook {
            marker: if self.ascii { asc } else { uni },
            style,
            word: word.to_string(),
            code: code.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeverityLook {
    pub marker: &'static str,
    pub style: Style,
    pub word: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerdictLook {
    pub marker: &'static str,
    pub style: Style,
    pub word: String,
    pub code: String,
}

/// One glyph per role (DESIGN.md §3). Every glyph is one cell wide except
/// the ASCII ellipsis, which is three.
#[derive(Debug, PartialEq, Eq)]
pub struct Glyphs {
    pub sel: &'static str,
    pub crumb: &'static str,
    pub ellipsis: &'static str,
    pub changed: &'static str,
    pub err: &'static str,
    pub ok: &'static str,
    pub warn: &'static str,
    pub cost: &'static str,
    pub up: &'static str,
    pub down: &'static str,
    pub keys_ud: &'static str,
    pub keys_lr: &'static str,
    pub fill: &'static str,
    pub empty: &'static str,
    pub radio_on: &'static str,
    pub radio_off: &'static str,
    pub toggle_on: &'static str,
    pub toggle_off: &'static str,
    pub closed: &'static str,
    pub open: &'static str,
    pub choice_l: &'static str,
    pub choice_r: &'static str,
    pub dot: &'static str,
    pub dash: &'static str,
    /// End of a piece of a command-line token broken at the box width.
    pub broken: &'static str,
    /// A newline inside a one-line value.
    pub newline: &'static str,
    pub rule: &'static str,
    pub running: &'static str,
    pub unfinished: &'static str,
    pub stopped: &'static str,
}

pub static UNICODE: Glyphs = Glyphs {
    sel: "›",
    crumb: "›",
    ellipsis: "…",
    changed: "●",
    err: "✗",
    ok: "✓",
    warn: "!",
    cost: "$",
    up: "↑",
    down: "↓",
    keys_ud: "↑↓",
    keys_lr: "←→",
    fill: "█",
    empty: "░",
    radio_on: "(•)",
    radio_off: "( )",
    toggle_on: "[x]",
    toggle_off: "[ ]",
    closed: "▸",
    open: "▾",
    choice_l: "‹",
    choice_r: "›",
    dot: "·",
    dash: "—",
    broken: "↩",
    newline: "⏎",
    rule: "─",
    running: "▶",
    unfinished: "◇",
    stopped: "□",
};

pub static ASCII: Glyphs = Glyphs {
    sel: ">",
    crumb: ">",
    ellipsis: "...",
    changed: "*",
    err: "x",
    ok: "+",
    warn: "!",
    cost: "$",
    up: "^",
    down: "v",
    keys_ud: "j/k",
    keys_lr: "h/l",
    fill: "#",
    empty: ".",
    radio_on: "(*)",
    radio_off: "( )",
    toggle_on: "[x]",
    toggle_off: "[ ]",
    closed: "+",
    open: "-",
    choice_l: "<",
    choice_r: ">",
    dot: "-",
    dash: "-",
    broken: "\\",
    newline: "|",
    rule: "-",
    running: ">",
    unfinished: "o",
    stopped: "-",
};

const ASCII_PLAIN: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

const ASCII_THICK: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "=",
    horizontal_bottom: "=",
};

#[cfg(test)]
mod tests {
    use super::*;

    fn env(no_color: Option<&str>, term: Option<&str>, lang: Option<&str>) -> ThemeEnv {
        ThemeEnv {
            no_color: no_color.map(String::from),
            term: term.map(String::from),
            lang: lang.map(String::from),
            ..ThemeEnv::default()
        }
    }

    // DESIGN.md §2: mono when NO_COLOR is set and not empty, TERM=dumb, or --no-color.
    #[test]
    fn mono_variant_rules() {
        let utf = Some("en_US.UTF-8");
        assert!(!Theme::detect(&env(None, Some("xterm"), utf), false, false).mono);
        assert!(!Theme::detect(&env(Some(""), Some("xterm"), utf), false, false).mono);
        assert!(Theme::detect(&env(Some("1"), Some("xterm"), utf), false, false).mono);
        assert!(Theme::detect(&env(None, Some("dumb"), utf), false, false).mono);
        assert!(Theme::detect(&env(None, Some("xterm"), utf), true, false).mono);
    }

    // DESIGN.md §3: ASCII with --ascii, TERM=linux|dumb, or no UTF-8 locale.
    #[test]
    fn ascii_glyph_rules() {
        assert!(!Theme::detect(&env(None, Some("xterm"), Some("C.UTF-8")), false, false).ascii);
        assert!(Theme::detect(&env(None, Some("xterm"), Some("C")), false, false).ascii);
        assert!(Theme::detect(&env(None, Some("linux"), Some("C.UTF-8")), false, false).ascii);
        assert!(Theme::detect(&env(None, Some("xterm"), Some("C.UTF-8")), false, true).ascii);
    }

    // DESIGN.md §2: mono sets no fg or bg anywhere; neutral never colours a background.
    #[test]
    fn mono_styles_have_no_colour() {
        let m = Theme::new(true, false);
        for s in [
            m.border_focus(),
            m.changed(),
            m.cost(),
            m.err(),
            m.ok(),
            m.warn(),
            m.danger(),
            m.fill(),
            m.severity(&Severity::Critical).style,
            m.verdict(Some(&Verdict::TruePositive)).style,
        ] {
            assert_eq!(s.fg, None);
            assert_eq!(s.bg, None);
        }
        let n = Theme::neutral();
        assert_eq!(n.err().bg, None);
        assert_eq!(n.err().fg, Some(Color::Red));
    }

    // DESIGN.md §2: a coloured cell never carries BOLD in neutral; in mono the
    // markers are BOLD instead of coloured.
    #[test]
    fn coloured_cells_are_never_bold_and_mono_markers_are_bold() {
        for mono in [false, true] {
            let t = Theme::new(mono, false);
            for s in [
                t.border_focus(),
                t.changed(),
                t.cost(),
                t.err(),
                t.ok(),
                t.warn(),
                t.danger(),
                t.severity(&Severity::Critical).style,
                t.verdict(Some(&Verdict::TruePositive)).style,
            ] {
                if mono {
                    assert!(s.add_modifier.contains(Modifier::BOLD), "{s:?}");
                } else {
                    assert!(s.fg.is_some(), "{s:?}");
                    assert!(!s.add_modifier.contains(Modifier::BOLD), "{s:?}");
                }
            }
            for s in [
                t.severity(&Severity::High).style,
                t.verdict(Some(&Verdict::Uncertain)).style,
                t.verdict(Some(&Verdict::Fixed)).style,
            ] {
                assert!(!s.add_modifier.contains(Modifier::BOLD), "{s:?}");
            }
        }
    }

    // DESIGN.md §2/§10: a selected row drops DIM; a reversed row also drops marker colour.
    #[test]
    fn selected_cells_drop_dim_and_reversed_cells_drop_colour() {
        let t = Theme::neutral();
        let s = t.on_selected(t.dim(), false);
        assert!(!s.add_modifier.contains(Modifier::DIM));
        let s = t.on_selected(t.err(), false);
        assert_eq!(s.fg, Some(Color::Red));
        let s = t.on_selected(t.err(), true);
        assert_eq!(s.fg, None);
    }

    // DESIGN.md §3: DEEPSEC_TUI_ASCII=1 and CJK locales use the ASCII set.
    #[test]
    fn ascii_for_env_and_cjk_locales() {
        let mut e = env(None, Some("xterm"), Some("en_US.UTF-8"));
        e.ascii_env = Some("1".into());
        assert!(Theme::detect(&e, false, false).ascii);
        for lang in ["ja_JP.UTF-8", "zh_CN.UTF-8", "ko_KR.UTF-8"] {
            assert!(
                Theme::detect(&env(None, Some("xterm"), Some(lang)), false, false).ascii,
                "{lang}"
            );
        }
        assert!(!Theme::detect(&env(None, Some("xterm"), Some("de_DE.UTF-8")), false, false).ascii);
    }
}
