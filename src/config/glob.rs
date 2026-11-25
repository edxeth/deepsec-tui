//! Pi's glob dialect for `enabledModels`: minimatch 11 with `{ nocase: true }`.
//!
//! Pi tests each glob with `minimatch("provider/id", glob, { nocase: true })`
//! and `minimatch(id, glob, { nocase: true })`. This module ports the parts of
//! minimatch 11 (and its portion matcher `@isaacs/nonrecursive-glob-match`)
//! that decide a result for such strings on a POSIX platform:
//!
//! - `#` comments match nothing; an empty pattern matches only `""`;
//!   leading `!` characters negate (an odd count).
//! - brace expansion (`{a,b}`, `{1..3}`) before matching ([`super::braces`]).
//! - the pattern and the path are split on runs of `/`; a `*`, `?` or class
//!   never crosses `/`; a `**` portion matches zero or more portions.
//! - per portion: `*`, `?`, `[...]` classes (negation, ranges, POSIX
//!   classes), backslash escapes and the extglobs `@(..)` `?(..)` `*(..)` `+(..)`
//!   `!(..)`, matched by a Thompson-NFA simulation like the original.
//! - dot rule: a portion that starts with `.` only matches when a literal
//!   `.` matches its first character; `.` and `..` only match literally;
//!   `**` does not walk such portions.
//!
//! Not ported: Windows paths, the `matchBase`, `partial`, `dot` and
//! `noext` options (Pi does not set them), and Unicode normalization. POSIX
//! classes such as `[[:alpha:]]` use Rust's char predicates, which agree
//! with the Unicode properties of the original for ASCII.

use super::braces::brace_expand;

/// A compiled pattern, so one pattern can be tested against many paths.
pub struct Glob {
    negate: bool,
    kind: Kind,
}

enum Kind {
    Comment,
    Empty,
    Rows(Vec<Vec<Portion>>),
}

enum Portion {
    Globstar,
    /// Compared as is (the pattern had no magic and no cased chars).
    Literal(String),
    Matcher(Matcher),
}

impl Glob {
    pub fn new(pattern: &str) -> Glob {
        if pattern.starts_with('#') {
            return Glob {
                negate: false,
                kind: Kind::Comment,
            };
        }
        if pattern.is_empty() {
            return Glob {
                negate: false,
                kind: Kind::Empty,
            };
        }
        let bangs = pattern.chars().take_while(|c| *c == '!').count();
        let negate = bangs % 2 == 1;
        let rest: String = pattern.chars().skip(bangs).collect();
        let mut seen = Vec::new();
        for expanded in brace_expand(&rest) {
            if !seen.contains(&expanded) {
                seen.push(expanded);
            }
        }
        let rows = seen
            .iter()
            .map(|s| level_one_optimize(slash_split(s)))
            .map(|parts| parts.iter().map(|p| parse_portion(p)).collect())
            .collect();
        Glob {
            negate,
            kind: Kind::Rows(rows),
        }
    }

    pub fn is_match(&self, path: &str) -> bool {
        match &self.kind {
            Kind::Comment => false,
            Kind::Empty => path.is_empty(),
            Kind::Rows(rows) => {
                let file = slash_split(path);
                let hit = rows.iter().any(|row| match_one(&file, row));
                hit != self.negate
            }
        }
    }
}

fn slash_split(s: &str) -> Vec<String> {
    // JS `s.split(/\/+/)`
    let mut parts = vec![String::new()];
    let mut prev_slash = false;
    for c in s.chars() {
        if c == '/' {
            if !prev_slash {
                parts.push(String::new());
            }
            prev_slash = true;
        } else {
            parts.last_mut().unwrap().push(c);
            prev_slash = false;
        }
    }
    parts
}

/// minimatch's default optimization: drop repeated `**`, resolve `..`.
fn level_one_optimize(parts: Vec<String>) -> Vec<String> {
    let mut set: Vec<String> = Vec::new();
    for part in parts {
        let prev = set.last().cloned();
        if part == "**" && prev.as_deref() == Some("**") {
            continue;
        }
        if part == ".."
            && let Some(prev) = &prev
            && !prev.is_empty()
            && prev != ".."
            && prev != "."
            && prev != "**"
        {
            set.pop();
            continue;
        }
        set.push(part);
    }
    if set.is_empty() {
        vec![String::new()]
    } else {
        set
    }
}

