//! Behaviour of the findings browser on synthetic workspaces in temp
//! folders: key events into the app, assertions on the drawn screen.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};

use super::FindingsScreen;
use crate::app::ctx::Ctx;
use crate::app::{App, Outcome};
use crate::workspace;

pub struct Fx {
    _tmp: tempfile::TempDir,
    pub files: PathBuf,
    pub repo: PathBuf,
}

/// A workspace with one project 'web-store' and no records yet.
pub fn fixture() -> (Fx, Ctx) {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let repo = root.join("repo");
    let data = repo.join(".deepsec/data/web-store");
    std::fs::create_dir_all(data.join("files")).unwrap();
    std::fs::write(
        repo.join(".deepsec/deepsec.config.ts"),
        "export default { projects: [{ id: \"web-store\", root: \"..\" }] };",
    )
    .unwrap();
    std::fs::write(
        data.join("project.json"),
        r#"{"projectId":"web-store","rootPath":"/x"}"#,
    )
    .unwrap();
    let mut ctx = Ctx::for_tests();
    ctx.start_dir = repo.clone();
    ctx.workspace = workspace::discover_with_data_root(&repo, None).ok();
    ctx.project = Some("web-store".into());
    (
        Fx {
            _tmp: tmp,
            files: data.join("files"),
            repo,
        },
        ctx,
    )
}

pub fn finding(title: &str, severity: &str, verdict: Option<&str>) -> Value {
    let mut f = json!({
        "severity": severity,
        "vulnSlug": "sql-injection",
        "title": title,
        "description": "Synthetic description of the problem.",
        "lineNumbers": [41, 58],
        "recommendation": "Synthetic advice.",
        "confidence": "high",
        "producedByRunId": "20260101000000-aaaaaaaaaaaaaaaa"
    });
    if let Some(v) = verdict {
        f["revalidation"] = json!({
            "verdict": v, "reasoning": "Synthetic reasoning.",
            "revalidatedAt": "2026-01-02T00:00:00.000Z",
            "runId": "20260102000000-bbbbbbbbbbbbbbbb", "model": "synthetic/model"
        });
    }
    f
}

