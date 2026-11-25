//! The JSON dialect Pi reads: a leading UTF-8 BOM is dropped everywhere,
//! and `models.json` also allows `//` line comments and trailing commas
//! (Pi's `stripJsonComments`). Block comments are not part of the dialect.

/// Pi's `stripBom`.
pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// End (exclusive) of the JSON string literal starting at `start` (a `"`),
/// as Pi's regex `"(?:\\.|[^"\\])*"` finds it, or `None` when it is not
/// closed.
fn string_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < chars.len() {
        match chars[i] {
            '"' => return Some(i + 1),
            '\\' => {
                // `\\.`: `.` does not match a line terminator
                match chars.get(i + 1) {
                    Some(c) if !is_line_terminator(*c) => i += 2,
                    _ => return None,
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Pi's `stripJsonComments`: drop `//` line comments, then commas before a
/// closing `}` or `]`, leaving string literals untouched.
pub fn strip_json_comments(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    // pass 1: line comments
    let mut pass1: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '"'
            && let Some(end) = string_end(&chars, i)
        {
            pass1.extend_from_slice(&chars[i..end]);
            i = end;
            continue;
        }
        if chars[i] == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        pass1.push(chars[i]);
        i += 1;
    }
    // pass 2: trailing commas
    let mut out = String::with_capacity(pass1.len());
    let mut i = 0;
    while i < pass1.len() {
        if pass1[i] == '"'
            && let Some(end) = string_end(&pass1, i)
        {
            out.extend(&pass1[i..end]);
            i = end;
            continue;
        }
        if pass1[i] == ',' {
            let mut j = i + 1;
            while j < pass1.len() && is_js_space(pass1[j]) {
                j += 1;
            }
            if matches!(pass1.get(j), Some('}') | Some(']')) {
                out.extend(&pass1[i + 1..=j]);
                i = j + 1;
                continue;
            }
        }
        out.push(pass1[i]);
        i += 1;
    }
    out
}

/// JavaScript's `\s`.
fn is_js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}