fn parse_portion(p: &str) -> Portion {
    if p == "**" {
        return Portion::Globstar;
    }
    if p.is_empty() {
        return Portion::Literal(String::new());
    }
    if let Some(lit) = literal(p)
        && p.to_uppercase() == p.to_lowercase()
    {
        return Portion::Literal(lit);
    }
    Portion::Matcher(Matcher::new(p, true))
}

/// Index of the `]` closing the class at `start`, as minimatch's `classEnd`.
fn class_end(p: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    if matches!(p.get(i), Some('!') | Some('^')) {
        i += 1;
    }
    let mut saw_start = false;
    while i < p.len() {
        let c = p[i];
        if c == ']' && saw_start {
            return Some(i);
        }
        saw_start = true;
        if c == '\\' {
            i += 1;
        }
        i += 1;
    }
    None
}

/// The string a portion matches when it has no magic (minimatch `literal`).
fn literal(pattern: &str) -> Option<String> {
    if pattern == "+()" || pattern == "@()" {
        return Some(pattern.to_string());
    }
    let p: Vec<char> = pattern.chars().collect();
    let mut lit = String::new();
    let mut i = 0;
    while i < p.len() {
        let c = p[i];
        if c == '\\' {
            i += 1;
            lit.push(*p.get(i).unwrap_or(&'\\'));
        } else if c == '*' || c == '?' {
            return None;
        } else if c == '[' {
            match class_end(&p, i) {
                None => lit.push(c),
                Some(close) => {
                    let mut body = &p[i + 1..close];
                    if body.first() == Some(&'\\') {
                        body = &body[1..];
                    }
                    if body.len() != 1 || matches!(p.get(i + 1), Some('!') | Some('^')) {
                        return None;
                    }
                    lit.push(body[0]);
                    i = close;
                }
            }
        } else if "+@!".contains(c)
            && p.get(i + 1) == Some(&'(')
            && p[(i + 2).min(p.len())..].contains(&')')
        {
            return None;
        } else {
            lit.push(c);
        }
        i += 1;
    }
    Some(lit)
}

fn portion_match(p: &Portion, f: &str) -> bool {
    match p {
        Portion::Literal(s) => s == f,
        Portion::Matcher(m) => !f.is_empty() && m.test(f),
        Portion::Globstar => unreachable!("globstar is handled by match_one"),
    }
}

fn walkable(f: &str) -> bool {
    f != "." && f != ".." && !f.starts_with('.')
}

/// minimatch's row match: portions in order, `**` swallowing walkable
/// portions, and a trailing `/` in the path allowed.
fn match_one(file: &[String], pattern: &[Portion]) -> bool {
    let (fl, pl) = (file.len(), pattern.len());
    let (mut fi, mut pi) = (0, 0);
    while fi < fl && pi < pl {
        let p = &pattern[pi];
        if let Portion::Globstar = p {
            if pi + 1 == pl {
                return file[fi..].iter().all(|f| walkable(f));
            }
            let mut fr = fi;
            while fr < fl {
                if match_one(&file[fr..], &pattern[pi + 1..]) {
                    return true;
                }
                if !walkable(&file[fr]) {
                    break;
                }
                fr += 1;
            }
            return false;
        }
        if !portion_match(p, &file[fi]) {
            return false;
        }
        fi += 1;
        pi += 1;
    }
    if fi == fl && pi == pl {
        return true;
    }
    if fi == fl {
        return false;
    }
    // pattern done, path left: only a trailing '' (from a trailing /)
    fi == fl - 1 && file[fi].is_empty()
}

// ---------------------------------------------------------------------------
// Portion matcher (port of @isaacs/nonrecursive-glob-match)

#[derive(Clone, Debug)]
enum Tok {
    Lit(char),
    Any,
    Star,
    Class(Class),
    Open(char),
    Bar,
    Close,
}

#[derive(Clone, Debug)]
enum Item {
    Lit(char),
    Any,
    Star,
    Class(Class),
    Ext(char, Vec<Vec<Item>>),
}

