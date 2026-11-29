//! Recipes: everyday situations, each a ready-to-review command with its
//! settings filled in. A recipe is data beside the command table; the app
//! turns it into presets-style settings with [`settings_for`] and loads them
//! through the same path as a preset, so the same validation applies. A
//! recipe is never a preset and is never saved as last-used settings
//! (plan revision 6). No UI, no git, no file access.
//!
//! Authority for every value: deepsec 2.3.16,
//! /home/devkit/.bun/install/global/node_modules/deepsec/dist/cli.mjs (line
//! numbers below refer to that file) and `deepsec <command> --help`.
//!
//! Careful values (owner decision 2026-11-25), each editable in the form:
//! - first audit and continued setup stop after the coverage phase
//!   (`through` = coverage). That phase ends before the per-file AI
//!   investigation (77308) and the whole setup honours it. A spending limit
//!   was not chosen: it is passed only to the process phase (77325), so it
//!   does not bound the repository analysis or the matcher proposals
//!   before it, and it trips on the cost the agent reports (72961), which a
//!   Pi model without prices reports as 0.
//! - investigating waiting files and a new pass take at most 50 files
//!   (`limit`, applied after selection at 72798).
//! - re-checks start at HIGH (`min-severity` = HIGH covers CRITICAL and
//!   HIGH, SEVERITY_ORDER2 73050, filter 73128). The filter selects
//!   files: each file with a qualifying finding (73122-73134) is sent with
//!   every finding in it that has no verdict, or every finding under
//!   `force` (expectedFindingsForBatch, shouldRevalidateFinding 67531-67557).
//! - sending findings to a worktree starts at HIGH (owner decision
//!   2026-11-29): export's own order (SEVERITY_ORDER3 74148-74155) puts
//!   HIGH_BUG above MEDIUM, and HIGH keeps critical and high only.
//! - the four change checks and the re-check of failed files run in direct
//!   mode, where deepsec ignores a file limit and a path filter (process2
//!   call, 79317-79328); their bound is the exact file list the app
//!   computes and shows, cut at 50 files per run ([FAILED_LIMIT]).

use std::fmt;

use super::Values;
use super::commands::{CommandId, ModelUse, not_saved};
use super::validate::{FieldError, validate};
use crate::presets::Settings;

/// An exact set of files the app computes from git at launch. Paths are
/// relative to the project's code folder (the project root), so a project
/// that is a sub-folder of the repository gets only its own files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileSet {
    /// Staged, unstaged and untracked (not ignored) files.
    Uncommitted,
    /// Files in the git index that differ from HEAD.
    Staged,
    /// Files changed by the commits ahead of the upstream branch
    /// (merge-base of upstream and HEAD, up to HEAD).
    Unpushed,
    /// Files changed on this branch since the merge base with the default
    /// branch, up to HEAD.
    Branch,
    /// Files whose last AI review failed (file records with status
    /// `error`), read from the workspace, at most [FAILED_LIMIT]. Paths are
    /// the records' own `filePath`, relative to the project root.
    Failed,
}

/// The most failed files one recipe passes (the owner's careful value for
/// process: 50 files per run). deepsec ignores a file limit in direct mode
/// (process2 call, 79317-79328), so the app cuts the list itself.
pub const FAILED_LIMIT: usize = 50;

/// Where a recipe's file list goes. The field is always `files-from`: the app
/// writes the list to a file in its own cache directory (never inside the
/// workspace or the repository) and puts that file's absolute path in
/// [`RecipeContext::file_list`].
///
/// File format, from resolveFiles and readLinesFromFile (78836-78928): UTF-8
/// text, one path per line separated by `\n`; deepsec trims each line and
/// skips empty ones; `/` separators (a `\` becomes `/`); relative to the
/// project root (an absolute path inside the root also works). deepsec
/// silently drops a path that leaves the root, does not exist, is not a
/// file, repeats, or matches its ignore list (tests, dist, .md and others,
/// IGNORE_DIRS 66394). A list file that does not exist is an error
/// ("--files-from: file not found"). A relative list-file path is read from
/// deepsec's working directory, so the app passes an absolute one.
///
/// Why not `--files`: that value is split on commas and trimmed (parseCsv,
/// 79142), so a path with a comma breaks, and one argument is limited by
/// the operating system (128 KiB per argument on Linux), which a large
/// branch can pass. Why not `-` (standard input): a child the app monitors
/// gets no standard input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileList {
    pub set: FileSet,
    /// The field that receives the list file's path.
    pub field: &'static str,
}

