use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::app::App;
use crate::app::screens::home::HomeScreen;

fn src() -> String {
    let mut s = String::from("# The guide\n\nIntro words.\n\n## 1. First part\n\n");
    for i in 0..60 {
        s.push_str(&format!("Paragraph {i} of the first part.\n\n"));
    }
    s.push_str("## 2. Second part\n\nNeedle here, a needle there.\n\n### Deep sub\n\nAnd a NEEDLE in capitals.\n");
    s
}

fn ctx_at(cols: u16, rows: u16) -> Ctx {
    let mut c = Ctx::for_tests();
    c.size = (cols, rows);
    c
}

fn ev(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Dispatch a key the way the app does: to the first listed id that
/// matches, else esc as Back.
fn press(g: &mut GuideScreen, code: KeyCode, ctx: &Ctx) -> Action {
    let e = ev(code);
    if g.typing() {
        return g.on_text(&e, ctx);
    }
    let hit = g.keys().into_iter().find(|k| k.matches(&e));
    match hit {
        Some(k) => g.on_key(k, &e, ctx),
        None if KeyId::Back.matches(&e) => g.on_key(KeyId::Back, &e, ctx),
        None => Action::None,
    }
}

fn search(g: &mut GuideScreen, text: &str, ctx: &Ctx) {
    press(g, KeyCode::Char('/'), ctx);
    for c in text.chars() {
        press(g, KeyCode::Char(c), ctx);
    }
    press(g, KeyCode::Enter, ctx);
}

// Scrolling stops at the first row and at the row that puts the last row of the guide at the
// bottom of the box; a page moves by the box height.
#[test]
fn scrolling_stays_within_the_text() {
    let ctx = ctx_at(120, 36);
    let mut g = GuideScreen::from_source(&src());
    press(&mut g, KeyCode::Up, &ctx);
    assert_eq!(g.top(), 0);
    // 36 rows: header, context, hints and the box's two borders leave 31.
    let view = 31;
    press(&mut g, KeyCode::PageDown, &ctx);
    assert_eq!(g.top(), view);
    press(&mut g, KeyCode::Char('G'), &ctx);
    let last = g.rows().len() - view;
    assert_eq!(g.top(), last);
    press(&mut g, KeyCode::Down, &ctx);
    press(&mut g, KeyCode::PageDown, &ctx);
    assert_eq!(g.top(), last);
    press(&mut g, KeyCode::PageUp, &ctx);
    assert_eq!(g.top(), last - view);
    press(&mut g, KeyCode::Char('g'), &ctx);
    assert_eq!(g.top(), 0);
}

// '/' finds every match (lower case ignores case, a capital makes it count), the context line
// shows the count, n and N step through the matches and wrap, and the view follows them.
#[test]
fn search_counts_and_jumps_between_matches() {
    let ctx = ctx_at(120, 36);
    let mut g = GuideScreen::from_source(&src());
    search(&mut g, "needle", &ctx);
    assert_eq!(g.match_count(), (3, Some(1)));
    let line = g.match_line().unwrap();
    assert!(g.rows()[line].contains("Needle here"), "{}", g.rows()[line]);
    assert!(line >= g.top() && line < g.top() + 31, "match out of view");
    assert!(g.context(&ctx).to_string().contains("match 1 of 3"));
    press(&mut g, KeyCode::Char('n'), &ctx);
    assert_eq!(g.match_count(), (3, Some(2)));
    press(&mut g, KeyCode::Char('n'), &ctx);
    press(&mut g, KeyCode::Char('n'), &ctx);
    assert_eq!(g.match_count(), (3, Some(1)));
    press(&mut g, KeyCode::Char('N'), &ctx);
    assert_eq!(g.match_count(), (3, Some(3)));
    assert!(g.rows()[g.match_line().unwrap()].contains("NEEDLE"));
    search(&mut g, "NEEDLE", &ctx);
    assert_eq!(g.match_count(), (1, Some(1)));
    search(&mut g, "zzz", &ctx);
    assert_eq!(g.match_count(), (0, None));
    assert!(g.context(&ctx).to_string().contains("no match"));
    assert!(!g.keys().contains(&KeyId::NextMatch));
}

// tab shows the sections (beside the text at 120 columns, in its place below); enter jumps to
// the section under the cursor and gives the text back.
#[test]
fn contents_jump_to_a_section() {
    for (cols, rows) in [(120, 36), (80, 24)] {
        let ctx = ctx_at(cols, rows);
        let mut g = GuideScreen::from_source(&src());
        press(&mut g, KeyCode::Tab, &ctx);
        assert!(g.keys().contains(&KeyId::Open), "{cols}");
        press(&mut g, KeyCode::Down, &ctx);
        press(&mut g, KeyCode::Enter, &ctx);
        let want = g.section_line("second-part").unwrap();
        assert_eq!(
            g.top(),
            want.min(g.rows().len() - (rows as usize - 5)),
            "{cols}"
        );
        assert!(
            g.keys().contains(&KeyId::ScrollV),
            "{cols}: back on the text"
        );
        assert_eq!(g.context(&ctx).to_string(), "2. Second part");
    }
}

// esc clears a search first, then leaves the list of sections, then goes back to Home.
#[test]
fn esc_clears_then_goes_back() {
    let mut app = App::new(ctx_at(120, 36), Box::new(HomeScreen::new()));
    app.wait_jobs();
    app.push(Box::new(GuideScreen::from_source(&src())));
    let key = |app: &mut App, code| {
        app.handle_key(ev(code));
        app.wait_jobs();
    };
    key(&mut app, KeyCode::Char('/'));
    key(&mut app, KeyCode::Char('n'));
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles().last().unwrap(), "Guide");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles().last().unwrap(), "Guide");
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles().last().unwrap(), "Home");
}

