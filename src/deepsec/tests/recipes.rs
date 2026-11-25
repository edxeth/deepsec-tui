//! Recipes (src/deepsec/recipes.rs): every recipe builds settings that the
//! command table accepts, emits only flags deepsec 2.3.16 knows, carries the
//! owner's careful values when it costs money, and keeps its id.

use std::collections::BTreeSet;

use super::super::*;
use super::coverage::{all_help, deepsec_on_path, parse_help};

/// A context with every input set, as the app would fill it.
fn full_context() -> RecipeContext {
    RecipeContext {
        file_list: Some("/home/u/.cache/deepsec-tui/lists/check-1.txt".into()),
        wave: Some(3),
        export_folder: Some("/repo/.deepsec/data/app/reports/findings-md".into()),
        project: Some("app".into()),
        comment_file: Some("/home/u/.cache/deepsec-tui/pr-comment.md".into()),
        code_folder: Some("/repo".into()),
    }
}

/// The values a recipe launch carries: the preset-style values plus the
/// context values set on the draft afterwards.
fn launched_values(s: &RecipeSettings) -> Values {
    let mut v = s.settings.values.clone();
    v.extend(s.context_values.clone());
    v
}

fn recipe_argv(r: &Recipe, ctx: &RecipeContext) -> Vec<String> {
    let s = settings_for(r, ctx).unwrap_or_else(|e| panic!("{}: {e}", r.id));
    let model = r.needs_model().then_some("zai/glm-5.2");
    argv(r.command, model, None, &launched_values(&s))
        .unwrap_or_else(|e| panic!("{}: argv refused: {e:?}", r.id))
        .into_iter()
        .map(|a| a.into_string().unwrap())
        .collect()
}

// Requirement: every recipe's values pass deepsec::validate (and the launch
// check) for its command, with a synthetic file list where one is needed,
// and also without the optional inputs.
#[test]
fn every_recipe_validates_for_its_command() {
    let minimal = RecipeContext {
        comment_file: None,
        code_folder: None,
        ..full_context()
    };
    for r in recipes() {
        for ctx in [full_context(), minimal.clone()] {
            let s = settings_for(r, &ctx).unwrap_or_else(|e| panic!("{}: {e}", r.id));
            assert_eq!(s.settings.command, r.command.name(), "{}", r.id);
            let v = launched_values(&s);
            if let Err(e) = validate(r.command, &v) {
                panic!("{}: {e:?}", r.id);
            }
            recipe_argv(r, &ctx);
        }
    }
}

// Requirement: the table check that runs always. Every field a recipe sets
// or fills is a field of its command; a file list goes to files-from and
// comes with the file-list input.
#[test]
fn recipe_fields_exist_in_the_command_table() {
    for r in recipes() {
        let spec = r.command.spec();
        let ids = r
            .values
            .iter()
            .map(|(k, _)| *k)
            .chain(r.inputs.iter().map(|i| i.field()));
        for id in ids {
            assert!(
                spec.field(id).is_some(),
                "{}: {id} is not a field of {}",
                r.id,
                spec.name
            );
        }
        let has_list_input = r.inputs.contains(&Input::FileList);
        match r.file_list {
            Some(l) => {
                assert_eq!(l.field, "files-from", "{}", r.id);
                assert!(has_list_input, "{}: file list without its input", r.id);
            }
            None => assert!(!has_list_input, "{}: list input without a file set", r.id),
        }
    }
}

