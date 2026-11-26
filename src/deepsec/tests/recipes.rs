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

// Owner decisions of the guide plan (deepsec-tui-guide-plan-20261125, revision
// 2): paid recipes carry careful values: a file limit of 50 for process, HIGH
// and up for revalidate, a bound on the first audit, 50 files per change
// check. Expectations come from those decisions and `deepsec <command> --help`,
// per command, not from the recipe table: every paid recipe must meet the rule
// of its command, and a paid recipe whose command has no rule here fails.
#[test]
fn paid_recipes_carry_careful_values() {
    // `deepsec init --help`: "--through <phase>  Stop after install, login,
    // threat-model, coverage, or process"; every phase before process stops
    // before the AI reads files one by one.
    const BEFORE_PROCESS: [&str; 4] = ["install", "login", "threat-model", "coverage"];
    let mut checked = 0;
    for r in recipes().iter().filter(|r| r.costs_money()) {
        if r.id == "rerun-direct" {
            // No settings of its own: the app opens the change check that
            // matches the stopped run, which carries the bound below.
            assert!(r.values.is_empty() && r.file_list.is_none() && !r.listed);
            continue;
        }
        let v = settings_for(r, &full_context()).unwrap().settings.values;
        let get = |k: &str| v.get(k).map(String::as_str);
        match r.command {
            // A bound on the first audit; a stopped setup continues the
            // same bounded setup (inferred: plan B "Continue a setup that
            // stopped"). The bound is the phase: a spend cap alone never
            // stops a Pi model that reports no cost (guide, mistake 10).
            CommandId::Init | CommandId::Setup => assert!(
                get("through").is_some_and(|p| BEFORE_PROCESS.contains(&p)),
                "{}: setup without a phase bound: {v:?}",
                r.id
            ),
            // A change check (a file list, direct mode): deepsec ignores
            // --limit there (process2 call, cli.mjs 79318-79329), so the
            // bound is the list itself, at most 50 files per run.
            CommandId::Process if r.file_list.is_some() => {
                assert_eq!(get("limit"), None, "{}: a limit deepsec ignores", r.id);
                assert_eq!(FAILED_LIMIT, 50, "files per change check");
            }
            CommandId::Process => assert_eq!(get("limit"), Some("50"), "{}", r.id),
            // `deepsec revalidate --help`: --min-severity keeps that
            // severity and the ones above it.
            CommandId::Revalidate => {
                assert_eq!(get("min-severity"), Some("HIGH"), "{}", r.id)
            }
            // Inferred (the plan names no triage value): `deepsec triage
            // --help` offers "--limit <n> Max findings to triage"; a paid
            // run carries some limit.
            CommandId::Triage => assert!(
                get("limit").is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n > 0)),
                "{}: triage without a limit: {v:?}",
                r.id
            ),
            other => panic!("{}: no careful value is decided for {other:?}", r.id),
        }
        checked += 1;
    }
    assert!(checked > 0);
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
            "worktree-findings",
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
// travel in context_values: the two exports (an empty field means every
// project) and every file-list recipe (direct mode without a project id takes
// another project, cli.mjs 74085-74099).
#[test]
fn only_export_and_file_lists_set_the_project() {
    for r in recipes() {
        let s = settings_for(r, &full_context()).unwrap();
        for k in s.settings.values.keys() {
            assert!(not_saved(k).is_none(), "{}: {k} is not saved", r.id);
        }
        let ctx_keys: Vec<&str> = s.context_values.keys().map(String::as_str).collect();
        if r.command == CommandId::Export || r.file_list.is_some() {
            assert_eq!(ctx_keys, ["project-id"]);
            assert_eq!(s.context_values["project-id"], "app");
        } else {
            assert!(ctx_keys.is_empty(), "{}: {ctx_keys:?}", r.id);
        }
    }
}
