//! Whether a workspace config may set an AI route (review F4).
//!
//! deepsec applies `config.ai` (the default export's own `ai` property)
//! to process and revalidate (applyConfiguredModelRoute, cli.mjs
//! 75472-75485). The config is a program (TypeScript or JavaScript run by
//! deepsec), so deepsec-tui does not guess: it calls a config free of a
//! route only when it can show it, and every other case counts as a route
//! set by the workspace. Shown free is a file that
//! - is read as UTF-8 text, and lexes (comments, strings, templates,
//!   regular expressions) without a doubt;
//! - has exactly one default export, `export default <object>`,
//!   `export default defineConfig(<object>)` with defineConfig imported
//!   from deepsec's own package, or `module.exports = <object>`;
//! - whose object literal has only plain top-level keys (identifiers,
//!   strings or numbers without escapes, shorthand names), none of them
//!   `ai`, and no spread (`...`) or computed key (`[...]`).
//!
//! An `ai` key in any spelling or layout (`ai\n:`, `"ai":`, shorthand
//! `{ ai }`, `get ai()`), a spread of imported or other config parts, a
//! computed or escaped key, another export form or a file that cannot be read
//! all count as set. Not covered: code that the config or a module it
//! imports runs and that changes objects deepsec reads later (for example
//! `Object.prototype`); only running the config would show that.

use std::path::Path;

/// A token of the config text.
#[derive(Clone, Debug, PartialEq)]
enum Tok {
    /// An identifier or keyword; true when it holds an escape.
    Ident(String, bool),
    /// A string literal (its text without escapes); true when it held an
    /// escape.
    Str(String, bool),
    /// A template literal without substitutions.
    Template,
    Num,
    Regex,
    /// Punctuation; "..." is one token.
    P(String),
}

/// Lex JavaScript or TypeScript enough to find the default export. None
/// when the text cannot be lexed without a doubt.
fn lex(s: &str) -> Option<Vec<Tok>> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out: Vec<Tok> = Vec::new();
    let ident_start = |ch: char| ch.is_alphabetic() || ch == '_' || ch == '$' || ch == '\\';
    let ident_part =
        |ch: char| ident_start(ch) || ch.is_alphanumeric() || ch == '\u{200c}' || ch == '\u{200d}';
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() || ch == '\u{feff}' {
            i += 1;
        } else if ch == '/' && c.get(i + 1) == Some(&'/') {
            while i < c.len() && c[i] != '\n' && c[i] != '\u{2028}' && c[i] != '\u{2029}' {
                i += 1;
            }
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            let end =
                (i + 2..c.len().saturating_sub(1)).find(|&j| c[j] == '*' && c[j + 1] == '/')?;
            i = end + 2;
        } else if ch == '#' && i == 0 && c.get(1) == Some(&'!') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '"' || ch == '\'' {
            let mut text = String::new();
            let mut esc = false;
            i += 1;
            loop {
                let x = *c.get(i)?;
                if x == ch {
                    i += 1;
                    break;
                }
                if x == '\n' || x == '\r' {
                    return None;
                }
                if x == '\\' {
                    // An escaped key counts as a route (object_free), so
                    // the escape is not decoded.
                    esc = true;
                    i += 2;
                    continue;
                }
                text.push(x);
                i += 1;
            }
            out.push(Tok::Str(text, esc));
        } else if ch == '\x60' {
            // A template literal with substitutions is not followed: such a
            // file is not shown free.
            i += 1;
            loop {
                let x = *c.get(i)?;
                if x == '\\' {
                    i += 2;
                    continue;
                }
                if x == '\x60' {
                    i += 1;
                    break;
                }
                if x == '$' && c.get(i + 1) == Some(&'{') {
                    return None;
                }
                i += 1;
            }
            out.push(Tok::Template);
        } else if ch.is_ascii_digit()
            || (ch == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit))
        {
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '.' || c[i] == '_') {
                i += 1;
            }
            out.push(Tok::Num);
        } else if ident_start(ch) {
            let mut text = String::new();
            let mut esc = false;
            while i < c.len() && ident_part(c[i]) {
                if c[i] == '\\' {
                    esc = true;
                }
                text.push(c[i]);
                i += 1;
            }
            out.push(Tok::Ident(text, esc));
        } else if ch == '/' {
            // A regular expression where an expression may start, else
            // division (the usual rule after a value).
            let after_value = matches!(
                out.last(),
                Some(Tok::Ident(..) | Tok::Str(..) | Tok::Num | Tok::Template | Tok::Regex)
            ) || matches!(out.last(), Some(Tok::P(p)) if p == ")" || p == "]" || p == "}");
            if after_value {
                out.push(Tok::P("/".into()));
                i += 1;
                continue;
            }
            let mut class = false;
            i += 1;
            loop {
                let x = *c.get(i)?;
                match x {
                    '\n' | '\r' => return None,
                    '\\' => i += 1,
                    '[' => class = true,
                    ']' => class = false,
                    '/' if !class => break,
                    _ => {}
                }
                i += 1;
            }
            i += 1;
            while i < c.len() && c[i].is_alphanumeric() {
                i += 1;
            }
            out.push(Tok::Regex);
        } else if ch == '.' && c.get(i + 1) == Some(&'.') && c.get(i + 2) == Some(&'.') {
            out.push(Tok::P("...".into()));
            i += 3;
        } else {
            out.push(Tok::P(ch.to_string()));
            i += 1;
        }
    }
    Some(out)
}

