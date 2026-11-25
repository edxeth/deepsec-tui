//! The folder the list is written against, the last check at
//! the write, the comment path, the folder modes and the sweep.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::set::fresh_set;
use super::write::write_list;
use super::*;
use crate::app::recipe_tests::{check_draft, fixture};
use crate::deepsec::list_file_name;
use crate::deepsec::recipe_ids;

fn change(repo: &Path) {
    std::fs::write(repo.join("a.js"), "a2\n").unwrap();
    std::fs::write(repo.join("c.js"), "c\n").unwrap();
}

// The list is written against the folder deepsec reads it from: a
// declared project gets --root too (deepsec would otherwise take the
// config's root, which can differ from project.json's rootPath).
#[test]
fn a_declared_project_gets_the_list_root_as_root() {
    if crate::gitfacts::testgit::git_or_skip("a_declared_project_gets_the_list_root_as_root")
        .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js"],
    );
    let d = with_recipe_list(&d, &ctx);
    assert_eq!(d.values.get("root"), Some(&fx.repo.display().to_string()));
    assert_eq!(list_root(&d, &ctx).unwrap(), fx.repo);
}

// A project whose config declares another root than project.json's
// rootPath: the list is written against the declared root, the folder
// deepsec reads a declared project in (cli.mjs 74063-74081), and that
// folder is passed as --root.
#[test]
fn the_draft_root_is_the_folder_deepsec_reads() {
    if !crate::gitfacts::testgit::any_git_or_skip("the_draft_root_is_the_folder_deepsec_reads") {
        return;
    }
    let (fx, mut ctx) = fixture();
    let other = fx.root.join("elsewhere");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        fx.repo.join(".deepsec/data/web-store/project.json"),
        format!(
            r#"{{"projectId":"web-store","rootPath":"{}"}}"#,
            other.display()
        ),
    )
    .unwrap();
    ctx.projects = crate::workspace::list_projects(ctx.workspace.as_ref().unwrap())
        .unwrap()
        .projects;
    let d = check_draft(recipe_ids::CHECK_UNCOMMITTED, FileSet::Uncommitted, &[]);
    assert_eq!(list_root(&d, &ctx).unwrap(), fx.repo);
    let d = with_recipe_list(&d, &ctx);
    assert_eq!(d.values.get("root"), Some(&fx.repo.display().to_string()));
    // The draft's own root comes first.
    let mut own = d.clone();
    own.values
        .insert("root".into(), other.display().to_string());
    assert_eq!(list_root(&own, &ctx).unwrap(), other);
}

/// Makes name a symbolic link to a file outside the code folder.
fn make_link(fx: &crate::app::recipe_tests::Fx, name: &str) {
    let outside = fx.root.join("secret.txt");
    std::fs::write(&outside, "s\n").unwrap();
    let p = fx.repo.join(name);
    let _ = std::fs::remove_file(&p);
    std::os::unix::fs::symlink(&outside, p).unwrap();
}

// The whole path: a symbolic link in the working folder is left out by
// the guidance with its reason (the user never sees it in the list to
// read), and the list file never holds it.
#[test]
fn a_link_in_the_working_folder_never_reaches_the_list() {
    if crate::gitfacts::testgit::git_or_skip("a_link_in_the_working_folder_never_reaches_the_list")
        .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    make_link(&fx, "link.js");
    let mut d = check_draft(recipe_ids::CHECK_UNCOMMITTED, FileSet::Uncommitted, &[]);
    let root = list_root(&d, &ctx).unwrap();
    let set = fresh_set(&d, &ctx, &root, FileSet::Uncommitted).unwrap();
    let names: Vec<&[u8]> = set
        .to_check
        .iter()
        .map(|p| p.as_os_str().as_bytes())
        .collect();
    assert_eq!(names, vec![&b"a.js"[..], b"c.js"]);
    assert!(
        set.left_out
            .iter()
            .any(|(p, why)| p == Path::new("link.js") && why.contains("link")),
        "{:?}",
        set.left_out
    );
    d.recipe_files = Some(crate::app::draft::RecipeFiles::of(&set));
    let (plan, _) = crate::app::launch::prepare(&checked_now(&d, &ctx), &ctx).unwrap();
    let list = plan.list.as_ref().unwrap();
    assert_eq!(std::fs::read(&list.path).unwrap(), b"a.js\nc.js\n");
    assert_eq!(list.left_out, 0);
}