pub fn put(fx: &Fx, path: &str, status: &str, findings: Vec<Value>, extra: Value) {
    let mut rec = json!({
        "filePath": path,
        "projectId": "web-store",
        "candidates": [],
        "lastScannedAt": "2026-01-01T00:00:00.000Z",
        "lastScannedRunId": "20260101000000-ffffffffffffffff",
        "fileHash": "00",
        "findings": findings,
        "analysisHistory": [{
            "runId": "20260101000000-aaaaaaaaaaaaaaaa",
            "investigatedAt": "2026-01-01T00:00:00.000Z", "durationMs": 1,
            "agentType": "pi", "model": "synthetic/model", "modelConfig": {},
            "findingCount": 1, "phase": "process"
        }],
        "status": status
    });
    if let (Some(base), Some(add)) = (rec.as_object_mut(), extra.as_object()) {
        for (k, v) in add {
            base.insert(k.clone(), v.clone());
        }
    }
    let file = fx.files.join(format!("{path}.json"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, serde_json::to_string(&rec).unwrap()).unwrap();
}

/// Twelve findings: 8 open (not checked, true positive, uncertain) and 4
/// resolved, one per file.
pub fn twelve(fx: &Fx) {
    let rows = [
        (
            "Order search builds SQL from request parameters",
            "CRITICAL",
            Some("true-positive"),
        ),
        (
            "Refresh tokens never expire after password change",
            "HIGH",
            Some("true-positive"),
        ),
        ("Avatar upload accepts SVG with scripts", "HIGH", None),
        (
            "Proxy forwards the Host header from the client",
            "MEDIUM",
            Some("uncertain"),
        ),
        (
            "Postal code check runs a catastrophic regular expression",
            "MEDIUM",
            Some("true-positive"),
        ),
        ("Admin export lacks a role check", "MEDIUM", None),
        ("Retry loop drops the last failed job", "HIGH_BUG", None),
        ("Date parser ignores time zone suffix", "BUG", None),
        ("Old CSRF token check", "HIGH", Some("fixed")),
        ("Debug route left on", "LOW", Some("false-positive")),
        ("Known weak cipher", "MEDIUM", Some("accepted-risk")),
        ("Same SQL problem again", "CRITICAL", Some("duplicate")),
    ];
    for (i, (title, sev, verdict)) in rows.iter().enumerate() {
        put(
            fx,
            &format!("src/mod{i:02}/file.ts"),
            "analyzed",
            vec![finding(title, sev, *verdict)],
            json!({}),
        );
    }
}

pub fn open_app(ctx: Ctx, w: u16, h: u16) -> App {
    let screen = FindingsScreen::new(&ctx);
    let mut app = App::new(ctx, Box::new(screen));
    app.ctx.size = (w, h);
    app.wait_jobs();
    app
}

pub fn key(app: &mut App, code: KeyCode) -> Outcome {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn typ(app: &mut App, s: &str) {
    for c in s.chars() {
        key(app, KeyCode::Char(c));
    }
}

pub fn render(app: &mut App, w: u16, h: u16) -> Vec<String> {
    app.ctx.size = (w, h);
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect()
}

/// 'n of m shown' from the count line.
fn count_line(screen: &[String]) -> (usize, usize) {
    let line = screen
        .iter()
        .find(|l| l.contains(" shown"))
        .unwrap_or_else(|| panic!("no count line:\n{}", screen.join("\n")));
    let words: Vec<&str> = line.split_whitespace().collect();
    let i = words.iter().position(|w| *w == "of").unwrap();
    (words[i - 1].parse().unwrap(), words[i + 1].parse().unwrap())
}

/// Finding rows drawn in the list (narrow layout: one line each).
fn finding_rows(screen: &[String]) -> Vec<String> {
    let markers = ["◆", "▲", "■", "●", "○", "▼", "?"];
    screen
        .iter()
        .filter(|l| {
            let t: String = l.chars().skip(4).take(1).collect();
            markers.contains(&t.as_str())
        })
        .cloned()
        .collect()
}

fn selected_row(screen: &[String]) -> String {
    screen
        .iter()
        .find(|l| l.chars().nth(1) == Some('›'))
        .cloned()
        .unwrap_or_default()
}

// DESIGN.md §8.8: the default hides resolved findings; search narrows the
// list and the count line agrees with the rows drawn.
#[test]
fn search_and_filters_narrow_the_list_and_the_count_agrees() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    let mut app = open_app(ctx, 80, 24);
    let s = render(&mut app, 80, 24);
    assert_eq!(count_line(&s), (8, 12), "{}", s.join("\n"));
    assert_eq!(finding_rows(&s).len(), 8);
    assert!(s.join("\n").contains("open (4 resolved hidden)"));

    key(&mut app, KeyCode::Char('/'));
    // Smart case: an uppercase letter makes the search case-sensitive, so
    // the slug sql-injection of every finding does not match.
    typ(&mut app, "SQL");
    key(&mut app, KeyCode::Enter);
    let s = render(&mut app, 80, 24);
    assert_eq!(count_line(&s), (1, 12));
    assert_eq!(finding_rows(&s).len(), 1);
    assert!(s.join("\n").contains("Search: \"SQL\""));

    // Filters panel: check result any shows the resolved duplicate too.
    key(&mut app, KeyCode::Char('f'));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Right);
    let s = render(&mut app, 80, 24);
    assert!(
        s.join("\n").contains("2 of 12 findings match."),
        "{}",
        s.join("\n")
    );
    key(&mut app, KeyCode::Esc);
    let s = render(&mut app, 80, 24);
    assert_eq!(count_line(&s), (2, 12));
    assert_eq!(finding_rows(&s).len(), 2);

    // Severity 'only Medium' among everything.
    key(&mut app, KeyCode::Esc); // clears the search
    key(&mut app, KeyCode::Char('f'));
    // any, 6 minimums, then only Critical, only High, only Medium.
    for _ in 0..9 {
        key(&mut app, KeyCode::Right);
    }
    key(&mut app, KeyCode::Esc);
    let s = render(&mut app, 80, 24);
    assert!(
        s.join("\n").contains("Severity: only Medium"),
        "{}",
        s.join("\n")
    );
    assert_eq!(count_line(&s), (4, 12));
    assert_eq!(finding_rows(&s).len(), 4);
}

