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
//!   HIGH, SEVERITY_ORDER2 73050, filter 73128).
//! - the four change checks run in direct mode, where deepsec ignores a
//!   file limit (process2 call, 79317-79328); their bound is the exact file list the app
//!   computed and shows.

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
}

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
    pub export_folder: Option<String>,
    /// The current project id.
    pub project: Option<String>,
    /// Absolute path for the pull-request comment, only when the user asked
    /// for one. deepsec writes it only when the run found something and no
    /// batch failed, creating parent folders (79353-79364). It does not delete an older
    /// file at that path, so the app removes it before the run.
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

const CHECK_INPUTS: &[Input] = &[Input::FileList, Input::CodeFolder];

static RECIPES: &[Recipe] = &[
    Recipe {
        id: "first-audit",
        name: "First audit of this repository",
        when: "No deepsec workspace here yet. Sets everything up and stops before the AI reads files one by one.",
        command: CommandId::Init,
        values: &[("through", "coverage")],
        file_list: None,
        inputs: &[],
    },
    Recipe {
        id: "continue-setup",
        name: "Continue a setup that stopped",
        when: "The first setup was interrupted. Finishes it up to the same point; then investigate the waiting files.",
        command: CommandId::Setup,
        values: &[("through", "coverage")],
        file_list: None,
        inputs: &[],
    },
    Recipe {
        id: "investigate-waiting",
        name: "Investigate waiting files",
        when: "Files are waiting for the AI. Takes the first 50, so one run stays small; run it again for more.",
        command: CommandId::Process,
        values: &[("limit", "50")],
        file_list: None,
        inputs: &[],
    },
    Recipe {
        id: "check-uncommitted",
        name: "Check my uncommitted changes",
        when: "Before you commit: the AI reads every changed, staged and new file.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Uncommitted),
        inputs: CHECK_INPUTS,
    },
    Recipe {
        id: "check-staged",
        name: "Check what is staged",
        when: "Before you commit: the AI reads only the files you added to the next commit.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Staged),
        inputs: CHECK_INPUTS,
    },
    Recipe {
        id: "check-unpushed",
        name: "Check what I am about to push",
        when: "Before you push: the AI reads the files that your unpushed commits change.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Unpushed),
        inputs: CHECK_INPUTS,
    },
    Recipe {
        id: "check-branch",
        name: "Check this branch like a pull request",
        when: "The AI reads the files this branch changed since it left the main branch. Can also write a review comment.",
        command: CommandId::Process,
        values: &[],
        file_list: list(FileSet::Branch),
        inputs: &[Input::FileList, Input::CodeFolder, Input::CommentFile],
    },
    Recipe {
        id: "new-pass",
        name: "Look at everything again with a new pass",
        when: "Every file was investigated once. Reads 50 files again in a fresh pass; run it again to continue the pass.",
        command: CommandId::Process,
        values: &[("limit", "50")],
        file_list: None,
        inputs: &[Input::Wave],
    },
    Recipe {
        id: "recheck-serious",
        name: "Re-check serious findings",
        when: "Before you act on findings: the AI checks again whether the high and critical ones are real.",
        command: CommandId::Revalidate,
        values: &[("min-severity", "HIGH")],
        file_list: None,
        inputs: &[],
    },
    Recipe {
        id: "recheck-after-fix",
        name: "Re-check serious findings after a fix",
        when: "You fixed findings: the AI checks every high and critical finding again, also ones it checked before.",
        command: CommandId::Revalidate,
        values: &[("min-severity", "HIGH"), ("force", "true")],
        file_list: None,
        inputs: &[],
    },
    Recipe {
        id: "write-report",
        name: "Write the report",
        when: "Writes a markdown and JSON summary of the current findings into the workspace.",
        command: CommandId::Report,
        values: &[],
        file_list: None,
        inputs: &[],
    },
    Recipe {
        id: "export-markdown",
        name: "Save findings as markdown files",
        when: "One file per open finding, in a folder of the workspace that git does not track.",
        command: CommandId::Export,
        values: &[("format", "md-dir")],
        file_list: None,
        inputs: &[Input::ExportFolder, Input::Project],
    },
];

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