// The last check at the write: a file the review showed and the fresh
// listing still had (the Review's background check) that became a
// symbolic link before the write is left out of the list and counted;
// the app says so.
#[test]
fn a_file_that_became_a_link_before_the_write_is_left_out_and_counted() {
    if crate::gitfacts::testgit::git_or_skip(
        "a_file_that_became_a_link_before_the_write_is_left_out_and_counted",
    )
    .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    std::fs::write(fx.repo.join("link.js"), "l\n").unwrap();
    let d = with_recipe_list(
        &check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js", b"link.js"],
        ),
        &ctx,
    );
    // The fresh listing, made while link.js was a plain file.
    let d = checked_now(&d, &ctx);
    make_link(&fx, "link.js");
    let (plan, _) = crate::app::launch::prepare(&d, &ctx).unwrap();
    let list = plan.list.as_ref().unwrap();
    assert_eq!(std::fs::read(&list.path).unwrap(), b"a.js\nc.js\n");
    assert_eq!(list.left_out, 1);
    drop(plan);
    let (names, out) = eligible(
        &fx.repo,
        &[
            b"../secret.txt".to_vec(),
            b"/etc/hostname".to_vec(),
            b".git".to_vec(),
            b"a.js".to_vec(),
        ],
    );
    assert_eq!((names, out), (vec![b"a.js".to_vec()], 3));

    let mut app = crate::app::App::new(ctx, Box::new(crate::app::screens::home::HomeScreen::new()));
    app.wait_jobs();
    std::fs::remove_file(fx.repo.join("link.js")).unwrap();
    std::fs::write(fx.repo.join("link.js"), "l\n").unwrap();
    let d = checked_now(&d, &app.ctx);
    make_link(&fx, "link.js");
    app.launch(d);
    let note = app.note().map(|n| n.text.clone()).unwrap_or_default();
    assert!(
        note.contains("Left out of the list: 1 file (0 as the review showed, 1 no longer"),
        "{note}"
    );
}

// A file that grew past the size limit after the listing
// (here after the Review's background check) is left out at the write
// and counted, judged on the open file; with nothing else left the
// launch is refused.
#[test]
fn a_file_that_grew_past_the_limit_before_the_write_is_left_out() {
    if crate::gitfacts::testgit::git_or_skip(
        "a_file_that_grew_past_the_limit_before_the_write_is_left_out",
    )
    .is_none()
    {
        return;
    }
    let grow = |p: &Path| {
        std::fs::OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_len(crate::workspace::DEFAULT_MAX_FILE_BYTES + 1)
            .unwrap();
    };
    let (fx, ctx) = fixture();
    change(&fx.repo);
    let d = with_recipe_list(
        &check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        ),
        &ctx,
    );
    let d = checked_now(&d, &ctx);
    grow(&fx.repo.join("a.js"));
    let (plan, _) = crate::app::launch::prepare(&d, &ctx).unwrap();
    let list = plan.list.as_ref().unwrap();
    assert_eq!(std::fs::read(&list.path).unwrap(), b"c.js\n");
    assert_eq!(list.left_out, 1);
    drop(plan);

    let d = with_recipe_list(
        &check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        ),
        &ctx,
    );
    std::fs::write(fx.repo.join("a.js"), "a3\n").unwrap();
    let d = checked_now(&d, &ctx);
    grow(&fx.repo.join("a.js"));
    grow(&fx.repo.join("c.js"));
    let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
    assert!(e.to_string().contains("larger than"), "{e}");
}

