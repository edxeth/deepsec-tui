//! Reads the `projects: [...]` list of a deepsec config file as text.
//!
//! The config is TypeScript and is never evaluated. This scanner tokenises the
//! text (strings, comments, identifiers, punctuation), finds the first
//! `projects` key followed by `:` and `[`, and reads `id` and `root` from
//! each object literal directly inside that array. Values that are not plain
//! string literals (variables, template strings with `${}`, calls) are
//! reported, not guessed. Regular expression literals are not recognised; a
//! config that uses one before the project list may be misread.

/// One project declared in the config text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredProject {
    pub id: String,
    /// `root`, relative to the config file's directory, when it is a literal.
    pub root: Option<String>,
}

/// Result of scanning a config file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfigScan {
    pub projects: Vec<DeclaredProject>,
    /// Problems found, for example an `id` that is not a string literal.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// A string literal; `literal` is false for a template with `${}`.
    Str {
        value: String,
        literal: bool,
    },
    Word(String),
    Punct(char),
}

fn tokenize(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        } else if c == '"' || c == '\'' || c == '`' {
            let (token, next) = read_string(&chars, i);
            tokens.push(token);
            i = next;
        } else if c.is_alphanumeric() || c == '_' || c == '$' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            tokens.push(Token::Word(chars[start..i].iter().collect()));
        } else {
            tokens.push(Token::Punct(c));
            i += 1;
        }
    }
    tokens
}

/// Reads a string starting at the quote at `start`; returns the token and the
/// index after the closing quote.
fn read_string(chars: &[char], start: usize) -> (Token, usize) {
    let quote = chars[start];
    let mut value = String::new();
    let mut literal = true;
    let mut i = start + 1;
    while i < chars.len() && chars[i] != quote {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let escaped = chars[i + 1];
            value.push(match escaped {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            i += 2;
            continue;
        }
        if quote == '`' && c == '$' && chars.get(i + 1) == Some(&'{') {
            literal = false;
        }
        if quote != '`' && c == '\n' {
            // Unterminated single-line string: stop at the line end.
            literal = false;
            break;
        }
        value.push(c);
        i += 1;
    }
    (Token::Str { value, literal }, i + 1)
}

fn key_name(token: &Token) -> Option<&str> {
    match token {
        Token::Word(w) => Some(w),
        Token::Str {
            value,
            literal: true,
        } => Some(value),
        _ => None,
    }
}

/// Scans config text for declared projects.
pub fn scan_config_projects(text: &str) -> ConfigScan {
    let tokens = tokenize(text);
    let mut scan = ConfigScan::default();
    let Some(open) = tokens.windows(3).position(|w| {
        key_name(&w[0]) == Some("projects")
            && w[1] == Token::Punct(':')
            && w[2] == Token::Punct('[')
    }) else {
        scan.problems
            .push("no `projects: [...]` list found in the config text".to_string());
        return scan;
    };
    // depth 1 = inside the projects array; depth 2 = inside one project object.
    let mut depth = 0usize;
    let mut current: Option<(Option<String>, Option<String>)> = None;
    let mut i = open + 2;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Punct('[' | '{' | '(') => {
                depth += 1;
                if depth == 2 && tokens[i] == Token::Punct('{') {
                    current = Some((None, None));
                } else if depth == 2 {
                    scan.problems.push(
                        "an entry of `projects` is not an object literal; skipped".to_string(),
                    );
                }
            }
            Token::Punct(']' | '}' | ')') => {
                if depth == 2
                    && let Some((id, root)) = current.take()
                {
                    match id {
                        Some(id) => scan.projects.push(DeclaredProject { id, root }),
                        None => scan.problems.push(
                            "a project object has no string literal `id`; skipped".to_string(),
                        ),
                    }
                }
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return scan;
                }
            }
            token if depth == 2 && current.is_some() => {
                let is_key = tokens.get(i + 1) == Some(&Token::Punct(':'))
                    && (i == 0 || matches!(tokens[i - 1], Token::Punct('{' | ',')));
                if let (true, Some(key @ ("id" | "root"))) = (is_key, key_name(token)) {
                    let value = tokens.get(i + 2);
                    let ends = matches!(tokens.get(i + 3), Some(Token::Punct(',' | '}')));
                    let entry = current.as_mut().expect("checked above");
                    match value {
                        Some(Token::Str {
                            value,
                            literal: true,
                        }) if ends => {
                            if key == "id" {
                                entry.0 = Some(value.clone());
                            } else {
                                entry.1 = Some(value.clone());
                            }
                            i += 2;
                        }
                        _ => scan.problems.push(format!(
                            "a project `{key}` is not a plain string literal; not read"
                        )),
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    scan.problems
        .push("the `projects` list is not closed".to_string());
    scan
}