fn is_p(t: Option<&Tok>, s: &str) -> bool {
    matches!(t, Some(Tok::P(p)) if p == s)
}

fn is_ident(t: Option<&Tok>, s: &str) -> bool {
    matches!(t, Some(Tok::Ident(x, false)) if x == s)
}

fn opens(t: &Tok) -> bool {
    matches!(t, Tok::P(p) if p == "{" || p == "(" || p == "[")
}

fn closes(t: &Tok) -> bool {
    matches!(t, Tok::P(p) if p == "}" || p == ")" || p == "]")
}

/// deepsec's own packages, whose defineConfig returns its argument
/// (config.mjs `defineConfig(config) { return config; }`).
fn deepsec_module(spec: &str) -> bool {
    spec == "deepsec" || spec.starts_with("deepsec/") || spec.starts_with("@deepsec/")
}

/// Whether `defineConfig` is bound only by `import { defineConfig } from
/// "<deepsec package>"` (not renamed).
fn define_config_from_deepsec(t: &[Tok]) -> bool {
    let mut from_deepsec = false;
    for (i, tok) in t.iter().enumerate() {
        if !is_ident(Some(tok), "defineConfig") {
            continue;
        }
        let prev = i.checked_sub(1).and_then(|k| t.get(k));
        if ["function", "const", "let", "var", "as", "class"]
            .iter()
            .any(|kw| is_ident(prev, kw))
        {
            return false;
        }
        // Inside the braces of an import?
        let Some(open) = t[..i]
            .iter()
            .rposition(|x| is_p(Some(x), "{") || is_p(Some(x), "}") || is_p(Some(x), ";"))
        else {
            continue;
        };
        if !is_p(t.get(open), "{") {
            continue;
        }
        let in_import = (open >= 1 && is_ident(t.get(open - 1), "import"))
            || (open >= 2
                && is_ident(t.get(open - 1), "type")
                && is_ident(t.get(open - 2), "import"));
        if !in_import {
            continue;
        }
        if is_ident(t.get(i + 1), "as") {
            return false;
        }
        let Some(close) = t[i..]
            .iter()
            .position(|x| is_p(Some(x), "}"))
            .map(|j| j + i)
        else {
            return false;
        };
        match (t.get(close + 1), t.get(close + 2)) {
            (Some(Tok::Ident(f, false)), Some(Tok::Str(spec, false)))
                if f == "from" && deepsec_module(spec) =>
            {
                from_deepsec = true;
            }
            _ => return false,
        }
    }
    from_deepsec
}

/// The tokens of the default-exported object literal, from its `{` to
/// its `}`, or None.
fn exported_object(t: &[Tok]) -> Option<&[Tok]> {
    let mut starts = Vec::new();
    let mut depth = 0i32;
    for i in 0..t.len() {
        if depth == 0 {
            if is_ident(t.get(i), "export") && is_ident(t.get(i + 1), "default") {
                starts.push(i + 2);
            }
            if is_ident(t.get(i), "module")
                && is_p(t.get(i + 1), ".")
                && is_ident(t.get(i + 2), "exports")
            {
                if !is_p(t.get(i + 3), "=") {
                    return None;
                }
                starts.push(i + 4);
            }
            // `export { c as default }`, `exports.default = `: another form.
            let after_export = i >= 1 && is_ident(t.get(i - 1), "export");
            if is_ident(t.get(i), "default") && !after_export {
                return None;
            }
            if is_ident(t.get(i), "exports") && !(i >= 2 && is_ident(t.get(i - 2), "module")) {
                return None;
            }
        }
        if opens(&t[i]) {
            depth += 1;
        } else if closes(&t[i]) {
            depth -= 1;
        }
    }
    let [start] = starts[..] else { return None };
    let mut open = start;
    if is_ident(t.get(start), "defineConfig") && is_p(t.get(start + 1), "(") {
        if !define_config_from_deepsec(t) {
            return None;
        }
        open = start + 2;
    }
    if !is_p(t.get(open), "{") {
        return None;
    }
    let mut depth = 0i32;
    for (j, tok) in t.iter().enumerate().skip(open) {
        if opens(tok) {
            depth += 1;
        } else if closes(tok) {
            depth -= 1;
            if depth == 0 {
                return is_p(Some(tok), "}").then(|| &t[open..=j]);
            }
        }
    }
    None
}