// A failed untracked probe does not drop the staged set
// that was read; the set that needs it (uncommitted) is refused with
// the probe's own reason at the launch.
#[test]
fn a_failed_untracked_probe_keeps_the_staged_set() {
    if crate::gitfacts::testgit::git_or_skip("a_failed_untracked_probe_keeps_the_staged_set")
        .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    crate::gitfacts::tests::fail_untracked(true);
    std::fs::write(fx.repo.join("s.js"), "s\n").unwrap();
    let ok = std::process::Command::new("git")
        .args(["add", "s.js"])
        .current_dir(&fx.repo)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let d = check_draft(recipe_ids::CHECK_STAGED, FileSet::Staged, &[]);
    let root = list_root(&d, &ctx).unwrap();
    let staged = fresh_set(&d, &ctx, &root, FileSet::Staged);
    let all = fresh_set(&d, &ctx, &root, FileSet::Uncommitted);
    crate::gitfacts::tests::fail_untracked(false);
    let staged = staged.unwrap();
    assert_eq!(staged.files, vec![PathBuf::from("s.js")]);
    let e = all.unwrap_err();
    assert!(e.contains("ls-files"), "{e}");
}

// A comment path the user chose, even inside the cache folder, is
// never removed; only the tool's own generated name is.
#[test]
fn a_comment_path_the_user_chose_is_left_alone() {
    if crate::gitfacts::testgit::git_or_skip("a_comment_path_the_user_chose_is_left_alone")
        .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    let cache = ctx.cache_dir().unwrap();
    std::fs::create_dir_all(&cache).unwrap();
    let mine = cache.join("my-notes.md");
    std::fs::write(&mine, "mine\n").unwrap();
    let mut d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    d.values
        .insert("comment-out".into(), mine.display().to_string());
    let (plan, _) = crate::app::launch::prepare(&checked_now(&d, &ctx), &ctx).unwrap();
    drop(plan);
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine\n");
}

// The cache folder must not be writable by others (the lists folder
// inside it could be swapped).
#[test]
fn a_cache_folder_others_can_write_is_refused() {
    if crate::gitfacts::testgit::git_or_skip("a_cache_folder_others_can_write_is_refused").is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    let cache = ctx.cache_dir().unwrap();
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o777)).unwrap();
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    let e = crate::app::launch::prepare(&checked_now(&d, &ctx), &ctx).unwrap_err();
    assert!(e.to_string().contains("written by other users"), "{e}");
}

// Requirement: a code folder replaced by a FIFO since the
// background check leaves every name out at once (no waiting).
#[test]
fn a_root_that_became_a_fifo_is_refused_without_waiting() {
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("code");
    let c = std::ffi::CString::new(root.as_os_str().as_bytes()).unwrap();
    // SAFETY: mkfifo reads the NUL-terminated path, which outlives the call.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(eligible(&root, &[b"a.js".to_vec(), b"b.js".to_vec()]));
    });
    let got = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("eligible waited on the FIFO");
    assert_eq!(got, (Vec::new(), 2));
}

