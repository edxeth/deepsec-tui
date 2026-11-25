//! Cleaning of text that comes from outside the program (DESIGN.md §6
//! "Clean text"): deepsec output, finding text, paths, ids, names read from
//! disk. Such text can hold terminal escape sequences and control
//! characters; none of them may reach the screen.

use std::fmt;
use std::ops::Deref;

/// Text that passed [clean] or [clean_line] and is safe to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CleanText(String);

impl CleanText {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    /// Text built inside ui from parts that are CleanText already (a
    /// fitted value, a literal prefix). Not for outside text.
    pub(in crate::ui) fn joined<'a>(parts: impl IntoIterator<Item = &'a str>) -> CleanText {
        CleanText(parts.into_iter().collect())
    }
}

/// Text written in the program (a literal title or label) holds nothing
/// from outside, so it is clean as it is. Only 'static text converts:
/// a String built at run time must pass clean() or clean_line().
impl From<&'static str> for CleanText {
    fn from(s: &'static str) -> CleanText {
        CleanText(s.to_string())
    }
}

impl From<&CleanText> for CleanText {
    fn from(s: &CleanText) -> CleanText {
        s.clone()
    }
}

impl Deref for CleanText {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CleanText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Clean text for a place that can show several lines: newlines stay.
/// ascii is the theme's ASCII glyph mode.
pub fn clean(text: &str, ascii: bool) -> CleanText {
    clean_with(text, ascii, false)
}

/// Clean text for a one-line place (list cell, header, context line): a
/// newline becomes a visible mark.
pub fn clean_line(text: &str, ascii: bool) -> CleanText {
    clean_with(text, ascii, true)
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Invisible format characters (audit 4): zero-width space and joiners, LRM
/// and RLM, the Arabic letter mark, word joiner and invisible operators, BOM,
/// soft hyphen, Mongolian vowel separator, interlinear annotation marks, tag
/// characters, and the line and paragraph separators. Dropped silently,
/// like the bidi controls.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{2029}'
            | '\u{2060}'..='\u{2065}'
            | '\u{206A}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// Marks that draw over or around the character before them (strike-through,
/// slash, circle, box) and blank fillers as wide as a letter: they can
/// disguise a path, an id or a severity word. Shown as the removal mark.
fn is_spoofing(c: char) -> bool {
    matches!(
        c,
        '\u{0334}'..='\u{0338}'
            | '\u{20D2}'..='\u{20D3}'
            | '\u{20D8}'..='\u{20DA}'
            | '\u{20DD}'..='\u{20E0}'
            | '\u{20E2}'..='\u{20E4}'
            | '\u{115F}'..='\u{1160}'
            | '\u{3164}'
            | '\u{FFA0}'
    )
}

/// Combining marks (accents): U+0300 to U+036F and the extended, supplement,
/// for-symbols and half-mark blocks.
fn is_combining(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// Accents kept on one letter; more are a stack that can cover other rows.
const MAX_MARKS: usize = 2;

fn is_control(c: char) -> bool {
    let n = c as u32;
    n < 0x20 || n == 0x7F || (0x80..=0x9F).contains(&n)
}

fn clean_with(text: &str, ascii: bool, one_line: bool) -> CleanText {
    let placeholder = if ascii { '?' } else { '\u{FFFD}' };
    let newline_mark = if ascii { " | " } else { " \u{23CE} " };
    let mut out = String::with_capacity(text.len());
    // A removed run is shown once, and only between two visible parts.
    let mut removed = false;
    let mut column = 0usize;
    // Accents on the last letter drawn; None when no letter can take one.
    let mut marks: Option<usize> = None;
    let mut chars = text.chars().peekable();
    let push = |out: &mut String, removed: &mut bool, s: &str, column: &mut usize| {
        if *removed && !out.is_empty() {
            out.push(placeholder);
            *column += 1;
        }
        *removed = false;
        out.push_str(s);
        *column += s.chars().count();
    };
    while let Some(c) = chars.next() {
        match c {
            '\u{1B}' => {
                removed = true;
                match chars.next() {
                    // CSI: parameters, then one final byte 0x40..=0x7E.
                    Some('[') => {
                        while let Some(&p) = chars.peek() {
                            if p == '\n' {
                                // Unterminated: the sequence ends here, the
                                // cut is marked and the next line stays.
                                if !out.is_empty() {
                                    out.push(placeholder);
                                    column += 1;
                                }
                                removed = false;
                                break;
                            }
                            chars.next();
                            if ('\u{40}'..='\u{7E}').contains(&p) {
                                break;
                            }
                        }
                    }
                    // OSC, DCS, SOS, PM, APC: until BEL or the string end.
                    Some(']' | 'P' | 'X' | '^' | '_') => {
                        while let Some(p) = chars.next() {
                            if p == '\u{07}' || p == '\u{9C}' {
                                break;
                            }
                            if p == '\u{1B}' {
                                if chars.peek() == Some(&'\\') {
                                    chars.next();
                                }
                                break;
                            }
                        }
                    }
                    // Two-character sequence, or ESC at the end.
                    Some(_) | None => {}
                }
            }
            '\n' => {
                marks = None;
                if one_line {
                    push(&mut out, &mut removed, newline_mark, &mut column);
                } else {
                    removed = false;
                    out.push('\n');
                    column = 0;
                }
            }
            '\t' => {
                marks = None;
                let spaces = 4 - column % 4;
                push(&mut out, &mut removed, &" ".repeat(spaces), &mut column);
            }
            c if is_bidi_control(c) || is_invisible(c) => {}
            c if is_control(c) => removed = true,
            c if ascii && !c.is_ascii() => {
                push(&mut out, &mut removed, "?", &mut column);
                marks = Some(0);
            }
            c if is_spoofing(c) => {
                let mut buf = [0u8; 4];
                push(
                    &mut out,
                    &mut removed,
                    placeholder.encode_utf8(&mut buf),
                    &mut column,
                );
                marks = None;
            }
            c if is_combining(c) => match marks {
                // Kept on its letter; zero width, so the column stays.
                Some(n) if n < MAX_MARKS && !removed => {
                    out.push(c);
                    marks = Some(n + 1);
                }
                Some(_) => removed = true,
                // Nothing to sit on.
                None => {}
            },
            c => {
                let mut buf = [0u8; 4];
                push(&mut out, &mut removed, c.encode_utf8(&mut buf), &mut column);
                marks = (!c.is_whitespace()).then_some(0);
            }
        }
    }
    CleanText(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // Colour codes around a line vanish without a mark.
    #[test]
    fn escape_sequences_at_the_ends_are_removed_silently() {
        assert_eq!(clean("\u{1B}[31mfailed\u{1B}[0m", false).as_str(), "failed");
    }

    // A removed run between visible text leaves one mark, so the user
    // sees that something was there.
    #[test]
    fn removed_run_in_the_middle_leaves_one_mark() {
        assert_eq!(
            clean("a\u{1B}[2J\u{07}\u{08}b", false).as_str(),
            "a\u{FFFD}b"
        );
        assert_eq!(clean("a\u{1B}[2Jb", true).as_str(), "a?b");
    }

    // An OSC sequence (window title, clipboard write, hyperlink) is removed
    // whole, with either terminator.
    #[test]
    fn osc_sequences_are_removed_whole() {
        assert_eq!(
            clean("x\u{1B}]52;c;ZXZpbA==\u{07}y", false).as_str(),
            "x\u{FFFD}y"
        );
        assert_eq!(
            clean("x\u{1B}]0;title\u{1B}\\y", false).as_str(),
            "x\u{FFFD}y"
        );
    }

    // C1 controls (a one-character CSI among them) and DEL are removed.
    #[test]
    fn c1_controls_and_del_are_removed() {
        assert_eq!(
            clean("a\u{9B}b\u{7F}c", false).as_str(),
            "a\u{FFFD}b\u{FFFD}c"
        );
    }

    // Bidi overrides can reorder what a reviewer reads; they are dropped.
    #[test]
    fn bidi_controls_are_dropped() {
        assert_eq!(clean("ab\u{202E}cd\u{2066}", false).as_str(), "abcd");
    }

    // A tab becomes spaces up to the next multiple of four.
    #[test]
    fn tab_expands_to_the_next_multiple_of_four() {
        assert_eq!(clean("a\tb", false).as_str(), "a   b");
        assert_eq!(clean("abcd\tb", false).as_str(), "abcd    b");
    }

    // One-line places show a newline as a mark; other places keep it.
    #[test]
    fn newline_is_kept_or_marked() {
        assert_eq!(clean("a\nb", false).as_str(), "a\nb");
        assert_eq!(clean_line("a\nb", false).as_str(), "a \u{23CE} b");
        assert_eq!(clean_line("a\nb", true).as_str(), "a | b");
    }

    // ASCII mode replaces every non-ASCII character in data.
    #[test]
    fn ascii_mode_replaces_non_ascii() {
        assert_eq!(clean("naïve ✓", true).as_str(), "na?ve ?");
    }

    // An unterminated CSI ends at a newline; the newline and the next line
    // stay (audit, informational).
    #[test]
    fn unterminated_csi_keeps_the_next_line() {
        assert_eq!(
            clean("IMPORTANT\u{1B}[31\nsecond line", false).as_str(),
            "IMPORTANT\u{FFFD}\nsecond line"
        );
        assert_eq!(
            clean_line("a\u{1B}[31\nb", false).as_str(),
            "a\u{FFFD} \u{23CE} b"
        );
    }

    // Invisible format characters (zero-width, BOM, soft hyphen, word
    // joiner, tags, line separators) are dropped like bidi controls (audit 4).
    #[test]
    fn invisible_format_characters_are_dropped() {
        assert_eq!(
            clean(
                "a\u{200B}b\u{200D}c\u{FEFF}d\u{00AD}e\u{2060}f\u{E0041}g\u{061C}h\u{2028}i",
                false
            )
            .as_str(),
            "abcdefghi"
        );
    }

    // Marks that overlay or enclose (strike-through, circle) and wide
    // blank fillers can disguise a path or a severity: they show as a mark.
    // Ordinary accents stay, at most two on one letter (audit 4).
    #[test]
    fn spoofing_marks_and_fillers_are_marked() {
        assert_eq!(clean("HIGH\u{0338}", false).as_str(), "HIGH\u{FFFD}");
        assert_eq!(clean("a\u{20DD}b", false).as_str(), "a\u{FFFD}b");
        assert_eq!(clean("a\u{3164}b", false).as_str(), "a\u{FFFD}b");
        assert_eq!(clean("e\u{0301}", false).as_str(), "e\u{0301}");
        assert_eq!(
            clean("e\u{0301}\u{0302}\u{0303}\u{0304}x", false).as_str(),
            "e\u{0301}\u{0302}\u{FFFD}x"
        );
        // A mark with nothing to sit on.
        assert_eq!(clean("\u{0301}x", false).as_str(), "x");
    }

    proptest! {
        // No control character, escape or bidi control survives cleaning,
        // whatever the input.
        #[test]
        fn output_never_holds_a_control_character(s in any::<String>(), ascii in any::<bool>()) {
            let out = clean_line(&s, ascii);
            prop_assert!(!out.chars().any(|c| is_control(c) || is_bidi_control(c)));
            let multi = clean(&s, ascii);
            prop_assert!(!multi.chars().any(|c| (is_control(c) && c != '\n') || is_bidi_control(c)));
            if ascii {
                prop_assert!(out.is_ascii());
            }
        }

        // Text with nothing to remove comes back unchanged.
        #[test]
        fn plain_text_is_unchanged(s in "[ -~]*") {
            let out = clean(&s, false);
            prop_assert_eq!(out.as_str(), s.as_str());
        }
    }
}