/// The screen Home's next step opens for this answer, loaded.
fn opened_by(answer: crate::advice::Answer, ctx: &Ctx) -> App {
    use crate::app::guidance::{GitHints, Guidance};
    let g = Guidance {
        advice: crate::advice::Advice {
            next: None,
            reminders: Vec::new(),
        },
        files: Default::default(),
        at: std::time::SystemTime::now(),
        project: ctx.project.clone(),
        root: None,
        repo: None,
        git: GitHints::Off,
        stamp: Default::default(),
    };
    let crate::app::screen::Action::Push(screen) = crate::app::guidance::activate(answer, &g, ctx)
    else {
        panic!("{answer:?} opens no screen");
    };
    let mut app = App::new(ctx_clone(ctx), screen);
    app.ctx.size = (80, 24);
    app.wait_jobs();
    app
}

// Plan D: the closing line counts the findings the browser shows as open,
// and enter on it opens the browser on the open critical and high ones, or
// on all open findings.
#[test]
fn the_closing_line_counts_and_opens_the_open_findings() {
    use crate::advice::{Answer, OpenCounts, SCREEN_FINDINGS, SCREEN_FINDINGS_SERIOUS};
    let (fx, ctx) = fixture();
    twelve(&fx);
    let sum = workspace::summarize_files(ctx.workspace.as_ref().unwrap(), "web-store").unwrap();
    assert_eq!(
        crate::advice::open_counts(&sum),
        OpenCounts {
            critical_high: 3,
            medium: 3,
            high_bug: 1,
            bug: 1,
        }
    );
    let mut app = opened_by(Answer::Screen(SCREEN_FINDINGS_SERIOUS), &ctx);
    let s = render(&mut app, 80, 24);
    assert_eq!(count_line(&s), (3, 12), "{}", s.join("\n"));
    assert!(
        s.join("\n").contains("Severity: High and up"),
        "{}",
        s.join("\n")
    );
    assert!(
        s.join("\n").contains("Check result: open"),
        "{}",
        s.join("\n")
    );
    let mut app = opened_by(Answer::Screen(SCREEN_FINDINGS), &ctx);
    let s = render(&mut app, 80, 24);
    assert_eq!(count_line(&s), (8, 12), "{}", s.join("\n"));
}

// DESIGN.md §5: typing a search shows 'enter keep   esc clear   F1 help'; the filters panel shows
// no '? help', and ? does nothing while it is open.
#[test]
fn panel_offers_no_help_and_search_shows_filter_hints() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    let mut app = open_app(ctx, 80, 24);
    key(&mut app, KeyCode::Char('/'));
    let hints = render(&mut app, 80, 24)[23].clone();
    assert!(
        hints.contains("enter keep   esc clear   F1 help"),
        "{hints}"
    );
    assert!(!hints.contains("? help"), "{hints}");
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Char('f'));
    let hints = render(&mut app, 80, 24)[23].clone();
    assert!(!hints.contains("help"), "{hints}");
    // enter closes the panel, as its text says; the hint says so too (screen review #11).
    let wide_hints = render(&mut app, 120, 36)[35].clone();
    assert!(wide_hints.contains("enter close"), "{wide_hints}");
    key(&mut app, KeyCode::Char('?'));
    assert!(!app.help_open());
    assert!(
        render(&mut app, 80, 24)
            .join("\n")
            .contains("findings match.")
    );
}

// Brief: the filters panel sorts by path and filters by a typed path prefix.
#[test]
fn panel_sorts_by_path_and_filters_by_path_prefix() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    let mut app = open_app(ctx, 80, 24);
    key(&mut app, KeyCode::Char('f'));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Right); // check result: any
    for _ in 0..4 {
        key(&mut app, KeyCode::Down);
    }
    key(&mut app, KeyCode::Right); // sort: path
    key(&mut app, KeyCode::Esc);
    let s = render(&mut app, 80, 24);
    let rows = finding_rows(&s);
    assert!(
        rows[0].contains("Order search") && rows[1].contains("Refresh tokens"),
        "{}",
        s.join("\n")
    );
    assert!(s.join("\n").contains("Sort: path"));
    key(&mut app, KeyCode::Char('f'));
    for _ in 0..3 {
        key(&mut app, KeyCode::Down);
    }
    key(&mut app, KeyCode::Enter);
    assert!(app.titles().len() == 1);
    typ(&mut app, "src/mod03");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Esc);
    let s = render(&mut app, 80, 24);
    assert_eq!(count_line(&s), (1, 12), "{}", s.join("\n"));
    assert!(
        finding_rows(&s)[0].contains("Proxy forwards"),
        "{}",
        s.join("\n")
    );
    assert!(s.join("\n").contains("Path: src/mod03"));
}