#[derive(Clone, Debug)]
struct Class {
    negate: bool,
    /// inclusive char ranges
    ranges: Vec<(char, char)>,
    /// POSIX classes defined by a positive predicate
    posix: Vec<Posix>,
    /// POSIX classes defined as a complement (`graph`, `print`)
    posix_neg: Vec<Posix>,
    nocase: bool,
    /// A class that can never match (no members left).
    never: bool,
}

#[derive(Clone, Copy, Debug)]
enum Posix {
    Alnum,
    Alpha,
    Ascii,
    Blank,
    Cntrl,
    Digit,
    Lower,
    Punct,
    Space,
    Upper,
    Word,
    Xdigit,
    /// `[:graph:]` is "not Z and not C"; this is the "Z or C" part.
    SpaceOrControl,
    /// `[:print:]` is "not C"; this is the "C" part.
    Control,
}

const POSIX_CLASSES: [(&str, Posix, bool); 14] = [
    ("[:alnum:]", Posix::Alnum, false),
    ("[:alpha:]", Posix::Alpha, false),
    ("[:ascii:]", Posix::Ascii, false),
    ("[:blank:]", Posix::Blank, false),
    ("[:cntrl:]", Posix::Cntrl, false),
    ("[:digit:]", Posix::Digit, false),
    ("[:graph:]", Posix::SpaceOrControl, true),
    ("[:lower:]", Posix::Lower, false),
    ("[:print:]", Posix::Control, true),
    ("[:punct:]", Posix::Punct, false),
    ("[:space:]", Posix::Space, false),
    ("[:upper:]", Posix::Upper, false),
    ("[:word:]", Posix::Word, false),
    ("[:xdigit:]", Posix::Xdigit, false),
];

impl Posix {
    fn test(self, c: char) -> bool {
        match self {
            Posix::Alnum => c.is_alphanumeric(),
            Posix::Alpha => c.is_alphabetic(),
            Posix::Ascii => c.is_ascii(),
            Posix::Blank => {
                c == '\t'
                    || (c.is_whitespace()
                        && !matches!(
                            c,
                            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
                        ))
            }
            Posix::Cntrl | Posix::Control => c.is_control(),
            Posix::Digit => c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric()),
            Posix::Lower => c.is_lowercase(),
            Posix::Punct => {
                c.is_ascii_punctuation()
                    || (!c.is_ascii()
                        && !c.is_alphanumeric()
                        && !c.is_whitespace()
                        && !c.is_control())
            }
            Posix::Space => c.is_whitespace(),
            Posix::Upper => c.is_uppercase(),
            Posix::Word => c.is_alphanumeric() || c == '_',
            Posix::Xdigit => c.is_ascii_hexdigit(),
            Posix::SpaceOrControl => c.is_whitespace() || c.is_control(),
        }
    }
}

fn case_variants(c: char) -> Vec<char> {
    let mut v = vec![c];
    let mut lower = c.to_lowercase();
    if let (Some(l), None) = (lower.next(), lower.next()) {
        v.push(l);
    }
    let mut upper = c.to_uppercase();
    if let (Some(u), None) = (upper.next(), upper.next()) {
        v.push(u);
    }
    v
}

impl Class {
    fn test(&self, c: char) -> bool {
        if self.never {
            return false;
        }
        let variants = if self.nocase {
            case_variants(c)
        } else {
            vec![c]
        };
        let in_ranges = variants
            .iter()
            .any(|v| self.ranges.iter().any(|(lo, hi)| lo <= v && v <= hi))
            || variants
                .iter()
                .any(|v| self.posix.iter().any(|p| p.test(*v)));
        let in_negs = variants
            .iter()
            .any(|v| self.posix_neg.iter().any(|p| p.test(*v)));
        let has_ranges = !self.ranges.is_empty() || !self.posix.is_empty();
        let has_negs = !self.posix_neg.is_empty();
        let a = has_ranges && (in_ranges != self.negate);
        let b = has_negs && (in_negs == self.negate);
        a || b
    }
}