/// A value only the app knows at launch, and the field it fills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// The absolute path of the list file (field `files-from`). Required.
    FileList,
    /// The wave number for a new pass (field `reinvestigate`). Required.
    Wave,
    /// The folder for markdown files (field `out`). Required.
    ExportFolder,
    /// The current project (field `project-id`). Required. Only export takes
    /// it from the recipe: its empty field means every project, while the
    /// app fills the current project itself for the single-project commands.
    Project,
    /// Where to write the pull-request comment (field `comment-out`). Optional:
    /// off unless the user asks for it.
    CommentFile,
    /// The project's code folder (field `root`). Optional; see
    /// [`RecipeContext::code_folder`].
    CodeFolder,
}

impl Input {
    /// The form field this input fills.
    pub fn field(self) -> &'static str {
        match self {
            Input::FileList => "files-from",
            Input::Wave => "reinvestigate",
            Input::ExportFolder => "out",
            Input::Project => "project-id",
            Input::CommentFile => "comment-out",
            Input::CodeFolder => "root",
        }
    }

    /// Whether the recipe cannot be built without it.
    pub fn required(self) -> bool {
        !matches!(self, Input::CommentFile | Input::CodeFolder)
    }

    fn get(self, ctx: &RecipeContext) -> Option<String> {
        match self {
            Input::FileList => ctx.file_list.clone(),
            Input::Wave => ctx.wave.map(|n| n.to_string()),
            Input::ExportFolder => ctx.export_folder.clone(),
            Input::Project => ctx.project.clone(),
            Input::CommentFile => ctx.comment_file.clone(),
            Input::CodeFolder => ctx.code_folder.clone(),
        }
    }
}

/// One everyday situation and the command that answers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recipe {
    /// Stable id; never reuse or rename one.
    pub id: &'static str,
    /// The situation in plain words, at most 40 cells.
    pub name: &'static str,
    /// One line saying when to use it.
    pub when: &'static str,
    pub command: CommandId,
    /// Fixed form values: field id -> raw text, as the form holds them.
    pub values: &'static [(&'static str, &'static str)],
    /// The exact file list this recipe needs, when it needs one.
    pub file_list: Option<FileList>,
    /// The values the app supplies at launch.
    pub inputs: &'static [Input],
    /// Shown on the recipes screen. The re-run recipes are reached only
    /// from the advice (a run that stopped), so the list does not repeat
    /// the recipes they share their settings with.
    pub listed: bool,
}

impl Recipe {
    /// Whether running it calls an AI service that costs money.
    pub fn costs_money(&self) -> bool {
        self.command.spec().costs_money
    }

    /// Whether it goes through the model step (a Pi model and thinking
    /// level).
    pub fn needs_model(&self) -> bool {
        self.command.spec().model == ModelUse::Pi
    }
}