// DESIGN.md §8.8: x removes every filter, says so, and shows all findings.
#[test]
fn x_removes_every_filter_and_restores_the_list() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    let mut app = open_app(ctx, 80, 24);
    key(&mut app, KeyCode::Char('/'));
    typ(&mut app, "zzz");
    key(&mut app, KeyCode::Enter);
    let s = render(&mut app, 80, 24);
    assert_eq!(count_line(&s), (0, 12));
    let all = s.join("\n");
    assert!(all.contains("No findings match these filters."), "{all}");
    assert!(
        all.contains("12 findings are hidden by them. x removes every filter."),
        "{all}"
    );
    key(&mut app, KeyCode::Char('x'));
    assert_eq!(
        app.note().unwrap().text,
        "Filters removed: all 12 findings shown."
    );
    let s = render(&mut app, 80, 24);
    assert_eq!(count_line(&s), (12, 12));
    assert_eq!(finding_rows(&s).len(), 12);
}

// enter never opens a finding the filter hides.
#[test]
fn enter_never_opens_a_hidden_finding() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    let mut app = open_app(ctx, 80, 24);
    key(&mut app, KeyCode::Char('/'));
    typ(&mut app, "nothing matches this");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Findings"]);
    key(&mut app, KeyCode::Esc);
    // The cursor was on the first row; filter to another finding.
    key(&mut app, KeyCode::Char('/'));
    typ(&mut app, "Date parser");
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Findings", "Finding"]);
    let s = render(&mut app, 80, 24).join("\n");
    assert!(s.contains("Date parser ignores time zone suffix"), "{s}");
    assert!(!s.contains("Order search builds SQL"), "{s}");
}

// DESIGN.md §6 Clean text: escape sequences and bidi overrides in a title
// never reach the screen.
#[test]
fn title_with_escapes_and_bidi_override_is_drawn_clean() {
    let (fx, ctx) = fixture();
    let evil = "Evil\u{1b}]52;c;ZXZpbA==\u{7}title \u{202e}desrever\u{1b}[2J end";
    let evil_path = "src/\u{202e}st\u{1b}[31mx.ts";
    put(
        &fx,
        evil_path,
        "analyzed",
        vec![finding(evil, "HIGH", None)],
        json!({}),
    );
    // The texts the screen measures and draws are cleaned when loaded
    // (ratatui also drops zero-width characters, so the screen alone
    // cannot show a bidi override slipping through).
    let d = super::data::load(ctx.workspace.as_ref().unwrap(), "web-store", false).unwrap();
    for text in [&d.items[0].title, &d.items[0].path] {
        assert!(
            !text.contains('\u{202e}') && !text.contains('\u{1b}'),
            "{text:?}"
        );
    }
    for (w, h) in [(120, 36), (80, 24)] {
        let mut app = open_app(ctx_clone(&ctx), w, h);
        if w < 120 {
            key(&mut app, KeyCode::Enter);
        }
        let s = render(&mut app, w, h).join("\n");
        assert!(
            !s.contains('\u{1b}') && !s.contains('\u{202e}') && !s.contains('\u{7}'),
            "{s:?}"
        );
        assert!(s.contains("Evil\u{fffd}title desrever\u{fffd} end"), "{s}");
    }
}

fn ctx_clone(c: &Ctx) -> Ctx {
    let mut n = Ctx::for_tests();
    n.workspace = c.workspace.clone();
    n.project = c.project.clone();
    n.start_dir = c.start_dir.clone();
    n.theme = c.theme;
    n
}