/// Port of `parseClass`. Returns the class and the chars consumed; 0 consumed
/// means the `[` is a literal.
fn parse_class(p: &[char], pos: usize, nocase: bool) -> (Option<Class>, usize) {
    let never = |consumed| {
        (
            Some(Class {
                negate: false,
                ranges: vec![],
                posix: vec![],
                posix_neg: vec![],
                nocase,
                never: true,
            }),
            consumed,
        )
    };
    let mut ranges: Vec<(char, char)> = Vec::new();
    let mut posix = Vec::new();
    let mut posix_neg = Vec::new();
    let mut i = pos + 1;
    let mut saw_start = false;
    let mut escaping = false;
    let mut negate = false;
    let mut end_pos = pos;
    let mut range_start: Option<char> = None;
    'outer: while i < p.len() {
        let c = p[i];
        if (c == '!' || c == '^') && i == pos + 1 {
            negate = true;
            i += 1;
            continue;
        }
        if c == ']' && saw_start && !escaping {
            end_pos = i + 1;
            break;
        }
        saw_start = true;
        if c == '\\' && !escaping {
            escaping = true;
            i += 1;
            continue;
        }
        if c == '[' && !escaping {
            for (name, class, neg) in POSIX_CLASSES {
                let name: Vec<char> = name.chars().collect();
                if p[i..].starts_with(&name) {
                    if range_start.is_some() {
                        return never(p.len() - pos);
                    }
                    i += name.len();
                    if neg {
                        posix_neg.push(class);
                    } else {
                        posix.push(class);
                    }
                    continue 'outer;
                }
            }
        }
        escaping = false;
        if let Some(start) = range_start.take() {
            if c >= start {
                ranges.push((start, c));
            }
            i += 1;
            continue;
        }
        if p.get(i + 1) == Some(&'-') && p.get(i + 2) == Some(&']') {
            ranges.push((c, c));
            ranges.push(('-', '-'));
            i += 2;
            continue;
        }
        if p.get(i + 1) == Some(&'-') {
            range_start = Some(c);
            i += 2;
            continue;
        }
        ranges.push((c, c));
        i += 1;
    }
    if end_pos < i {
        return (None, 0);
    }
    if ranges.is_empty() && posix.is_empty() && posix_neg.is_empty() {
        return never(p.len() - pos);
    }
    (
        Some(Class {
            negate,
            ranges,
            posix,
            posix_neg,
            nocase,
            never: false,
        }),
        end_pos - pos,
    )
}

fn tokenize(p: &[char], nocase: bool, noext: bool) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut i = 0;
    while i < p.len() {
        let c = p[i];
        if c == '\\' {
            let ch = p.get(i + 1).copied().unwrap_or(c);
            toks.push(Tok::Lit(ch));
            i += if i + 1 < p.len() { 2 } else { 1 };
            continue;
        }
        if c == '[' {
            let (class, consumed) = parse_class(p, i, nocase);
            if consumed > 0 {
                toks.push(Tok::Class(class.unwrap()));
                i += consumed;
                continue;
            }
        }
        if !noext && "!?+*@".contains(c) && p.get(i + 1) == Some(&'(') {
            toks.push(Tok::Open(c));
            i += 2;
            continue;
        }
        toks.push(match c {
            '|' if !noext => Tok::Bar,
            ')' if !noext => Tok::Close,
            '*' => Tok::Star,
            '?' => Tok::Any,
            _ => Tok::Lit(c),
        });
        i += 1;
    }
    toks
}

fn pair(toks: &[Tok]) -> std::collections::HashMap<usize, usize> {
    let mut pairs = std::collections::HashMap::new();
    let mut stack = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        match t {
            Tok::Open(_) => stack.push(i),
            Tok::Close => {
                if let Some(o) = stack.pop() {
                    pairs.insert(o, i);
                }
            }
            _ => {}
        }
    }
    pairs
}

fn build(
    toks: &[Tok],
    pairs: &std::collections::HashMap<usize, usize>,
    start: usize,
    end: usize,
    top: bool,
) -> Vec<Vec<Item>> {
    let mut alts: Vec<Vec<Item>> = vec![Vec::new()];
    let mut i = start;
    while i < end {
        let seq = alts.last_mut().unwrap();
        match &toks[i] {
            Tok::Open(t) => {
                if let Some(&close) = pairs.get(&i) {
                    let sub = build(toks, pairs, i + 1, close, false);
                    alts.last_mut().unwrap().push(Item::Ext(*t, sub));
                    i = close;
                } else {
                    seq.push(Item::Lit(*t));
                    seq.push(Item::Lit('('));
                }
            }
            Tok::Bar if !top => alts.push(Vec::new()),
            Tok::Bar => seq.push(Item::Lit('|')),
            Tok::Close => seq.push(Item::Lit(')')),
            Tok::Lit(c) => seq.push(Item::Lit(*c)),
            Tok::Any => seq.push(Item::Any),
            Tok::Star => seq.push(Item::Star),
            Tok::Class(c) => seq.push(Item::Class(c.clone())),
        }
        i += 1;
    }
    alts
}