// The entry point at a section opens there; an unknown id opens the top and says so.
#[test]
fn opening_at_a_section() {
    let ctx = ctx_at(120, 36);
    let mut g = GuideScreen::at_section(&ctx, "for-a-pull-request");
    assert!(matches!(g.on_enter(&ctx), Action::None));
    press(&mut g, KeyCode::Up, &ctx);
    let line = g.section_line("for-a-pull-request").unwrap();
    // One row up from the section start (the key above moved it).
    assert_eq!(g.top(), line - 1);
    let mut g = GuideScreen::at_section(&ctx, "no-such-section");
    assert!(matches!(g.on_enter(&ctx), Action::Note(_)));
    press(&mut g, KeyCode::Down, &ctx);
    assert_eq!(g.top(), 1);
}

// The section ids other code may name stay in the guide.
#[test]
fn stable_section_ids_exist() {
    let ids = section_ids();
    for id in STABLE_IDS {
        assert!(ids.iter().any(|i| i == id), "{id} not in {ids:?}");
    }
}

/// The header row that marks the cheat sheet (docs/GUIDE.md, comment above
/// the table).
const CHEAT_SHEET_HEAD: &str = "| Situation | Recipe | By hand |";

// docs/GUIDE.md names only recipes that exist: every cell of the Recipe column of the cheat
// sheet is "-" or the exact name of a recipe in src/deepsec/recipes.rs, and every recipe there
// has a row.
#[test]
fn the_guide_names_only_real_recipes() {
    let names: Vec<&str> = crate::deepsec::recipes().iter().map(|r| r.name).collect();
    let lines: Vec<&str> = SOURCE.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.trim() == CHEAT_SHEET_HEAD)
        .expect("the cheat sheet header row is in docs/GUIDE.md");
    let mut named = Vec::new();
    for row in lines[start + 2..]
        .iter()
        .take_while(|l| l.trim().starts_with('|'))
    {
        let cells = markdown::cells(row);
        assert_eq!(cells.len(), 3, "{row}");
        let recipe = cells[1].clone();
        if recipe == "-" {
            continue;
        }
        assert!(
            names.contains(&recipe.as_str()),
            "the guide names the recipe {recipe:?}, which is not in the recipe table {names:?}"
        );
        named.push(recipe);
    }
    // Recipes that the recipes screen does not list (the run-it-again ones) need no row.
    for n in crate::deepsec::recipes()
        .iter()
        .filter(|r| r.listed)
        .map(|r| r.name)
    {
        assert!(
            named.iter().any(|x| x == n),
            "the cheat sheet has no row for the recipe {n:?}"
        );
    }
}

// DESIGN.md §6 Glossary: one source of truth. The guide's words part gives
// each glossary term a bullet "- **<words>:** " that starts with exactly the
// glossary's sentence.
#[test]
fn the_guide_explains_each_word_as_the_glossary_does() {
    for term in crate::glossary::ALL {
        let head = format!("- **{}:** ", term.words);
        let line = SOURCE
            .lines()
            .find(|l| l.starts_with(&head))
            .unwrap_or_else(|| panic!("docs/GUIDE.md has no bullet {head:?}"));
        assert!(
            line[head.len()..].starts_with(term.sentence),
            "docs/GUIDE.md explains {:?} otherwise than the glossary:\n{line}\nglossary: {}",
            term.words,
            term.sentence
        );
    }
}