// DESIGN.md §8.11: a record that cannot be read is a warning; the rest
// loads, and e lists the record with its error.
#[test]
fn truncated_record_warns_and_the_rest_loads() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    let bad = fx.files.join("src/broken.ts.json");
    std::fs::write(
        &bad,
        r#"{"filePath": "src/broken.ts", "findings": [{"title": "cut"#,
    )
    .unwrap();
    let mut app = open_app(ctx, 120, 36);
    let s = render(&mut app, 120, 36).join("\n");
    assert!(
        s.contains("1 record could not be read. Findings may be missing. e lists"),
        "{s}"
    );
    assert!(s.contains("8 of 12 shown"), "{s}");
    key(&mut app, KeyCode::Char('e'));
    let s = render(&mut app, 120, 36).join("\n");
    assert!(s.contains("Records that could not be read"), "{s}");
    assert!(s.contains("src/broken.ts.json"), "{s}");
    // The list shows the error of each record under its path (screen review #9).
    let rows = render(&mut app, 120, 36);
    let at = rows
        .iter()
        .position(|r| r.contains("src/broken.ts.json"))
        .unwrap();
    assert!(rows[at + 1].contains("invalid JSON"), "{}", rows.join("\n"));
    key(&mut app, KeyCode::Enter);
    let s = render(&mut app, 120, 36).join("\n");
    assert!(s.contains("invalid JSON"), "{s}");
}

// The warning's counts agree with the e list. A FIFO and a truncated
// record give no finding at all, so both count as 'could not be read'; a record with a skipped
// finding is counted apart, and the sentence names both counts (validation 2 defect 6).
#[test]
fn problem_counts_agree_with_the_files_in_error_list() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    std::fs::write(
        fx.files.join("src/broken.ts.json"),
        r#"{"filePath": "src/bro"#,
    )
    .unwrap();
    let fifo = std::ffi::CString::new(
        fx.files
            .join("src/pipe.ts.json")
            .into_os_string()
            .into_encoded_bytes(),
    )
    .unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    std::fs::write(
        fx.files.join("src/half.ts.json"),
        json!({"filePath": "src/half.ts", "findings": [{"description": "no title or severity"}]})
            .to_string(),
    )
    .unwrap();
    let mut app = open_app(ctx, 160, 40);
    let s = render(&mut app, 160, 40).join("\n");
    assert!(
        s.contains("2 records could not be read and 1 was read with problems."),
        "{s}"
    );
    key(&mut app, KeyCode::Char('e'));
    let rows = render(&mut app, 160, 40);
    let s = rows.join("\n");
    let unreadable = s.find("Records that could not be read").expect(&s);
    let problems = s.find("Records read with problems").expect(&s);
    let under = |a: usize, b: usize, p: &str| s[a..b].contains(p);
    assert!(under(unreadable, problems, "src/broken.ts.json"), "{s}");
    assert!(under(unreadable, problems, "src/pipe.ts.json"), "{s}");
    assert!(under(problems, s.len(), "src/half.ts.json"), "{s}");
}

// DESIGN.md §3: an unknown severity or verdict shows as its text with '?'.
#[test]
fn unknown_severity_and_verdict_show_with_question_mark() {
    let (fx, ctx) = fixture();
    put(
        &fx,
        "src/a.ts",
        "analyzed",
        vec![finding("Strange one", "SEVERE", Some("maybe-later"))],
        json!({}),
    );
    let mut app = open_app(ctx, 120, 36);
    let s = render(&mut app, 120, 36);
    let row = selected_row(&s);
    assert!(
        row.contains("? SEV…") && row.contains("? maybe-later"),
        "{row}"
    );
    let all = s.join("\n");
    assert!(all.contains("Severity   ? SEVERE"), "{all}");
    assert!(all.contains("Check      ? maybe-later"), "{all}");
}

// Owners are personal data: names only after o, e-mail addresses never.
#[test]
fn owners_stay_hidden_until_asked_and_emails_never_show() {
    let (fx, ctx) = fixture();
    let git = json!({"gitInfo": {
        "recentCommitters": [{"name": "Ada Example", "email": "ada@example.invalid", "date": "2026-01-01"}],
        "enrichedAt": "2026-01-01",
        "ownership": {"escalationTeams": [{"slug": "team-pay"}]}
    }});
    put(
        &fx,
        "src/a.ts",
        "analyzed",
        vec![finding("Owned finding", "HIGH", None)],
        git,
    );
    let mut app = open_app(ctx, 120, 36);
    let s = render(&mut app, 120, 36).join("\n");
    assert!(s.contains("team-pay"), "{s}");
    assert!(s.contains("1 person hidden, o shows"), "{s}");
    assert!(!s.contains("Ada"), "{s}");
    key(&mut app, KeyCode::Char('o'));
    let s = render(&mut app, 120, 36).join("\n");
    assert!(s.contains("Ada Example (last"), "{s}");
    assert!(!s.contains("ada@example.invalid"), "{s}");
    // Narrow: the detail screen hides them again until o.
    let mut app = open_app(ctx_clone(&app.ctx), 80, 24);
    key(&mut app, KeyCode::Enter);
    let s = render(&mut app, 80, 24).join("\n");
    assert!(!s.contains("Ada"), "{s}");
    key(&mut app, KeyCode::Char('o'));
    let s = render(&mut app, 80, 24).join("\n");
    assert!(s.contains("Ada Example"), "{s}");
}