/// What only the app knows when it opens a recipe. A field a recipe does
/// not use is ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecipeContext {
    /// Absolute path of the list file the app wrote (see [`FileList`]).
    pub file_list: Option<String>,
    /// Wave number for a new pass. deepsec tags each productive analysis
    /// with it and skips files already done in that wave by the same agent
    /// (72737-72746, 72935). A new pass takes the highest
    /// `reinvestigateMarker` in the project's file records plus 1 (1 when there
    /// is none); to finish a pass that stopped, use the same number again.
    pub wave: Option<u64>,
    /// Folder for the markdown export. `export --format md-dir` deletes every
    /// `.md` file in `<folder>/<SEVERITY>/` that is not part of the export
    /// (74316-74340), so the folder must belong to the export alone.
    /// Suggested: `<workspace>/data/<project>/reports/findings-md`, absolute; the
    /// workspace scaffold ignores `data/*/reports/` in git (78376-78390).
    /// The worktree recipe: `<worktree>/.deepsec-findings` of the worktree
    /// the user picked (`app::launch::worktree`).
    pub export_folder: Option<String>,
    /// The current project id.
    pub project: Option<String>,
    /// Absolute path for the pull-request comment, only when the user asked
    /// for one. deepsec writes it only when the run found something and no
    /// batch failed, creating parent folders (79353-79364); when it writes
    /// none, an older file at that path stays. The app never removes one: a name it makes in
    /// the cache folder is new for each run, and the launch refuses when a
    /// file is already there; a path the user chose is left as it is.
    pub comment_file: Option<String>,
    /// The project's code folder (rootPath of project.json), for a project
    /// that is not declared in the workspace config. In direct mode deepsec
    /// otherwise takes the workspace folder as the root for such a project
    /// and writes that into project.json (resolveProjectIdForDirect
    /// 74068-74079, ensureProject 48039-48055). Leave it empty for a declared
    /// project.
    pub code_folder: Option<String>,
}

/// A recipe turned into settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeSettings {
    /// Load these like a preset. They hold no field of
    /// [`NOT_SAVED`](super::NOT_SAVED), which the preset path would drop.
    pub settings: Settings,
    /// Fields of [`NOT_SAVED`](super::NOT_SAVED) the recipe is the legitimate
    /// source of; set them on the draft after loading `settings`. Only the export
    /// recipe has one: its project.
    pub context_values: Values,
}

/// Why a recipe could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeError {
    /// A required input is missing from the context.
    Missing { recipe: &'static str, input: Input },
    /// The built values do not pass validation (a bad path, a wave of 0).
    Invalid {
        recipe: &'static str,
        errors: Vec<FieldError>,
    },
}

impl fmt::Display for RecipeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecipeError::Missing { recipe, input } => write!(
                f,
                "recipe {recipe}: the value for {} is missing",
                input.field()
            ),
            RecipeError::Invalid { recipe, errors } => {
                write!(f, "recipe {recipe}: ")?;
                let msgs: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
                f.write_str(&msgs.join(" "))
            }
        }
    }
}

impl std::error::Error for RecipeError {}

const fn list(set: FileSet) -> Option<FileList> {
    Some(FileList {
        set,
        field: "files-from",
    })
}

/// A file-list recipe names its project: in direct mode deepsec without a
/// project id takes the only declared project, and with none declared
/// derives a new project id from the folder name (resolveProjectIdForDirect,
/// 74085-74099), which is not the project the list was made for.
const CHECK_INPUTS: &[Input] = &[Input::FileList, Input::CodeFolder, Input::Project];

/// Recipe ids. The advice names its recipes with these (advice::RECIPE_*),
/// so the two cannot drift apart.
pub mod ids {
    pub const FIRST_AUDIT: &str = "first-audit";
    pub const CONTINUE_SETUP: &str = "continue-setup";
    pub const PROCESS_WAITING: &str = "process-waiting";
    pub const PROCESS_ERRORS: &str = "process-errors";
    pub const RERUN_PROCESS: &str = "rerun-process";
    pub const RERUN_DIRECT: &str = "rerun-direct";
    pub const RERUN_REVALIDATE: &str = "rerun-revalidate";
    pub const RERUN_TRIAGE: &str = "rerun-triage";
    pub const CHECK_UNCOMMITTED: &str = "check-uncommitted";
    pub const CHECK_STAGED: &str = "check-staged";
    pub const CHECK_UNPUSHED: &str = "check-unpushed";
    pub const CHECK_BRANCH: &str = "check-branch";
    pub const NEW_PASS: &str = "new-pass";
    pub const RECHECK_SERIOUS: &str = "recheck-serious";
    pub const RECHECK_AFTER_FIX: &str = "recheck-after-fix";
    pub const WRITE_REPORT: &str = "write-report";
    pub const EXPORT_MARKDOWN: &str = "export-markdown";
    pub const WORKTREE_FINDINGS: &str = "worktree-findings";
}