type NodeId = usize;
const MATCH: NodeId = 0;

enum Node {
    Match,
    Lit(char, NodeId),
    Any(NodeId),
    Star(NodeId),
    Class(Class, NodeId),
    Split(Vec<NodeId>),
    Neg { sub: NodeId, next: NodeId },
}

struct Matcher {
    nodes: Vec<Node>,
    start: NodeId,
    nocase: bool,
}

impl Matcher {
    fn new(pattern: &str, nocase: bool) -> Matcher {
        let p: Vec<char> = pattern.chars().collect();
        // a pattern that is only an empty extglob is not an extglob
        let only_empty_ext = p.len() == 3 && "?*+@".contains(p[0]) && p[1] == '(' && p[2] == ')';
        let toks = tokenize(&p, nocase, only_empty_ext);
        let pairs = pair(&toks);
        let items = build(&toks, &pairs, 0, toks.len(), true).swap_remove(0);
        let mut m = Matcher {
            nodes: vec![Node::Match],
            start: MATCH,
            nocase,
        };
        m.start = m.seq(&items, MATCH);
        m
    }

    fn push(&mut self, n: Node) -> NodeId {
        self.nodes.push(n);
        self.nodes.len() - 1
    }

    fn seq(&mut self, items: &[Item], next: NodeId) -> NodeId {
        items
            .iter()
            .rev()
            .fold(next, |next, it| self.item(it, next))
    }

    fn item(&mut self, it: &Item, next: NodeId) -> NodeId {
        match it {
            Item::Lit(c) => self.push(Node::Lit(*c, next)),
            Item::Any => self.push(Node::Any(next)),
            Item::Star => self.push(Node::Star(next)),
            Item::Class(c) => self.push(Node::Class(c.clone(), next)),
            Item::Ext(kind, alts) => match kind {
                '@' => {
                    let outs = alts.iter().map(|a| self.seq(a, next)).collect();
                    self.push(Node::Split(outs))
                }
                '?' => {
                    let mut outs = vec![next];
                    outs.extend(alts.iter().map(|a| self.seq(a, next)).collect::<Vec<_>>());
                    self.push(Node::Split(outs))
                }
                '!' => {
                    let outs = alts.iter().map(|a| self.seq(a, MATCH)).collect();
                    let sub = self.push(Node::Split(outs));
                    self.push(Node::Neg { sub, next })
                }
                _ => {
                    // * and +: loop back after each match
                    let after = self.push(Node::Split(Vec::new()));
                    let outs = alts.iter().map(|a| self.seq(a, after)).collect();
                    let entry = self.push(Node::Split(outs));
                    if let Node::Split(out) = &mut self.nodes[after] {
                        out.push(next);
                        out.push(entry);
                    }
                    if *kind == '*' { after } else { entry }
                }
            },
        }
    }

    fn lit_match(&self, l: char, c: char) -> bool {
        if l == c {
            return true;
        }
        if !self.nocase {
            return false;
        }
        let a = case_variants(l);
        case_variants(c).iter().any(|v| a.contains(v))
    }

    fn test(&self, s: &str) -> bool {
        let chars: Vec<char> = s.chars().collect();
        let sim = Sim {
            m: self,
            dots: s == "." || s == "..",
            dot_start: s.starts_with('.'),
        };
        let mut state = State::default();
        sim.add(&mut state, self.start, 0, true, &mut Vec::new());
        sim.done(&mut state);
        for (i, c) in chars.iter().enumerate() {
            if state.dead() {
                return false;
            }
            state = sim.step(&state, *c, i, true);
        }
        state.matched
    }
}

#[derive(Default, Clone)]
struct State {
    threads: Vec<NodeId>,
    matched: bool,
    runs: Vec<Run>,
    ids: Vec<NodeId>,
}

#[derive(Clone)]
struct Run {
    neg: NodeId,
    state: State,
}