// DESIGN.md §4 narrow band: enter opens the detail as a screen; esc comes
// back to the same row.
#[test]
fn narrow_detail_is_a_screen_and_esc_returns_to_the_same_row() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    let mut app = open_app(ctx, 80, 24);
    for _ in 0..3 {
        key(&mut app, KeyCode::Down);
    }
    let before = selected_row(&render(&mut app, 80, 24));
    assert!(before.contains("Proxy forwards"), "{before}");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Findings", "Finding"]);
    let s = render(&mut app, 80, 24);
    assert!(
        s[s.len() - 2].contains("Finding 4 of 8"),
        "{}",
        s.join("\n")
    );
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.titles(), vec!["Findings"]);
    assert_eq!(selected_row(&render(&mut app, 80, 24)), before);
}

// DESIGN.md §8.8: a project without records shows only the 'none yet' text.
#[test]
fn project_without_findings_shows_none_yet() {
    let (_fx, ctx) = fixture();
    let mut app = open_app(ctx, 80, 24);
    let s = render(&mut app, 80, 24);
    let all = s.join("\n");
    assert!(all.contains("No findings in web-store yet."), "{all}");
    assert!(!all.contains(" shown"), "{all}");
    assert_eq!(s[23].trim_end(), " ? help   esc back   q quit");
}

// DESIGN.md §8.8 'e': files in error are listed and enter shows one whole.
#[test]
fn files_in_error_list_and_detail() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    let long = "src/api/search/facets/build-elastic-query-from-filters-and-more-words.ts";
    put(&fx, long, "error", vec![], json!({}));
    let mut app = open_app(ctx, 80, 24);
    key(&mut app, KeyCode::Char('e'));
    assert_eq!(app.titles(), vec!["Findings", "Files in error"]);
    let s = render(&mut app, 80, 24).join("\n");
    assert!(
        s.contains("deepsec-tui  Files in error") && s.contains("1 file"),
        "{s}"
    );
    key(&mut app, KeyCode::Enter);
    let s = render(&mut app, 80, 24).join("\n");
    assert!(s.contains("Error in"), "{s}");
    let flat: String = s
        .split('\n')
        .map(|l| l.trim_matches(|c| c == '┃' || c == ' '))
        .collect();
    assert!(flat.contains(long), "{s}");
    assert!(s.contains("File 1 of 1."), "{s}");
}

fn long_fixture(fx: &Fx) {
    let long_title = "An extraordinarily long finding title that will never fit into the title column of any of the supported layouts at all";
    let long_path = "apps/web/components/forms/checkout/address/validation/postal/validate-postal-code-with-a-long-name.tsx";
    for i in 0..30 {
        put(
            fx,
            &format!("{long_path}{i}"),
            "analyzed",
            vec![finding(
                &format!("{i:02} {long_title}"),
                "MEDIUM",
                Some("uncertain"),
            )],
            json!({}),
        );
    }
}

