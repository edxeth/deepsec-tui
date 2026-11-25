//! ANSI escape removal for child output.
//!
//! deepsec writes hard-coded SGR codes even when stdout is a pipe (cli.mjs
//! 4465-4480: RESET "\x1B[0m", BOLD "\x1B[1m", DIM "\x1B[2m", GREEN, RED,
//! YELLOW, CYAN), so every line is stripped before it is parsed.

const ESC: char = '\u{1b}';
const BEL: char = '\u{7}';

/// Returns `line` without ANSI escape sequences and without control
/// characters other than tab.
///
/// Removed: CSI (`ESC [ params final`), OSC (`ESC ] ... BEL` or
/// `ESC ] ... ESC \\`), and any other two-character `ESC x` sequence. A
/// carriage return inside the line acts as a terminal would: only the text
/// after the last `\r` is kept (a trailing `\r` from CRLF is ignored).
pub fn strip_ansi(line: &str) -> String {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let visible = match line.rfind('\r') {
        Some(i) => &line[i + 1..],
        None => line,
    };
    let mut out = String::with_capacity(visible.len());
    let mut chars = visible.chars().peekable();
    while let Some(c) = chars.next() {
        if c != ESC {
            if c == '\t' || !c.is_control() {
                out.push(c);
            }
            continue;
        }
        match chars.next() {
            Some('[') => {
                // CSI: parameter and intermediate bytes, then one final byte
                // in 0x40..=0x7E. Stop at anything else so a broken sequence
                // cannot swallow the rest of the line.
                while let Some(&n) = chars.peek() {
                    if ('\u{30}'..='\u{3f}').contains(&n) || ('\u{20}'..='\u{2f}').contains(&n) {
                        chars.next();
                    } else {
                        if ('\u{40}'..='\u{7e}').contains(&n) {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            Some(']') => {
                // OSC: up to BEL or ST (ESC \).
                while let Some(n) = chars.next() {
                    if n == BEL {
                        break;
                    }
                    if n == ESC {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            // Two-character escape (or a lone ESC at the end): drop both.
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::strip_ansi;
    use proptest::prelude::*;

    // Requirement: the SGR codes deepsec prints around its text are removed.
    #[test]
    fn removes_deepsec_sgr_codes() {
        let line = "\u{1b}[1mBatch 1/3\u{1b}[0m: Processing batch 1/3 (5 files, 1 in flight)";
        assert_eq!(
            strip_ansi(line),
            "Batch 1/3: Processing batch 1/3 (5 files, 1 in flight)"
        );
    }

    // Requirement: erase-line and OSC sequences leave no residue.
    #[test]
    fn removes_erase_line_and_osc() {
        assert_eq!(strip_ansi("a\u{1b}[Kb"), "ab");
        assert_eq!(strip_ansi("\u{1b}]0;title\u{7}text"), "text");
        assert_eq!(strip_ansi("\u{1b}]8;;http://x\u{1b}\\link"), "link");
    }

    // Requirement: other control characters are dropped; tab is kept.
    #[test]
    fn drops_controls_keeps_tab() {
        assert_eq!(strip_ansi("a\u{7}b\u{8}c\td"), "abc\td");
    }

    // Requirement: a carriage-return redraw keeps only the last segment.
    #[test]
    fn carriage_return_keeps_last_segment() {
        assert_eq!(strip_ansi("10%\r20%\r30%"), "30%");
        assert_eq!(strip_ansi("done\r"), "done");
    }

    proptest! {
        // Property: stripping never panics and leaves no ESC character.
        #[test]
        fn strip_never_leaves_escape(s in any::<String>()) {
            let out = strip_ansi(&s);
            prop_assert!(!out.contains(super::ESC), "escape left in {:?}", out);
        }

        // Property: text without ESC, CR or controls is unchanged.
        #[test]
        fn plain_text_is_unchanged(s in "[^\\p{Cc}]*") {
            prop_assert_eq!(strip_ansi(&s), s);
        }

        // Property: SGR codes inserted between plain fragments disappear.
        #[test]
        fn sgr_wrapped_text_strips_to_plain(
            parts in proptest::collection::vec(("[^\\p{Cc}]{0,8}", 0u8..108), 0..6)
        ) {
            let mut wrapped = String::new();
            let mut plain = String::new();
            for (text, code) in &parts {
                wrapped.push_str(&format!("\u{1b}[{code}m{text}"));
                plain.push_str(text);
            }
            wrapped.push_str("\u{1b}[0m");
            prop_assert_eq!(strip_ansi(&wrapped), plain);
        }
    }
}