/// Whether the object literal obj (`{` to `}`) is shown to have no own
/// top-level `ai` property.
fn object_free(obj: &[Tok]) -> bool {
    let inner = &obj[1..obj.len() - 1];
    let mut props: Vec<&[Tok]> = Vec::new();
    let mut depth = 0i32;
    let mut from = 0;
    for (i, tok) in inner.iter().enumerate() {
        if opens(tok) {
            depth += 1;
        } else if closes(tok) {
            depth -= 1;
        } else if is_p(Some(tok), ",") && depth == 0 {
            props.push(&inner[from..i]);
            from = i + 1;
        }
    }
    props.push(&inner[from..]);
    props.into_iter().filter(|p| !p.is_empty()).all(|p| {
        // get, set, async and * before a method name.
        let mut k = 0;
        loop {
            let modifier = matches!(p.get(k), Some(Tok::Ident(x, false)) if x == "get" || x == "set" || x == "async")
                && p.len() > k + 1
                && !is_p(p.get(k + 1), ":")
                && !is_p(p.get(k + 1), "(");
            if modifier || is_p(p.get(k), "*") {
                k += 1;
            } else {
                break;
            }
        }
        let key = match p.get(k) {
            Some(Tok::Ident(x, false)) | Some(Tok::Str(x, false)) => x.as_str(),
            Some(Tok::Num) => "",
            _ => return false,
        };
        key != "ai" && (p.len() == k + 1 || is_p(p.get(k + 1), ":") || is_p(p.get(k + 1), "("))
    })
}

/// Whether config text is shown free of an AI route (see the module
/// documentation). False means: the workspace may set the route.
pub fn shown_free(text: &str) -> bool {
    let Some(tokens) = lex(text) else {
        return false;
    };
    exported_object(&tokens).is_some_and(object_free)
}

/// Whether the config file may set an AI route: true unless the file is
/// read and [shown_free].
pub fn file_may_set_route(file: &Path) -> bool {
    std::fs::read_to_string(file).map_or(true, |t| !shown_free(&t))
}

#[cfg(test)]
mod tests {
    use super::*;

    // An ai key in any layout, shorthand, spread, an imported
    // config, another export form or text that does not lex is not shown
    // free; plain configs, deepsec init's own too, are (review F4).
    #[test]
    fn only_configs_shown_free_of_an_ai_route_are_free() {
        let set = [
            // The reviewer's multiline example.
            "export default { ai\n: { mode: 'custom', provider: 'elsewhere', baseUrl: 'https://other.invalid', apiKeyEnv: 'FAKE_KEY' } }",
            "export default { projects: [], ai }",
            "import base from './base';\nexport default { ...base, projects: [] }",
            "import { defineConfig } from 'deepsec/config';\nexport default defineConfig({ projects: [], ...shared })",
            "export default { \"ai\": { mode: 'gateway' }, projects: [] }",
            "export default { 'ai' : {}, projects: [] }",
            "export default { [\"a\" + \"i\"]: {}, projects: [] }",
            "export default { \\u0061i: {}, projects: [] }",
            "export default { \"\\x61i\": {}, projects: [] }",
            "export default { get ai() { return {}; }, projects: [] }",
            "export default { ai() { return {}; }, projects: [] }",
            "import cfg from './deepsec.base';\nexport default cfg;",
            "const c = { projects: [] };\nexport default c;",
            "const c = { projects: [] };\nexport { c as default };",
            "import { defineConfig } from './my-helpers';\nexport default defineConfig({ projects: [] })",
            "import { defineConfig as d } from 'deepsec/config';\nexport default d({ projects: [] })",
            "module.exports = { projects: [], ai: {} }",
            "export default { projects: [`x${1}`] }",
            "export default { projects: [\"unterminated ] }",
            "",
        ];
        for text in set {
            assert!(!shown_free(text), "{text}");
        }
        let free = [
            // deepsec init's template (cli.mjs emptyConfigTs) with a project.
            "import { defineConfig } from \"deepsec/config\";\nimport { generatedMatchersPlugin } from \"./generated-matchers.js\";\n\nexport default defineConfig({\n  projects: [\n    { id: \"web\", root: \"..\" }, // ai: not here\n  ],\n  plugins: [generatedMatchersPlugin],\n});\n",
            "export default { projects: [{ id: \"ai\", root: \"..\", ai: 1 }], openai: 1, aim: 2 };",
            "/* ai: { mode: 'gateway' } */ export default { projects: [], defaultModel: 'a/b', ignore: [/ai\\//] }",
            "module.exports = { projects: [] };",
            "export default { projects: [] } satisfies Config;",
        ];
        for text in free {
            assert!(shown_free(text), "{text}");
        }
        assert!(file_may_set_route(Path::new(
            "/nonexistent/deepsec.config.ts"
        )));
    }
}