// Requirement: a linked cache folder is resolved once; the
// name shown and passed, the file made and the file removed are that
// one resolved path, also when the link is retargeted later.
#[test]
fn a_linked_cache_folder_is_resolved_once_for_the_list() {
    if crate::gitfacts::testgit::git_or_skip("a_linked_cache_folder_is_resolved_once_for_the_list")
        .is_none()
    {
        return;
    }
    let (fx, mut ctx) = fixture();
    change(&fx.repo);
    let base = std::fs::canonicalize(&fx.root).unwrap();
    let (real1, real2) = (base.join("cache-1"), base.join("cache-2"));
    for r in [&real1, &real2] {
        std::fs::create_dir_all(r.join(LISTS)).unwrap();
        std::fs::set_permissions(r, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(r.join(LISTS), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let link = base.join("cache-link");
    std::os::unix::fs::symlink(&real1, &link).unwrap();
    ctx.cache_dir = Some(link.clone());
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    let d = checked_now(&d, &ctx);
    let shown = PathBuf::from(d.values.get("files-from").unwrap());
    assert_eq!(shown.parent(), Some(real1.join(LISTS).as_path()));
    let (plan, _) = crate::app::launch::prepare(&d, &ctx).unwrap();
    let list = plan.list.clone().unwrap();
    assert_eq!(list.path, shown);
    let passed = plan
        .argv
        .iter()
        .position(|a| a == "--files-from")
        .map(|i| PathBuf::from(&plan.argv[i + 1]));
    assert_eq!(passed, Some(shown.clone()));
    // Retargeted during the run: the removal touches only the file
    // made, not the same name in the new target.
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&real2, &link).unwrap();
    let decoy = real2.join(LISTS).join(shown.file_name().unwrap());
    std::fs::write(&decoy, "decoy\n").unwrap();
    drop(list);
    drop(plan);
    assert!(!shown.exists(), "the list made is removed");
    assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "decoy\n");
    // A launch of the Review's name after the link moved is refused.
    std::fs::remove_file(&decoy).unwrap();
    let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
    assert!(
        e.to_string().contains("files-from names another file"),
        "{e}"
    );
    // The sweep resolves the same way: it sees the new target's lists.
    assert_eq!(sweep_lists(&link), 0);
}

fn key(app: &mut crate::app::App, code: crossterm::event::KeyCode) {
    use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
    app.handle_key(KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    });
}

fn review_of_check(ctx: Ctx) -> crate::app::App {
    let d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    let mut app = crate::app::App::new(ctx, Box::new(crate::app::screens::home::HomeScreen::new()));
    app.wait_jobs();
    let r = crate::app::screens::review::ReviewScreen::new(d, &app.ctx);
    app.push(Box::new(r));
    app.wait_jobs();
    crate::app::recipe_tests::render(&mut app, 200, 50);
    app
}

// Run on the Review of a check lists the files in a
// background job: the key returns with the Review showing "checking
// the files" and nothing started; the launch follows the job.
#[test]
fn the_files_are_checked_off_the_interface_thread() {
    use crossterm::event::KeyCode;
    if crate::gitfacts::testgit::git_or_skip("the_files_are_checked_off_the_interface_thread")
        .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    let mut app = review_of_check(ctx);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.titles(), vec!["Home", "Review"]);
    let s = crate::app::recipe_tests::render(&mut app, 200, 50).join("\n");
    assert!(s.contains("checking the files"), "{s}");
    // A second press does not start a second launch.
    key(&mut app, KeyCode::Enter);
    app.wait_jobs();
    assert_eq!(app.titles(), vec!["Home", "Run"], "{:?}", app.note());
    app.wait_jobs();
    let log = std::fs::read_to_string(fx.root.join("bin/log")).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
}

// A result for a Review that was left is dropped: nothing
// starts and no list file is written.
#[test]
fn a_check_for_a_review_that_was_left_is_dropped() {
    use crossterm::event::KeyCode;
    if crate::gitfacts::testgit::git_or_skip("a_check_for_a_review_that_was_left_is_dropped")
        .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    let mut app = review_of_check(ctx);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Esc);
    app.wait_jobs();
    assert_eq!(app.titles(), vec!["Home"]);
    assert!(!fx.root.join("bin/log").exists());
    let lists = fx.root.join("cache").join(LISTS);
    let n = std::fs::read_dir(&lists).map_or(0, |d| d.count());
    assert_eq!(n, 0);
}