static RECIPES: &[Recipe] = &[
    Recipe {
        id: ids::FIRST_AUDIT,
        name: "First audit of this repository",
        when: "For a repository without a deepsec workspace. Sets everything up and stops before the AI reads files one by one.",
        command: CommandId::Init,
        values: &[("through", "coverage")],
        file_list: None,
        inputs: &[],
        listed: true,
    },
    Recipe {
        id: ids::CONTINUE_SETUP,
        name: "Continue a setup that stopped",
        when: "Setup stopped before its AI review. Finishes it up to the same point; then investigate the waiting files.",
        command: CommandId::Setup,
        values: &[("through", "coverage")],
        file_list: None,
        inputs: &[],
        listed: true,
    },
    Recipe {
        id: ids::PROCESS_WAITING,
        name: "Investigate waiting files",
        when: "Files are waiting for the AI. Takes the first 50, so one run stays small; run it again for more.",
        command: CommandId::Process,
        values: &[("limit", "50")],
        file_list: None,
        inputs: &[],
        listed: true,
    },
    Recipe {
        id: ids::PROCESS_ERRORS,
        name: "Investigate files that failed",
        when: "The AI review failed on some files. Reads exactly those files again, at most 50 in one run.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Failed),
        inputs: CHECK_INPUTS,
        listed: true,
    },
    Recipe {
        id: ids::CHECK_UNCOMMITTED,
        name: "Check my uncommitted changes",
        when: "Before you commit: the AI reads every changed, staged and new file.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Uncommitted),
        inputs: CHECK_INPUTS,
        listed: true,
    },
    Recipe {
        id: ids::CHECK_STAGED,
        name: "Check what is staged",
        when: "Before you commit: the AI reads only the files you added to the next commit.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Staged),
        inputs: CHECK_INPUTS,
        listed: true,
    },
    Recipe {
        id: ids::CHECK_UNPUSHED,
        name: "Check what I am about to push",
        when: "Before you push: the AI reads the files that your unpushed commits change.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Unpushed),
        inputs: CHECK_INPUTS,
        listed: true,
    },
    Recipe {
        id: ids::CHECK_BRANCH,
        name: "Check this branch like a pull request",
        when: "The AI reads the files this branch changed since it left the main branch. Can also write a review comment.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Branch),
        inputs: &[
            Input::FileList,
            Input::CodeFolder,
            Input::Project,
            Input::CommentFile,
        ],
        listed: true,
    },
    Recipe {
        id: ids::NEW_PASS,
        name: "Full re-audit (on purpose)",
        when: "Pays for every file again, also the ones reviewed already, 50 per run, and reports known issues again.",
        command: CommandId::Process,
        values: &[("limit", "50")],
        file_list: None,
        inputs: &[Input::Wave],
        listed: true,
    },
    Recipe {
        id: ids::RECHECK_SERIOUS,
        name: "Re-check serious findings",
        when: "Before you act on findings: the AI checks again whether the high and critical ones are real.",
        command: CommandId::Revalidate,
        values: &[("min-severity", "HIGH")],
        file_list: None,
        inputs: &[],
        listed: true,
    },
    Recipe {
        id: ids::RECHECK_AFTER_FIX,
        name: "Re-check serious findings after a fix",
        when: "You fixed findings: the AI checks again every finding, of any severity, in each file that holds a high or critical one, also ones it checked before.",
        command: CommandId::Revalidate,
        values: &[("min-severity", "HIGH"), ("force", "true")],
        file_list: None,
        inputs: &[],
        listed: true,
    },
    Recipe {
        id: ids::WRITE_REPORT,
        name: "Write the report",
        when: "Writes a markdown and JSON summary of the current findings into the workspace.",
        command: CommandId::Report,
        values: &[],
        file_list: None,
        inputs: &[],
        listed: true,
    },
    Recipe {
        id: ids::EXPORT_MARKDOWN,
        name: "Save findings as markdown files",
        when: "One file per open finding, in a folder of the workspace that git does not track.",
        command: CommandId::Export,
        values: &[("format", "md-dir")],
        file_list: None,
        inputs: &[Input::ExportFolder, Input::Project],
        listed: true,
    },
    // The same export into `<worktree>/.deepsec-findings` of a git
    // worktree the user picks (the app lists them with git and fills the
    // folder; `app::launch::worktree` writes the folder's own .gitignore
    // before the export), so an agent fixing findings there gets its own
    // copy and never reads the workspace.
    Recipe {
        id: ids::WORKTREE_FINDINGS,
        name: "Send findings to a worktree",
        when: "Copies the open critical and high findings as markdown files into a git worktree you pick, in a folder git ignores, for an agent that fixes them there.",
        command: CommandId::Export,
        // High and up by default (owner decision 2026-11-29): export ranks
        // HIGH_BUG above MEDIUM (SEVERITY_ORDER3, 74148-74155), so HIGH
        // keeps critical and high only: the finite list of one fix round,
        // the same severities the after-fix re-check selects files by.
        values: &[("format", "md-dir"), ("min-severity", "HIGH")],
        file_list: None,
        inputs: &[Input::ExportFolder, Input::Project],
        listed: true,
    },
    // The re-runs: reached from the advice when a run stopped early.
    // A new run, not a resume with the old run id: a resumed process run
    // skips the files the old run still holds ('r.lockedByRunId !== runId',
    // 72756), while a new run takes them back once their run has ended
    // (isReclaimableLock 72703-72717).
    Recipe {
        id: ids::RERUN_PROCESS,
        name: "Finish an AI review that stopped",
        when: "An AI review stopped early. A new review takes the waiting files and the ones it left, at most 50.",
        command: CommandId::Process,
        values: &[("limit", "50")],
        file_list: None,
        inputs: &[],
        listed: false,
    },
    // A direct-mode run keeps no file list in its record (only a source
    // label and a count, 72685-72686), so the app opens the change check
    // that matches the label, and that check lists the files again.
    Recipe {
        id: ids::RERUN_DIRECT,
        name: "Run a stopped change check again",
        when: "A change check stopped early. deepsec keeps no list of its files, so the matching check lists the changed files again now.",
        command: CommandId::Process,
        values: &[],
        file_list: None,
        inputs: &[],
        listed: false,
    },
    Recipe {
        id: ids::RERUN_REVALIDATE,
        name: "Finish a re-check that stopped",
        when: "A re-check of findings stopped early. deepsec does not record its severity, force setting or filter, so a new one takes the high and critical findings not checked yet; change them if the stopped one checked more.",
        command: CommandId::Revalidate,
        values: &[("min-severity", "HIGH")],
        file_list: None,
        inputs: &[],
        listed: false,
    },
    // triage records no severity in its run (72428-72433), so the stopped
    // one cannot be repeated exactly; the form starts on deepsec's default.
    Recipe {
        id: ids::RERUN_TRIAGE,
        name: "Finish a triage that stopped",
        when: "A triage stopped early. Sorts findings not sorted yet; deepsec does not record which severity the stopped one sorted.",
        command: CommandId::Triage,
        values: &[("limit", "50")],
        file_list: None,
        inputs: &[],
        listed: false,
    },
];