impl State {
    fn dead(&self) -> bool {
        self.threads.is_empty() && !self.matched && self.runs.is_empty()
    }
}

fn same_state(a: &State, b: &State) -> bool {
    a.ids == b.ids
        && a.runs.len() == b.runs.len()
        && a.runs.iter().all(|r| {
            b.runs
                .iter()
                .any(|o| o.neg == r.neg && same_state(&o.state, &r.state))
        })
}

struct Sim<'a> {
    m: &'a Matcher,
    dots: bool,
    dot_start: bool,
}

impl Sim<'_> {
    fn restricted(&self, i: usize, top: bool) -> bool {
        top && (self.dots || (self.dot_start && i == 0))
    }

    fn done(&self, state: &mut State) {
        let mut ids = state.threads.clone();
        ids.sort_unstable();
        if state.matched {
            ids.insert(0, MATCH);
        }
        state.ids = ids;
    }

    /// `seen` holds the split/neg nodes this state already walked through.
    fn add(&self, state: &mut State, node: NodeId, i: usize, top: bool, seen: &mut Vec<NodeId>) {
        match &self.m.nodes[node] {
            Node::Split(out) => {
                if seen.contains(&node) {
                    return;
                }
                seen.push(node);
                for o in out.clone() {
                    self.add(state, o, i, top, seen);
                }
            }
            Node::Neg { sub, next } => {
                if seen.contains(&node) {
                    return;
                }
                seen.push(node);
                let mut sub_state = State::default();
                self.add(&mut sub_state, *sub, i, false, &mut Vec::new());
                self.done(&mut sub_state);
                self.add_run(
                    state,
                    Run {
                        neg: node,
                        state: sub_state,
                    },
                    *next,
                    i,
                    top,
                    seen,
                );
            }
            Node::Star(next) => {
                if self.restricted(i, top) {
                    return;
                }
                if !state.threads.contains(&node) {
                    state.threads.push(node);
                    self.add(state, *next, i, top, seen);
                }
            }
            Node::Match => state.matched = true,
            _ => {
                if !state.threads.contains(&node) {
                    state.threads.push(node);
                }
            }
        }
    }

    fn add_run(
        &self,
        state: &mut State,
        run: Run,
        next: NodeId,
        i: usize,
        top: bool,
        seen: &mut Vec<NodeId>,
    ) {
        if state
            .runs
            .iter()
            .any(|r| r.neg == run.neg && same_state(&r.state, &run.state))
        {
            return;
        }
        let matched = run.state.matched;
        state.runs.push(run);
        if !matched {
            self.add(state, next, i, top, seen);
        }
    }

    fn neg_next(&self, neg: NodeId) -> NodeId {
        match &self.m.nodes[neg] {
            Node::Neg { next, .. } => *next,
            _ => unreachable!("runs only hold negation nodes"),
        }
    }

    fn step(&self, state: &State, c: char, i: usize, top: bool) -> State {
        let mut next = State::default();
        let mut seen = Vec::new();
        for &th in &state.threads {
            match &self.m.nodes[th] {
                Node::Lit(l, n) => {
                    if self.m.lit_match(*l, c) {
                        self.add(&mut next, *n, i + 1, top, &mut seen);
                    }
                }
                Node::Any(n) => {
                    if !self.restricted(i, top) {
                        self.add(&mut next, *n, i + 1, top, &mut seen);
                    }
                }
                Node::Class(class, n) => {
                    if !self.restricted(i, top) && class.test(c) {
                        self.add(&mut next, *n, i + 1, top, &mut seen);
                    }
                }
                Node::Star(_) if !self.restricted(i, top) => {
                    self.add(&mut next, th, i + 1, top, &mut seen);
                }
                _ => {}
            }
        }
        if !self.restricted(i, top) {
            for run in &state.runs {
                let next_node = self.neg_next(run.neg);
                if run.state.dead() {
                    self.add_run(&mut next, run.clone(), next_node, i + 1, top, &mut seen);
                    continue;
                }
                let sub = self.step(&run.state, c, i, false);
                self.add_run(
                    &mut next,
                    Run {
                        neg: run.neg,
                        state: sub,
                    },
                    next_node,
                    i + 1,
                    top,
                    &mut seen,
                );
            }
        }
        self.done(&mut next);
        next
    }
}
