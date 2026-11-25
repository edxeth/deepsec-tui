use proptest::prelude::*;
use ratatui::style::Modifier;

use super::*;

fn doc(src: &str, w: usize) -> Doc {
    render(&parse(src), w, &Theme::neutral())
}

fn all_fit(d: &Doc, w: usize) {
    for (i, l) in d.lines.iter().enumerate() {
        assert!(
            l.width() <= w,
            "row {i} is {} wide at {w}: {:?}",
            l.width(),
            l.to_string()
        );
    }
}

/// The style of the first cell that holds this text.
fn style_of(d: &Doc, needle: &str) -> Style {
    for l in &d.lines {
        for s in &l.spans {
            if s.content.contains(needle) {
                return s.style;
            }
        }
    }
    panic!("no span holds {needle:?}: {:?}", d.plain);
}

// Headings are drawn in the theme's heading style, without their marks, and
// are listed as sections with stable ids (a leading number is not part of it).
#[test]
fn headings_take_the_heading_style_and_give_sections() {
    let d = doc(
        "# Using it\n\n## 3. Routines\n\n### For a **pull** request\n",
        60,
    );
    assert_eq!(d.plain[0], "Using it");
    assert!(
        style_of(&d, "Using it")
            .add_modifier
            .contains(Modifier::BOLD)
    );
    assert!(!d.plain.iter().any(|l| l.contains('#')), "{:?}", d.plain);
    let ids: Vec<&str> = d.sections.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["using-it", "routines", "for-a-pull-request"]);
    let s = &d.sections[2];
    assert_eq!((s.title.as_str(), s.level), ("For a pull request", 3));
    assert_eq!(d.plain[s.line], "For a pull request");
}

// Paragraph lines join into one paragraph and wrap at the width; a blank line ends it.
#[test]
fn paragraphs_join_their_lines_and_wrap() {
    let d = doc("one two three\nfour five six seven\n\nnext", 12);
    all_fit(&d, 12);
    let text: Vec<&str> = d.plain.iter().map(|l| l.trim_end()).collect();
    assert_eq!(
        text,
        ["one two", "three four", "five six", "seven", "", "next"]
    );
}

// Bullet and numbered items start with their mark; their continuation rows line up
// under the words, not under the mark.
#[test]
fn lists_keep_their_marks_and_indent_continuations() {
    let d = doc(
        "- alpha beta gamma delta\n- second\n\n1. one two three four\n2. two",
        16,
    );
    all_fit(&d, 16);
    assert_eq!(d.plain[0], "  · alpha beta");
    assert_eq!(d.plain[1], "    gamma delta");
    assert_eq!(d.plain[2], "  · second");
    assert_eq!(d.plain[4], "  1. one two");
    assert_eq!(d.plain[5], "     three four");
    assert_eq!(d.plain[6], "  2. two");
    let ascii = render(&parse("- item"), 20, &Theme::new(false, true));
    assert_eq!(ascii.plain[0], "  - item");
}

// Bold is drawn in the strong style without its marks; inline code without its backticks
// in the default ink; an unclosed mark stays in the text.
#[test]
fn bold_and_code_lose_their_marks() {
    let d = doc(
        "Run **the scan** with `process --limit 50` now, a ** b and `c",
        80,
    );
    assert_eq!(
        d.plain[0],
        "Run the scan with process --limit 50 now, a ** b and `c"
    );
    assert!(
        style_of(&d, "the scan")
            .add_modifier
            .contains(Modifier::BOLD)
    );
    assert_eq!(style_of(&d, "process --limit"), Style::default());
}

// A word wider than the screen is broken, never cut and never wider than the width.
#[test]
fn a_line_wider_than_the_screen_is_broken_not_cut() {
    let long = "x".repeat(130);
    let d = doc(&format!("start {long} end"), 40);
    all_fit(&d, 40);
    let joined: String = d.plain.concat();
    assert_eq!(joined.matches('x').count(), 130);
    assert!(joined.contains("start") && joined.contains("end"));
}

const TABLE: &str = "| Situation | Recipe | By hand |\n|---|---|---|\n| First time on this repo | First audit of this repository | init --through coverage --then the rest of it |\n| About to push | Check what I am about to push | `process --files-from <list>` |\n";