/// Why deepsec cannot take a path as one line of a list file.
///
/// deepsec reads the list with `readFileSync(path, "utf-8").split("\n")`
/// (readLinesFromFile, 78912-78928), then trims every line, skips empty
/// ones, turns `\\` into `/` and looks each path up below the project root
/// (resolveFiles, 78872-78888). Nothing else is special: there are no
/// comment lines and no quoting. So a name cannot be passed when it is not
/// UTF-8 (decoded with U+FFFD, it names no file), holds a newline (split in
/// two), starts or ends with white space (trimmed away), or holds a
/// backslash (read as a folder separator).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unfit {
    NotUtf8,
    LineBreak,
    EdgeSpace,
    Backslash,
    Empty,
}

impl Unfit {
    /// Plain words for the review and the list view.
    pub fn words(self) -> &'static str {
        match self {
            Unfit::NotUtf8 => "the name is not UTF-8 text",
            Unfit::LineBreak => "the name holds a line break",
            Unfit::EdgeSpace => "the name starts or ends with a space",
            Unfit::Backslash => "the name holds a backslash",
            Unfit::Empty => "the name is empty",
        }
    }
}

/// Exactly what JavaScript's `trim` removes (ECMAScript WhiteSpace and
/// LineTerminator: tab, LF, VT, FF, CR, space, NBSP, U+1680,
/// U+2000-U+200A, U+2028, U+2029, U+202F, U+205F, U+3000, U+FEFF; the set
/// node's trim removes, checked over every code point). Not Rust's
/// white space: U+0085 survives `trim`, so a name with it is passed.
fn trims(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Whether a path (raw bytes as git gave them) can be one line of a list
/// file that deepsec reads back as the same path; see [Unfit].
pub fn list_line_unfit(name: &[u8]) -> Option<Unfit> {
    if name.is_empty() {
        return Some(Unfit::Empty);
    }
    if name.contains(&b'\n') {
        return Some(Unfit::LineBreak);
    }
    let Ok(text) = std::str::from_utf8(name) else {
        return Some(Unfit::NotUtf8);
    };
    let first = text.chars().next().is_some_and(trims);
    let last = text.chars().next_back().is_some_and(trims);
    if first || last {
        return Some(Unfit::EdgeSpace);
    }
    if text.contains('\\') {
        return Some(Unfit::Backslash);
    }
    None
}

/// The extension of the list files the app writes.
pub const LIST_SUFFIX: &str = ".list";

/// The file name of a list file: `<recipe id>.<pid>.<stamp>.<seq>.list`.
/// The process id and a time stamp in nanoseconds make it unique among the
/// running copies of the tool; the app also creates it exclusively.
pub fn list_file_name(recipe: &str, pid: u32, stamp: u128, seq: u64) -> String {
    format!("{recipe}.{pid}.{stamp}.{seq}{LIST_SUFFIX}")
}

/// The recipe and process id of a list file name made by [list_file_name];
/// None for any other name.
pub fn parse_list_file_name(name: &str) -> Option<(&'static Recipe, u32)> {
    let stem = name.strip_suffix(LIST_SUFFIX)?;
    let mut parts = stem.rsplitn(4, '.');
    let seq = parts.next()?;
    let stamp = parts.next()?;
    let pid = parts.next()?;
    let id = parts.next()?;
    let digits = |s: &str| !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(seq) || !digits(stamp) || !digits(pid) {
        return None;
    }
    let r = recipe(id).filter(|r| r.file_list.is_some())?;
    Some((r, pid.parse().ok()?))
}

/// The recipe whose list file a direct run read, from deepsec's source
/// label `files-from:<path>` (72686, 78868).
pub fn recipe_of_source(source: &str) -> Option<&'static Recipe> {
    let path = source.strip_prefix("files-from:")?;
    let name = std::path::Path::new(path).file_name()?.to_str()?;
    parse_list_file_name(name).map(|(r, _)| r)
}