// The launch takes the check carried with its
// draft; with none, or one too old, it lists nothing on the interface
// thread and says to press Run again. A result that reaches the Review
// too old (the message waited longer than CHECK_FRESH) is asked for
// again in the background, and the fresh one launches.
#[test]
fn a_missing_or_stale_check_is_never_made_on_the_interface_thread() {
    if crate::gitfacts::testgit::git_or_skip(
        "a_missing_or_stale_check_is_never_made_on_the_interface_thread",
    )
    .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    let d = with_recipe_list(
        &check_draft(
            recipe_ids::CHECK_UNCOMMITTED,
            FileSet::Uncommitted,
            &[b"a.js", b"c.js"],
        ),
        &ctx,
    );
    let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
    assert!(e.to_string().contains("move to Run and press enter"), "{e}");
    let old = std::time::Instant::now()
        .checked_sub(CHECK_FRESH * 2)
        .unwrap();
    let mut stale = checked_now(&d, &ctx);
    stale.files_checked.as_mut().unwrap().at = old;
    let e = crate::app::launch::prepare(&stale, &ctx).unwrap_err();
    assert!(e.to_string().contains("too long ago"), "{e}");
    assert!(crate::app::launch::prepare(&checked_now(&d, &ctx), &ctx).is_ok());

    let path = PathBuf::from(d.values.get("files-from").unwrap());
    let mut app = crate::app::App::new(ctx, Box::new(crate::app::screens::home::HomeScreen::new()));
    app.wait_jobs();
    let r = crate::app::screens::review::ReviewScreen::new(d, &app.ctx);
    app.push(Box::new(r));
    app.wait_jobs();
    crate::app::recipe_tests::render(&mut app, 200, 50);
    use crossterm::event::KeyCode;
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    let jobs = app.running_jobs;
    let top = app.stack.last().unwrap().id;
    app.deliver(crate::app::Envelope::Msg(
        top,
        Box::new(FilesChecked {
            path,
            root: PathBuf::new(),
            at: old,
            set: Err("old".into()),
        }),
    ));
    assert_eq!(
        app.running_jobs,
        jobs + 1,
        "checked again in the background"
    );
    assert_eq!(app.titles(), vec!["Home", "Review"]);
    app.wait_jobs();
    assert_eq!(app.titles(), vec!["Home", "Run"], "{:?}", app.note());
    app.wait_jobs();
    let log = std::fs::read_to_string(fx.root.join("bin/log")).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
}

// Generated comment names never collide between projects
// (two ids that clean to the same text) or runs, and a file that
// exists at such a name is never removed: the launch is refused.
#[test]
fn generated_comment_names_are_unique_and_never_removed() {
    let cache = Path::new("/c");
    let (a, b) = (comment_path(cache, "a/b"), comment_path(cache, "a-b"));
    assert_ne!(a, b);
    assert_ne!(a, comment_path(cache, "a/b"));
    assert_eq!(a.parent(), Some(cache));
    if crate::gitfacts::testgit::git_or_skip("generated_comment_names_are_unique_and_never_removed")
        .is_none()
    {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    let mut d = check_draft(
        recipe_ids::CHECK_UNCOMMITTED,
        FileSet::Uncommitted,
        &[b"a.js", b"c.js"],
    );
    d.values.insert("comment-out".into(), String::new());
    let d = checked_now(&d, &ctx);
    let p = PathBuf::from(d.values.get("comment-out").unwrap());
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "someone's\n").unwrap();
    let e = crate::app::launch::prepare(&d, &ctx).unwrap_err();
    assert!(e.to_string().contains("already exists"), "{e}");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "someone's\n");
}

