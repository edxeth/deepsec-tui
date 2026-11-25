//! Bash-style brace expansion, ported from `brace-expansion` 5.x (used by
//! minimatch, which Pi uses for `enabledModels` globs).
//!
//! Only the parts that change a match result are ported: comma sets
//! (nested), numeric and single-letter sequences with step and zero padding,
//! the `{}` prefix quirk, the `\${...}` exception and backslash escapes.
//! The size caps of the original are kept so a hostile pattern cannot blow up.

const MAX_EXPANSIONS: usize = 100_000;
const MAX_LENGTH: usize = 4_000_000;
const MAX_DEPTH: usize = 1_000;
const MAX_REWRITES: usize = 1_000;

// Sentinels for escaped characters (private-use code points, never in ids).
const ESC_SLASH: char = '\u{E001}';
const ESC_OPEN: char = '\u{E002}';
const ESC_CLOSE: char = '\u{E003}';
const ESC_COMMA: char = '\u{E004}';
const ESC_PERIOD: char = '\u{E005}';

/// Expand braces the way minimatch does before matching. A pattern without a
/// `{...}` pair is returned unchanged (minimatch's shortcut skips unescaping).
pub fn brace_expand(pattern: &str) -> Vec<String> {
    if !has_brace_pair(pattern) {
        return vec![pattern.to_string()];
    }
    expand(pattern)
}

/// minimatch's shortcut test `/\\{(?:(?!\\{).)*\\}/`: an `{` followed by a `}`
/// with no other `{` and no line terminator between them.
fn has_brace_pair(pattern: &str) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c != '{' {
            continue;
        }
        for d in &chars[i + 1..] {
            match d {
                '}' => return true,
                '{' | '\n' | '\r' | '\u{2028}' | '\u{2029}' => break,
                _ => {}
            }
        }
    }
    false
}

fn expand(input: &str) -> Vec<String> {
    if input.is_empty() {
        return Vec::new();
    }
    let mut s = input.to_string();
    if s.starts_with("{}") {
        s = format!("\\{{\\}}{}", &s[2..]);
    }
    let escaped = escape_braces(&s);
    expand_inner(&escaped, 0, true)
        .into_iter()
        .map(|v| unescape_braces(&v))
        .collect()
}

fn escape_braces(s: &str) -> String {
    // Same order as the original: \\\\ first, then \\{ \\} \\, \\.
    let s = s.replace("\\\\", &ESC_SLASH.to_string());
    let s = s.replace("\\{", &ESC_OPEN.to_string());
    let s = s.replace("\\}", &ESC_CLOSE.to_string());
    let s = s.replace("\\,", &ESC_COMMA.to_string());
    s.replace("\\.", &ESC_PERIOD.to_string())
}

fn unescape_braces(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            ESC_SLASH => "\\".to_string(),
            ESC_OPEN => "{".to_string(),
            ESC_CLOSE => "}".to_string(),
            ESC_COMMA => ",".to_string(),
            ESC_PERIOD => ".".to_string(),
            other => other.to_string(),
        })
        .collect()
}

struct Balanced {
    pre: String,
    body: String,
    post: String,
}

/// Port of balanced-match 4.x `range` for the single-char delimiters `{` `}`.
fn balanced(s: &str) -> Option<Balanced> {
    let chars: Vec<char> = s.chars().collect();
    let index_of = |c: char, from: isize| -> isize {
        let from = from.max(0) as usize;
        (from..chars.len())
            .find(|&i| chars[i] == c)
            .map(|i| i as isize)
            .unwrap_or(-1)
    };
    let mut ai = index_of('{', 0);
    let mut bi = index_of('}', ai + 1);
    let mut i = ai;
    let mut result: Option<(isize, isize)> = None;
    if ai >= 0 && bi > 0 {
        let mut begs: Vec<isize> = Vec::new();
        let mut left = chars.len() as isize;
        let mut right: Option<isize> = None;
        while i >= 0 && result.is_none() {
            if i == ai {
                begs.push(i);
                ai = index_of('{', i + 1);
            } else if begs.len() == 1 {
                let r = begs.pop().unwrap();
                result = Some((r, bi));
            } else {
                if let Some(beg) = begs.pop()
                    && beg < left
                {
                    left = beg;
                    right = Some(bi);
                }
                bi = index_of('}', i + 1);
            }
            i = if ai < bi && ai >= 0 { ai } else { bi };
        }
        if !begs.is_empty()
            && let Some(r) = right
        {
            result = Some((left, r));
        }
    }
    let (start, end) = result?;
    let (start, end) = (start as usize, end as usize);
    Some(Balanced {
        pre: chars[..start].iter().collect(),
        body: chars[start + 1..end].iter().collect(),
        post: chars[end + 1..].iter().collect(),
    })
}