/// Every recipe, in the order to show.
pub fn recipes() -> &'static [Recipe] {
    RECIPES
}

/// The recipe with this id.
pub fn recipe(id: &str) -> Option<&'static Recipe> {
    RECIPES.iter().find(|r| r.id == id)
}

/// The settings a recipe opens with: its fixed values plus the inputs from
/// `ctx`, checked with [`validate`]. No model and no thinking level: the user
/// picks them in the model step.
pub fn settings_for(recipe: &Recipe, ctx: &RecipeContext) -> Result<RecipeSettings, RecipeError> {
    let mut all: Values = recipe
        .values
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    for input in recipe.inputs {
        match input.get(ctx) {
            Some(v) => {
                all.insert(input.field().to_string(), v);
            }
            None if input.required() => {
                return Err(RecipeError::Missing {
                    recipe: recipe.id,
                    input: *input,
                });
            }
            None => {}
        }
    }
    validate(recipe.command, &all).map_err(|errors| RecipeError::Invalid {
        recipe: recipe.id,
        errors,
    })?;
    let (context_values, values): (Values, Values) =
        all.into_iter().partition(|(k, _)| not_saved(k).is_some());
    Ok(RecipeSettings {
        settings: Settings {
            command: recipe.command.name().to_string(),
            model: None,
            thinking: None,
            values,
        },
        context_values,
    })
}