// The startup sweep checks the cache folder as
// the write does (absolute; resolved once, so a link to this user's
// own folder works for both; the folder this user's and not writable
// by others; the lists folder not a link), and touches nothing
// otherwise.
#[test]
fn the_sweep_and_the_write_check_the_cache_folder_alike() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let dead = {
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let id = c.id();
        c.wait().unwrap();
        id
    };
    let real = base.join("real-cache");
    let lists = real.join(LISTS);
    std::fs::create_dir_all(&lists).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    let left = |n: u128| {
        let p = lists.join(list_file_name("check-staged", dead, n, 0));
        std::fs::write(&p, "a.js\n").unwrap();
        p
    };
    // A link to this user's own folder: the write and the sweep work.
    let link = base.join("cache-link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mine = link
        .join(LISTS)
        .join(list_file_name("check-staged", std::process::id(), 9, 0));
    let guard = write_list(&link.join(LISTS), &mine, &[b"a.js".to_vec()]).unwrap();
    let p = left(1);
    assert_eq!(sweep_lists(&link), 1);
    assert!(!p.exists() && mine.exists());
    drop(guard);
    // Relative: nothing is touched.
    let p = left(2);
    assert_eq!(sweep_lists(Path::new("real-cache")), 0);
    // A cache folder others can write: nothing is touched.
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(sweep_lists(&link), 0);
    assert_eq!(sweep_lists(&real), 0);
    assert!(p.exists());
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    // A lists folder that is a link: nothing is touched.
    let other = base.join("other-lists");
    std::fs::rename(&lists, &other).unwrap();
    std::os::unix::fs::symlink(&other, &lists).unwrap();
    assert_eq!(sweep_lists(&real), 0);
    assert!(other.join(p.file_name().unwrap()).exists());
}

// A name is left out for its edges only when deepsec's
// `line.trim()` would change it: exactly the ECMAScript WhiteSpace and
// LineTerminator characters (the set node's trim removes, checked
// over every code point). U+0085, U+180E and U+200B stay; U+FEFF goes.
#[test]
fn edge_characters_follow_javascript_trim() {
    const JS_TRIM: [u32; 25] = [
        0x9, 0xa, 0xb, 0xc, 0xd, 0x20, 0xa0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004,
        0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000,
        0xfeff,
    ];
    for c in (0..=0x10ffffu32).filter_map(char::from_u32) {
        for name in [format!("{c}a.js"), format!("a.js{c}")] {
            let unfit = crate::deepsec::list_line_unfit(name.as_bytes());
            let trimmed = JS_TRIM.contains(&(c as u32));
            let expected = if c == '\n' {
                Some(crate::deepsec::Unfit::LineBreak)
            } else if trimmed {
                Some(crate::deepsec::Unfit::EdgeSpace)
            } else if c == '\\' {
                Some(crate::deepsec::Unfit::Backslash)
            } else {
                None
            };
            assert_eq!(unfit, expected, "U+{:04X} in {name:?}", c as u32);
        }
    }
    let (kept, out) = fit_names(["\u{85}a.js".as_bytes(), "a.js\u{feff}".as_bytes()]);
    assert_eq!((kept, out), (vec!["\u{85}a.js".as_bytes().to_vec()], 1));
}

// The sweep keeps the list of a live process whatever its name, and a
// list whose lock is held; it removes one whose writer is gone.
#[test]
fn the_sweep_keeps_live_and_locked_lists() {
    if crate::gitfacts::testgit::git_or_skip("the_sweep_keeps_live_and_locked_lists").is_none() {
        return;
    }
    let (fx, ctx) = fixture();
    change(&fx.repo);
    let cache = ctx.cache_dir().unwrap();
    let dir = cache.join(LISTS);
    std::fs::create_dir_all(&dir).unwrap();
    let mut live = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let other = dir.join(list_file_name("check-staged", live.id(), 1, 0));
    std::fs::write(&other, "a.js\n").unwrap();
    // A list of this process, held by its guard, under a dead pid name.
    let mut c = std::process::Command::new("true").spawn().unwrap();
    let dead = c.id();
    c.wait().unwrap();
    let held = dir.join(list_file_name("check-staged", dead, 2, 0));
    let guard = write_list(&dir, &held, &[b"a.js".to_vec()]).unwrap();
    let gone = dir.join(list_file_name("check-staged", dead, 3, 0));
    std::fs::write(&gone, "a.js\n").unwrap();
    assert_eq!(sweep_lists(&cache), 1);
    assert!(other.exists() && held.exists() && !gone.exists());
    live.kill().unwrap();
    live.wait().unwrap();
    drop(guard);
}