fn combine(acc: &[String], pre: &str, values: &[String], drop_empties: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut length = 0usize;
    for a in acc {
        for v in values {
            if out.len() >= MAX_EXPANSIONS {
                return out;
            }
            let expansion = format!("{a}{pre}{v}");
            if drop_empties && expansion.is_empty() {
                continue;
            }
            if length + expansion.len() > MAX_LENGTH {
                return out;
            }
            length += expansion.len();
            out.push(expansion);
        }
    }
    out
}

fn is_numeric_sequence(body: &str) -> bool {
    let parts: Vec<&str> = body.split("..").collect();
    (parts.len() == 2 || parts.len() == 3) && parts.iter().all(|p| is_int(p))
}

fn is_alpha_sequence(body: &str) -> bool {
    let parts: Vec<&str> = body.split("..").collect();
    let letter = |p: &str| p.len() == 1 && p.chars().all(|c| c.is_ascii_alphabetic());
    (parts.len() == 2 || parts.len() == 3)
        && letter(parts[0])
        && letter(parts[1])
        && (parts.len() == 2 || is_int(parts[2]))
}

fn is_int(p: &str) -> bool {
    let digits = p.strip_prefix('-').unwrap_or(p);
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

fn numeric(p: &str) -> i64 {
    p.parse::<i64>()
        .unwrap_or_else(|_| p.chars().next().map(|c| c as i64).unwrap_or(0))
}

fn expand_sequence(body: &str, alpha: bool) -> Vec<String> {
    let n: Vec<&str> = body.split("..").collect();
    let x = numeric(n[0]);
    let y = numeric(n[1]);
    let width = n[0].len().max(n[1].len());
    let mut incr: i64 = if n.len() == 3 {
        numeric(n[2]).abs().max(1)
    } else {
        1
    };
    let reverse = y < x;
    if reverse {
        incr = -incr;
    }
    let pad = n.iter().any(|p| {
        let d = p.strip_prefix('-').unwrap_or(p);
        d.len() >= 2 && d.starts_with('0') && d[1..2].chars().all(|c| c.is_ascii_digit())
    });
    let mut out = Vec::new();
    let mut length = 0usize;
    let mut i = x;
    while (if reverse { i >= y } else { i <= y }) && out.len() < MAX_EXPANSIONS {
        let c = if alpha {
            match char::from_u32(i as u32) {
                Some('\\') | None => String::new(),
                Some(ch) => ch.to_string(),
            }
        } else {
            let mut c = i.to_string();
            if pad {
                let need = width.saturating_sub(c.len());
                if need > 0 {
                    let z = "0".repeat(need);
                    c = if i < 0 {
                        format!("-{z}{}", &c[1..])
                    } else {
                        format!("{z}{c}")
                    };
                }
            }
            c
        };
        if length + c.len() > MAX_LENGTH {
            break;
        }
        length += c.len();
        out.push(c);
        i += incr;
    }
    out
}

fn parse_comma_parts(input: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut carry = String::new();
    let mut s = input.to_string();
    loop {
        let Some(m) = balanced(&s) else {
            let mut tail: Vec<String> = s.split(',').map(str::to_string).collect();
            tail[0] = format!("{carry}{}", tail[0]);
            parts.extend(tail);
            return parts;
        };
        let mut p: Vec<String> = m.pre.split(',').map(str::to_string).collect();
        p[0] = format!("{carry}{}", p[0]);
        let last = p.len() - 1;
        p[last] = format!("{}{{{}}}", p[last], m.body);
        if m.post.is_empty() {
            parts.extend(p);
            return parts;
        }
        carry = p.pop().unwrap();
        parts.extend(p);
        s = m.post;
    }
}

fn expand_inner(input: &str, depth: usize, is_top_in: bool) -> Vec<String> {
    if depth > MAX_DEPTH {
        return vec![input.to_string()];
    }
    let mut is_top = is_top_in;
    let mut s = input.to_string();
    let mut acc = vec![String::new()];
    let mut rewrites = 0usize;
    let mut drop_empties = false;
    let mut first_group = true;
    loop {
        let Some(m) = balanced(&s) else {
            return combine(&acc, &s, &[String::new()], drop_empties);
        };
        let pre = m.pre.clone();
        if pre.ends_with('$') {
            acc = combine(
                &acc,
                &format!("{pre}{{{}}}", m.body),
                &[String::new()],
                drop_empties && m.post.is_empty(),
            );
            first_group = false;
            if m.post.is_empty() {
                break;
            }
            s = m.post;
            continue;
        }
        let numeric_seq = is_numeric_sequence(&m.body);
        let alpha_seq = is_alpha_sequence(&m.body);
        let is_sequence = numeric_seq || alpha_seq;
        let is_options = m.body.contains(',');
        if !is_sequence && !is_options {
            // {a},b}
            if rewrites < MAX_REWRITES && post_has_comma_then_close(&m.post) {
                rewrites += 1;
                s = format!("{}{{{}{}{}", m.pre, m.body, ESC_CLOSE, m.post);
                is_top = true;
                continue;
            }
            return combine(
                &acc,
                &format!("{pre}{{{}}}{}", m.body, m.post),
                &[String::new()],
                drop_empties,
            );
        }
        if first_group {
            drop_empties = is_top && !is_sequence;
            first_group = false;
        }
        let values: Vec<String> = if is_sequence {
            expand_sequence(&m.body, alpha_seq)
        } else {
            let mut n = parse_comma_parts(&m.body);
            if n.len() == 1 {
                n = expand_inner(&n[0], depth + 1, false)
                    .into_iter()
                    .map(|v| format!("{{{v}}}"))
                    .collect();
                if n.len() == 1 {
                    acc = combine(
                        &acc,
                        &format!("{pre}{}", n[0]),
                        &[String::new()],
                        drop_empties && m.post.is_empty(),
                    );
                    if m.post.is_empty() {
                        break;
                    }
                    s = m.post;
                    continue;
                }
            }
            let mut drops = drop_empties && m.post.is_empty() && pre.is_empty();
            if drops && acc.iter().any(|a| !a.is_empty()) {
                drops = false;
            }
            let mut values = Vec::new();
            let mut values_len = 0usize;
            'outer: for part in &n {
                for v in expand_inner(part, depth + 1, false) {
                    if drops && v.is_empty() {
                        continue;
                    }
                    if values.len() >= MAX_EXPANSIONS || values_len + v.len() > MAX_LENGTH {
                        break 'outer;
                    }
                    values_len += v.len();
                    values.push(v);
                }
            }
            values
        };
        acc = combine(&acc, &pre, &values, drop_empties && m.post.is_empty());
        if m.post.is_empty() {
            break;
        }
        s = m.post;
    }
    acc
}

/// The original's `/,(?!,).*\\}/`: a comma not followed by a comma, then a
/// `}` later on the same line.
fn post_has_comma_then_close(post: &str) -> bool {
    let chars: Vec<char> = post.chars().collect();
    for i in 0..chars.len() {
        if chars[i] != ',' || chars.get(i + 1) == Some(&',') {
            continue;
        }
        for c in &chars[i + 1..] {
            match c {
                '}' => return true,
                '\n' | '\r' | '\u{2028}' | '\u{2029}' => break,
                _ => {}
            }
        }
    }
    false
}