// Requirement: every flag a recipe emits exists in deepsec <command> --help.
#[test]
fn recipe_flags_exist_in_help() {
    if !deepsec_on_path() {
        eprintln!("SKIP recipe_flags_exist_in_help: `deepsec` is not on PATH");
        return;
    }
    let help: Vec<(CommandId, BTreeSet<String>)> = all_help()
        .into_iter()
        .map(|(c, h)| (c, parse_help(&h).0))
        .collect();
    let mut problems = Vec::new();
    for r in recipes() {
        let flags = &help.iter().find(|(c, _)| *c == r.command).unwrap().1;
        for a in recipe_argv(r, &full_context()) {
            if a.starts_with("--") && a != "--" && !flags.contains(&a) {
                problems.push(format!(
                    "{}: {a} is not in deepsec {} --help",
                    r.id,
                    r.command.name()
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

// Owner decision 2026-11-25: paid recipes carry careful values. Written
// here independently of the table: which recipes cost money, and which
// bound each must carry (none for the direct-mode checks: deepsec ignores
// a file limit there, the exact file list is the bound).
#[test]
fn paid_recipes_carry_careful_values() {
    let paid: &[(&str, &[(&str, &str)])] = &[
        ("first-audit", &[("through", "coverage")]),
        ("continue-setup", &[("through", "coverage")]),
        ("process-waiting", &[("limit", "50")]),
        ("process-errors", &[]),
        ("rerun-process", &[("limit", "50")]),
        ("rerun-revalidate", &[("min-severity", "HIGH")]),
        ("rerun-triage", &[("limit", "50")]),
        ("check-uncommitted", &[]),
        ("check-staged", &[]),
        ("check-unpushed", &[]),
        ("check-branch", &[]),
        ("new-pass", &[("limit", "50")]),
        ("recheck-serious", &[("min-severity", "HIGH")]),
        ("recheck-after-fix", &[("min-severity", "HIGH")]),
    ];
    let mut paid_ids: BTreeSet<&str> = paid.iter().map(|(id, _)| *id).collect();
    let costing: BTreeSet<&str> = recipes()
        .iter()
        .filter(|r| r.costs_money())
        .map(|r| r.id)
        .collect();
    // rerun-direct is paid but has no settings of its own: the app opens
    // the change check that matches the stopped run instead (its list is
    // the bound), so it is checked outside the loop below.
    paid_ids.insert("rerun-direct");
    assert_eq!(costing, paid_ids, "paid recipes differ from the list");
    for (id, bounds) in paid {
        let r = recipe(id).unwrap();
        let s = settings_for(r, &full_context()).unwrap();
        for (k, v) in *bounds {
            assert_eq!(
                s.settings.values.get(*k).map(String::as_str),
                Some(*v),
                "{id} must carry {k} = {v}"
            );
        }
        // A direct-mode check carries its exact list instead.
        if bounds.is_empty() {
            assert!(r.file_list.is_some(), "{id} has no bound at all");
        }
    }
    let direct = recipe("rerun-direct").unwrap();
    assert!(direct.values.is_empty() && direct.file_list.is_none() && !direct.listed);
}

// Requirement: ids are unique and stable (a removed or renamed id breaks
// this list on purpose); names fit 40 cells; names and lines name no flag.
#[test]
fn ids_are_stable_and_names_are_short_plain_words() {
    let ids: Vec<&str> = recipes().iter().map(|r| r.id).collect();
    assert_eq!(
        ids,
        [
            "first-audit",
            "continue-setup",
            "process-waiting",
            "process-errors",
            "check-uncommitted",
            "check-staged",
            "check-unpushed",
            "check-branch",
            "new-pass",
            "recheck-serious",
            "recheck-after-fix",
            "write-report",
            "export-markdown",
            "rerun-process",
            "rerun-direct",
            "rerun-revalidate",
            "rerun-triage",
        ]
    );
    let unique: BTreeSet<&str> = ids.iter().copied().collect();
    assert_eq!(unique.len(), ids.len(), "duplicate recipe id");
    for r in recipes() {
        assert_eq!(recipe(r.id), Some(r));
        // ASCII printable: one cell per character.
        assert!(
            r.name.bytes().all(|b| (0x20..0x7f).contains(&b)) && r.name.len() <= 40,
            "{}: name must be at most 40 plain cells: {:?}",
            r.id,
            r.name
        );
        for text in [r.name, r.when] {
            assert!(!text.contains("--"), "{}: names a flag: {text}", r.id);
            assert!(!text.is_empty() && !text.contains('\n'), "{}", r.id);
        }
    }
    assert_eq!(recipe("no-such-recipe"), None);
}

// Requirement: a required input that the app did not supply is an error,
// never a silent default; an optional one (the pull-request comment) stays
// off when absent.
#[test]
fn missing_inputs() {
    let r = recipe("check-branch").unwrap();
    let no_list = RecipeContext {
        file_list: None,
        ..full_context()
    };
    assert_eq!(
        settings_for(r, &no_list),
        Err(RecipeError::Missing {
            recipe: "check-branch",
            input: Input::FileList
        })
    );
    let no_comment = RecipeContext {
        comment_file: None,
        ..full_context()
    };
    let s = settings_for(r, &no_comment).unwrap();
    assert!(!s.settings.values.contains_key("comment-out"));
    let with = settings_for(r, &full_context()).unwrap();
    assert_eq!(
        with.settings.values.get("comment-out").map(String::as_str),
        Some("/home/u/.cache/deepsec-tui/pr-comment.md")
    );
    let wave0 = RecipeContext {
        wave: Some(0),
        ..full_context()
    };
    assert!(matches!(
        settings_for(recipe("new-pass").unwrap(), &wave0),
        Err(RecipeError::Invalid { .. })
    ));
}

// Requirement: a recipe's preset-style values hold no NOT_SAVED field (the
// preset path would drop it). The legitimate sources of one, the project,
// travel in context_values: export (its empty field means every project)
// and every file-list recipe (direct mode without a project id takes
// another project, cli.mjs 74085-74099).
#[test]
fn only_export_and_file_lists_set_the_project() {
    for r in recipes() {
        let s = settings_for(r, &full_context()).unwrap();
        for k in s.settings.values.keys() {
            assert!(not_saved(k).is_none(), "{}: {k} is not saved", r.id);
        }
        let ctx_keys: Vec<&str> = s.context_values.keys().map(String::as_str).collect();
        if r.id == "export-markdown" || r.file_list.is_some() {
            assert_eq!(ctx_keys, ["project-id"]);
            assert_eq!(s.context_values["project-id"], "app");
        } else {
            assert!(ctx_keys.is_empty(), "{}: {ctx_keys:?}", r.id);
        }
    }
}