// At 120 columns a table that fits is a grid: header and each row on one row, a rule
// under the header, columns aligned.
#[test]
fn a_table_at_120_columns_is_a_grid() {
    let d = doc(TABLE, 116);
    all_fit(&d, 116);
    assert!(d.plain[0].starts_with("Situation"), "{:?}", d.plain);
    let col2 = d.plain[0].find("Recipe").expect("header");
    assert!(d.plain[1].chars().all(|c| c == '─'), "{:?}", d.plain);
    assert!(d.plain[2].starts_with("First time on this repo"));
    assert_eq!(d.plain[2].find("First audit"), Some(col2));
    assert_eq!(d.plain[3].find("Check what I"), Some(col2));
    assert_eq!(d.plain.len(), 4);
    assert!(
        style_of(&d, "Situation")
            .add_modifier
            .contains(Modifier::BOLD)
    );
}

// At 80 columns the same table keeps its columns and wraps inside them; nothing is cut.
#[test]
fn a_table_at_80_columns_wraps_inside_its_columns() {
    let d = doc(TABLE, 76);
    all_fit(&d, 76);
    assert!(d.plain[0].contains("Situation") && d.plain[0].contains("By hand"));
    let words: String = d.plain.join(" ");
    for w in [
        "init",
        "--through",
        "coverage",
        "--then",
        "rest",
        "--files-from",
    ] {
        assert!(words.contains(w), "{w} missing: {:?}", d.plain);
    }
    assert!(d.plain.len() > 4, "{:?}", d.plain);
}

// When a column would get fewer than MIN_COLUMN cells, each row becomes an entry: its first
// cell (bold) on one row, the other cells under it with their header.
#[test]
fn a_narrow_table_turns_into_entries() {
    let d = doc(TABLE, 36);
    all_fit(&d, 36);
    assert_eq!(d.plain[0], "First time on this repo");
    assert!(
        style_of(&d, "First time")
            .add_modifier
            .contains(Modifier::BOLD)
    );
    assert_eq!(d.plain[1], "  Recipe: First audit of this");
    assert!(d.plain.iter().any(|l| l.starts_with("  By hand: process")));
    let two = doc(
        "| A | B |\n|---|---|\n| first cell here | second cell words |\n",
        20,
    );
    assert_eq!(two.plain, ["first cell here", "  second cell words"]);
}

// Syntax the renderer does not know is shown as plain text; an indented line keeps its
// marks; a table without its rule row is plain lines; comments are hidden.
#[test]
fn unknown_syntax_is_shown_as_text() {
    let src = "> a quote\n\n[link](https://x.invalid) and ~~strike~~ and *it*\n\n    { git diff **x** `y`; }\n\n| a | b |\n| c | d |\n\n<!-- hidden note\nstill hidden -->\nafter";
    let d = doc(src, 80);
    let text = d.plain.join("\n");
    assert!(text.contains("> a quote"), "{text}");
    assert!(text.contains("[link](https://x.invalid) and ~~strike~~ and *it*"));
    assert!(text.contains("{ git diff **x** `y`; }"), "{text}");
    assert!(text.contains("| a | b |") && text.contains("| c | d |"));
    assert!(!text.contains("hidden"), "{text}");
    assert!(text.ends_with("after"));
}

// Cells split at pipes, but not at an escaped pipe or a pipe inside inline code.
#[test]
fn table_cells_keep_escaped_and_code_pipes() {
    assert_eq!(
        cells("| a \\| b | `x | y` | c |"),
        ["a | b", "`x | y`", "c"]
    );
}

proptest! {
    // Rendering any input at any width never panics and never gives a row wider than the
    // width; plain text and styled rows stay in step.
    #[test]
    fn rendering_never_panics_and_never_overflows(
        src in "(#{0,3} |- |1\\. |\\| |\\|---\\|---\\||    |<!-- |-->|\\*\\*|`|[a-z ]{1,12}|\u{65E5}|e\u{301}|\n){0,40}",
        w in 1usize..140,
        ascii in any::<bool>(),
    ) {
        let d = render(&parse(&src), w, &Theme::new(false, ascii));
        prop_assert_eq!(d.lines.len(), d.plain.len());
        for l in &d.lines {
            prop_assert!(l.width() <= w, "{} > {}: {:?}", l.width(), w, l.to_string());
        }
        for s in &d.sections {
            prop_assert!(s.line < d.lines.len());
        }
    }

    // Any text at all (not only markdown-like pieces): no panic, no wide row.
    #[test]
    fn rendering_any_text_never_overflows(src in any::<String>(), w in 1usize..100) {
        let d = render(&parse(&src), w, &Theme::neutral());
        for l in &d.lines {
            prop_assert!(l.width() <= w);
        }
    }
}