// DESIGN.md §4 clip rule: at every design size a title or path that does
// not fit is cut with the ellipsis, and nothing is drawn on a border.
#[test]
fn nothing_is_cut_without_the_ellipsis_at_design_sizes() {
    let (fx, ctx) = fixture();
    long_fixture(&fx);
    for (w, h) in [(120u16, 36u16), (100, 30), (80, 24)] {
        let mut app = open_app(ctx_clone(&ctx), w, h);
        let s = render(&mut app, w, h);
        let list_w = if w >= 120 { 70 } else { w as usize };
        let rows: Vec<&String> = s
            .iter()
            .filter(|l| {
                l.chars()
                    .take(list_w)
                    .collect::<String>()
                    .contains("An extraordinarily")
            })
            .collect();
        assert!(!rows.is_empty(), "{}", s.join("\n"));
        for row in &rows {
            let cells: Vec<char> = row.chars().collect();
            // The list's right border is intact.
            assert!("┃│".contains(cells[list_w - 1]), "border at {w}: {row}");
            let inside: String = cells[..list_w - 1].iter().collect();
            let title_end = inside.trim_end();
            assert!(
                title_end.ends_with('…'),
                "cut without ellipsis at {w}x{h}: {row}"
            );
        }
        if w >= 120 {
            let paths: Vec<&String> = s.iter().filter(|l| l.contains("validate-postal")).collect();
            for row in paths
                .iter()
                .filter(|r| r.starts_with("┃") || r.starts_with("│"))
            {
                let inside: String = row.chars().take(69).collect();
                assert!(inside.contains('…'), "path cut without ellipsis: {row}");
            }
            // The detail pane wraps the whole title and path.
            let detail: Vec<String> = s
                .iter()
                .map(|l| {
                    l.chars()
                        .skip(72)
                        .take(46)
                        .collect::<String>()
                        .trim()
                        .to_string()
                })
                .collect();
            let words = detail.join(" ");
            assert!(
                words.contains("of any of the supported layouts at all"),
                "{words}"
            );
            // A path segment longer than the line breaks inside; joined
            // without separators the whole path is there.
            assert!(detail.concat().contains("apps/web/components/forms/checkout/address/validation/postal/validate-postal-code-with-a-long-name.tsx0"), "{words}");
        }
        // The context line (1 to 3 rows, DESIGN.md §4) holds the full path
        // of the selected finding, or ends its third row with the ellipsis.
        let bottom = s
            .iter()
            .rposition(|r| r.starts_with('┗') || r.starts_with('└'))
            .unwrap();
        let ctx_line: String = s[bottom + 1..h as usize - 1]
            .iter()
            .map(|r| r.trim())
            .collect();
        assert!(
            ctx_line.contains("apps/web")
                && (ctx_line.contains("long-name.tsx0") || ctx_line.contains('…')),
            "{ctx_line}"
        );
    }
}

/// Every file under a folder with its content, to prove nothing changed.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(snapshot(&p));
        } else {
            out.push((p.clone(), std::fs::read(&p).unwrap()));
        }
    }
    out.sort();
    out
}

// Read-only: browsing, filtering and opening details write nothing.
#[test]
fn browsing_never_writes_to_the_workspace() {
    let (fx, ctx) = fixture();
    twelve(&fx);
    put(&fx, "src/err.ts", "error", vec![], json!({}));
    let before = snapshot(&fx.repo);
    let mut app = open_app(ctx, 120, 36);
    for k in [
        KeyCode::Char('f'),
        KeyCode::Right,
        KeyCode::Esc,
        KeyCode::Char('x'),
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Char('e'),
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Esc,
    ] {
        key(&mut app, k);
        render(&mut app, 120, 36);
    }
    assert_eq!(snapshot(&fx.repo), before);
}

// Measurement, not a check: time from opening the screen to the first full
// list for 5000 records. Run with --ignored --nocapture.
#[test]
#[ignore = "measurement, not a check: prints the time to open 5000 large records"]
fn measure_open_5000_records() {
    let (fx, ctx) = fixture();
    let filler = "x".repeat(40_000);
    for i in 0..5000 {
        let mut f = finding(
            &format!("Finding number {i}"),
            ["CRITICAL", "HIGH", "MEDIUM", "LOW"][i % 4],
            None,
        );
        f["description"] = json!(filler);
        put(
            &fx,
            &format!("src/d{}/f{i}.ts", i % 50),
            "analyzed",
            vec![f],
            json!({}),
        );
    }
    let t0 = std::time::Instant::now();
    let ws = ctx.workspace.clone().unwrap();
    let n = workspace::load_findings(&ws, "web-store")
        .unwrap()
        .findings
        .len();
    println!("reader alone ({n} findings): {:?}", t0.elapsed());
    let start = std::time::Instant::now();
    let mut app = open_app(ctx, 120, 36);
    let loaded = start.elapsed();
    let s = render(&mut app, 120, 36);
    let took = start.elapsed();
    println!("loaded and filtered: {loaded:?}");
    assert!(
        s.join("\n").contains("5000 of 5000 shown"),
        "{}",
        s.join("\n")
    );
    println!("open to first full list, 5000 records of ~44 KB: {took:?}");
}
