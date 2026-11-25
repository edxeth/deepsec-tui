//! The command table: the twelve local deepsec 2.3.16 commands (all except
//! `sandbox` and `sandbox-all`), their fields and the rules between them.
//! Authority: `deepsec <command> --help` and
//! /home/devkit/.bun/install/global/node_modules/deepsec/dist/cli.mjs
//! (option declarations at 85816-86048). Line numbers below refer to that
//! file.

use super::fields::{Arg, FieldSpec, Kind, Level, LineRule, ListItem, POSITIVE, TextRule, flag};
use super::rules::{Cond, Group, GroupOption, Rule};

/// A deepsec command this crate can launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommandId {
    Init,
    Setup,
    InitProject,
    Scan,
    Process,
    Report,
    Revalidate,
    Enrich,
    Triage,
    Status,
    Export,
    Metrics,
}

/// How a command uses the model step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelUse {
    /// No model step. (`triage` has its own Claude `model` field instead.)
    None,
    /// `--agent pi` always, plus `--model <provider/id>` and
    /// `--thinking-level <level>` from the model step when chosen.
    Pi,
}

/// Everything the UI needs to know about one command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub id: CommandId,
    /// The deepsec subcommand name.
    pub name: &'static str,
    /// One line in plain words.
    pub summary: &'static str,
    pub model: ModelUse,
    /// Calls an AI service, which costs money.
    pub costs_money: bool,
    /// Must run inside a `.deepsec` workspace folder.
    pub needs_workspace: bool,
    /// deepsec draws its own full-screen interface and may ask questions, so
    /// the UI hands it the whole terminal instead of showing the run view.
    pub takes_over_terminal: bool,
    /// Fields in argv order; positionals last.
    pub fields: &'static [FieldSpec],
    pub rules: &'static [Rule],
    /// Text the UI must show, and have confirmed, before launch.
    pub warning: Option<&'static str>,
}

impl CommandId {
    pub const ALL: [CommandId; 12] = [
        CommandId::Init,
        CommandId::Setup,
        CommandId::InitProject,
        CommandId::Scan,
        CommandId::Process,
        CommandId::Report,
        CommandId::Revalidate,
        CommandId::Enrich,
        CommandId::Triage,
        CommandId::Status,
        CommandId::Export,
        CommandId::Metrics,
    ];

    pub fn name(self) -> &'static str {
        self.spec().name
    }

    pub fn from_name(name: &str) -> Option<CommandId> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }

    pub fn spec(self) -> &'static CommandSpec {
        match self {
            CommandId::Init => &INIT,
            CommandId::Setup => &SETUP,
            CommandId::InitProject => &INIT_PROJECT,
            CommandId::Scan => &SCAN,
            CommandId::Process => &PROCESS,
            CommandId::Report => &REPORT,
            CommandId::Revalidate => &REVALIDATE,
            CommandId::Enrich => &ENRICH,
            CommandId::Triage => &TRIAGE,
            CommandId::Status => &STATUS,
            CommandId::Export => &EXPORT,
            CommandId::Metrics => &METRICS,
        }
    }
}

impl CommandSpec {
    pub fn field(&self, id: &str) -> Option<&'static FieldSpec> {
        self.fields.iter().find(|f| f.id == id)
    }

    /// Flag fields only, in argv order.
    pub fn flags(&self) -> impl Iterator<Item = &'static FieldSpec> {
        self.fields.iter().filter(|f| f.arg == Arg::Flag)
    }

    /// Positional fields only, in order.
    pub fn positionals(&self) -> impl Iterator<Item = &'static FieldSpec> {
        self.fields.iter().filter(|f| f.arg == Arg::Positional)
    }

    /// Flags the argument builder sets itself, never the form:
    /// `--agent` (always `pi`), `--model` and `--thinking-level`.
    pub fn builder_flags(&self) -> &'static [&'static str] {
        match self.model {
            ModelUse::Pi => &["--agent", "--model", "--thinking-level"],
            ModelUse::None => &[],
        }
    }
}

/// Why a field's value never travels in a saved preset or in the last-used settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotSaved {
    /// Names something of one project or one run (a project, a run to resume): a
    /// preset is global and last-used settings outlive the run, so the value would
    /// point at the wrong thing later.
    Context,
    /// May hold a credential (an `Authorization=Bearer ...` header value). The
    /// presets file holds no secrets.
    Credential,
}

/// The fields whose values are never written to the presets file (named presets and
/// last-used settings) and never restored from it; loading saved settings leaves the
/// form's own value of these fields as it is. The one list the form, the presets
/// screen and launch recording use.
///
/// Credential list, from `deepsec <command> --help` (2.3.16): only `--ai-header
/// <name=value>` takes a secret value. `--ai-api-key-env` and
/// `--ai-credential-header` take a variable or header NAME; `--ai-base-url` cannot
/// carry user:password (validation refuses it, and Node's fetch rejects such a URL);
/// `--vercel-team-id`/`--vercel-project-id` are identifiers.
pub const NOT_SAVED: &[(&str, NotSaved)] = &[
    ("project-id", NotSaved::Context),
    ("run-id", NotSaved::Context),
    ("ai-header", NotSaved::Credential),
];

/// Whether the value of field `id` may be saved; see [`NOT_SAVED`].
pub fn not_saved(id: &str) -> Option<NotSaved> {
    NOT_SAVED
        .iter()
        .find(|(f, _)| *f == id)
        .map(|(_, why)| *why)
}

/// The field ids of [`NOT_SAVED`].
pub fn not_saved_ids() -> Vec<&'static str> {
    NOT_SAVED.iter().map(|(f, _)| *f).collect()
}

/// `values` without the fields of [`NOT_SAVED`]: what may be written to, or taken
/// from, the presets file.
pub fn savable(values: &super::Values) -> super::Values {
    values
        .iter()
        .filter(|(k, _)| not_saved(k).is_none())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

use Level::{Advanced, Common};

// ---------------------------------------------------------------- choices

const SEVERITIES_HELP_ORDER: &[&str] = &["CRITICAL", "HIGH", "MEDIUM", "HIGH_BUG", "BUG", "LOW"];
/// revalidate ranks MEDIUM above HIGH_BUG (SEVERITY_ORDER2, 73050) and its
/// help lists no LOW.
const SEVERITIES_REVALIDATE: &[&str] = &["CRITICAL", "HIGH", "MEDIUM", "HIGH_BUG", "BUG"];
/// enrich and export rank HIGH_BUG above MEDIUM (SEVERITY_ORDER 71050,
/// SEVERITY_ORDER3 74148). The list is in that rank order.
const SEVERITIES_RANKED_HIGH_BUG_FIRST: &[&str] =
    &["CRITICAL", "HIGH", "HIGH_BUG", "MEDIUM", "BUG", "LOW"];
/// triage compares exactly (72409) and findings carry only these five
/// severities (agent prompt, 67917).
const SEVERITIES_TRIAGE: &[&str] = &["CRITICAL", "HIGH", "MEDIUM", "HIGH_BUG", "BUG"];

// ---------------------------------------------------------------- shared fields

const PROJECT_ID: FieldSpec = flag(
    "project-id",
    "Project",
    "Which project of the workspace to use; needed only when the workspace has more than one.",
    Kind::Text(TextRule::ProjectId),
    "the only project in the workspace",
    Common,
);
const ROOT: FieldSpec = flag(
    "root",
    "Code folder override",
    "Read the code from this folder instead of the one registered for the project (rarely needed).",
    Kind::Path,
    "the registered folder",
    Advanced,
);
const ONLY_SLUGS: FieldSpec = flag(
    "only-slugs",
    "Only these vulnerability types",
    "Types are names such as xss or sql-injection; separate them with commas.",
    Kind::List(ListItem::Slug),
    "all types",
    Advanced,
);
const BATCH_SIZE: FieldSpec = flag(
    "batch-size",
    "Files per batch",
    "How many files the AI reads in one conversation.",
    POSITIVE,
    "5",
    Advanced,
);
const MAX_TURNS: FieldSpec = flag(
    "max-turns",
    "Most agent turns per batch",
    "Caps the back-and-forth per batch. Lower can cut cost but may leave work unfinished.",
    POSITIVE,
    "150",
    Advanced,
);
const AI_CONCURRENCY: FieldSpec = flag(
    "concurrency",
    "Batches in parallel",
    "How many batches the AI works on at once. Higher is faster, not cheaper.",
    POSITIVE,
    "CPU cores minus 1",
    Common,
);
const PI_AI_PROVIDER: FieldSpec = flag(
    "ai-provider",
    "Provider for the overrides",
    "deepsec-tui sets it to the model's provider: the run uses that account, not Vercel AI Gateway. The next three settings change this provider.",
    Kind::Text(TextRule::Word),
    "the model provider",
    Advanced,
);
const PI_AI_BASE_URL: FieldSpec = flag(
    "ai-base-url",
    "Provider base URL",
    "Sends requests to another URL, such as a gateway.",
    Kind::Text(TextRule::Url),
    "from your Pi config",
    Advanced,
);
const PI_AI_API_KEY_ENV: FieldSpec = flag(
    "ai-api-key-env",
    "API key variable name",
    "The name of an environment variable that holds the key. Never the key itself.",
    Kind::Text(TextRule::EnvName),
    "from your Pi config",
    Advanced,
);
const PI_AI_HEADER: FieldSpec = flag(
    "ai-header",
    "Extra request headers",
    "One name=value per line. Each becomes its own flag. Never saved in presets: values may be secrets.",
    Kind::Repeatable(LineRule::NameEqualsValue),
    "none",
    Advanced,
);
const MANIFEST: FieldSpec = flag(
    "manifest",
    "File list (JSON)",
    "A JSON file with an array of paths to work on instead of all waiting files.",
    Kind::Path,
    "none",
    Advanced,
);

// init and setup share most flags (85816-85875 and 85876-85896).
const SETUP_SKIP_INSTALL: FieldSpec = flag(
    "skip-install",
    "Skip installing",
    "Do not run pnpm/npm install; the workspace dependencies must already be there.",
    Kind::Toggle,
    "off",
    Advanced,
);
const SETUP_PACKAGE_MANAGER: FieldSpec = flag(
    "package-manager",
    "Installer",
    "Which installer sets up the workspace dependencies.",
    // parsePackageManager, 85785-85790
    Kind::Choice(&["pnpm", "npm"]),
    "picked from the workspace",
    Advanced,
);
const SETUP_MODEL_PROFILE: FieldSpec = flag(
    "model-profile",
    "Model profile",
    "Let deepsec pick a model by benchmark: best, value or budget. Only used when you choose no model.",
    // parseModelProfile, 74767-74775
    Kind::Choice(&["best", "value", "budget"]),
    "none",
    Advanced,
);
const SETUP_MODEL_AUTH: FieldSpec = flag(
    "model-auth",
    "Credential route",
    "How deepsec reaches the AI: gateway (Vercel AI Gateway), direct, custom or local logins.",
    // modelRouteFromCli, 85389-85393
    Kind::Choice(&["gateway", "direct", "custom", "local"]),
    "gateway, or the route saved in the workspace",
    Advanced,
);
const SETUP_AI_PROVIDER: FieldSpec = flag(
    "ai-provider",
    "Provider",
    "Provider name for direct or custom credentials, for example openai.",
    Kind::Text(TextRule::Word),
    "none",
    Advanced,
);
const SETUP_AI_API_KEY_ENV: FieldSpec = flag(
    "ai-api-key-env",
    "API key variable",
    "Name of the environment variable that holds the API key for direct or custom credentials.",
    Kind::Text(TextRule::EnvName),
    "none",
    Advanced,
);
const SETUP_AI_BASE_URL: FieldSpec = flag(
    "ai-base-url",
    "Provider address",
    "Base URL of the provider for direct or custom credentials.",
    Kind::Text(TextRule::Url),
    "the provider's usual address",
    Advanced,
);
const SETUP_AI_CREDENTIAL_HEADER: FieldSpec = flag(
    "ai-credential-header",
    "Auth header",
    "Header that carries the key for custom credentials: name, name:bearer or name:raw.",
    Kind::Text(TextRule::CredentialHeader),
    "none",
    Advanced,
);
const SETUP_HEADLESS: FieldSpec = flag(
    "headless",
    "No questions",
    "Never ask questions or open a browser login (always on when there is no terminal).",
    Kind::Toggle,
    "off",
    Advanced,
);
const SETUP_YES: FieldSpec = flag(
    "yes",
    "Accept defaults",
    "Accept the standard answers without asking, including creating a dedicated Vercel project.",
    Kind::Toggle,
    "off",
    Advanced,
);
const SETUP_VERCEL_TEAM_ID: FieldSpec = flag(
    "vercel-team-id",
    "Vercel team id",
    "Vercel team to use, instead of choosing it in a prompt.",
    Kind::Text(TextRule::Word),
    "ask, or the linked team",
    Advanced,
);
const SETUP_VERCEL_PROJECT_ID: FieldSpec = flag(
    "vercel-project-id",
    "Vercel project id",
    "Vercel project to use, instead of choosing it in a prompt.",
    Kind::Text(TextRule::Word),
    "ask, or the linked project",
    Advanced,
);
const SETUP_VERCEL_PROJECT_NAME: FieldSpec = flag(
    "vercel-project-name",
    "Vercel project name",
    "Name for the dedicated Vercel project deepsec creates.",
    Kind::Text(TextRule::Word),
    "derived from the project id",
    Advanced,
);
const SETUP_CONCURRENCY: FieldSpec = flag(
    "concurrency",
    "Batches in parallel",
    "How many AI processing batches run at once.",
    POSITIVE,
    "CPU cores minus 1",
    Common,
);
const SETUP_THROUGH: FieldSpec = flag(
    "through",
    "Stop after",
    "Stop after this phase: install, login, threat-model, coverage or process.",
    // parseSetupThrough, 85791-85796
    Kind::Choice(&["install", "login", "threat-model", "coverage", "process"]),
    "run every phase",
    Common,
);
const SETUP_MAX_COST_USD: FieldSpec = flag(
    "max-cost-usd",
    "Spending limit (USD)",
    "Stop AI processing once it has cost about this many US dollars; you can resume later.",
    Kind::Usd,
    "no limit",
    Common,
);
const SETUP_MAX_DURATION: FieldSpec = flag(
    "max-duration",
    "Time limit",
    "Stop setup after this long, for example 30m or 2h; you can resume later.",
    Kind::Duration,
    "no limit",
    Common,
);
const SETUP_NO_TUI: FieldSpec = flag(
    "no-tui",
    "Plain line output",
    "Print plain lines instead of deepsec's full-screen dashboard.",
    Kind::Toggle,
    "off (dashboard when in a terminal)",
    Advanced,
);
const SETUP_OUTPUT: FieldSpec = flag(
    "output",
    "Output format",
    "human for people; json or jsonl for programs.",
    // parseSetupOutputMode, 74571-74580
    Kind::Choice(&["human", "json", "jsonl"]),
    "human",
    Advanced,
);

/// Fields that only matter for the model route (85394-85411).
const ROUTE_DETAIL_RULES: [Rule; 6] = [
    // gateway and local routes return before reading the provider, key,
    // URL or header (85394-85395), so these would be silently ignored.
    Rule::Needs {
        field: "ai-provider",
        when: Cond::Set("ai-provider"),
        needs: Cond::In("model-auth", &["direct", "custom"]),
        why: "Provider is used only with credential route direct or custom; set the route or clear Provider.",
    },
    Rule::Needs {
        field: "ai-api-key-env",
        when: Cond::Set("ai-api-key-env"),
        needs: Cond::In("model-auth", &["direct", "custom"]),
        why: "API key variable is used only with credential route direct or custom; set the route or clear it.",
    },
    Rule::Needs {
        field: "ai-base-url",
        when: Cond::Set("ai-base-url"),
        needs: Cond::In("model-auth", &["direct", "custom"]),
        why: "Provider address is used only with credential route direct or custom; set the route or clear it.",
    },
    // The direct route does not read the credential header (85398-85404).
    Rule::Needs {
        field: "ai-credential-header",
        when: Cond::Set("ai-credential-header"),
        needs: Cond::Is("model-auth", "custom"),
        why: "Auth header is used only with credential route custom; set the route or clear it.",
    },
    // --agent is always pi, so deepsec has no default provider (85396-85397:
    // "--model-auth <mode> requires --ai-provider").
    Rule::Needs {
        field: "ai-provider",
        when: Cond::In("model-auth", &["direct", "custom"]),
        needs: Cond::Set("ai-provider"),
        why: "Credential route direct or custom needs a Provider, for example openai.",
    },
    // "--model-auth custom requires --ai-api-key-env, --ai-base-url, and
    // --ai-credential-header" (85405-85408).
    Rule::Needs {
        field: "model-auth",
        when: Cond::Is("model-auth", "custom"),
        needs: Cond::AllSet(&["ai-api-key-env", "ai-base-url", "ai-credential-header"]),
        why: "Credential route custom needs API key variable, Provider address and Auth header.",
    },
];

// ---------------------------------------------------------------- init

const INIT_FIELDS: &[FieldSpec] = &[
    flag(
        "id",
        "Project id",
        "Name for the first project; letters, digits, '.', '_' or '-'.",
        Kind::Text(TextRule::ProjectId),
        "the code folder's name",
        Common,
    ),
    flag(
        "force",
        "Use a non-empty folder",
        "Allow writing into a workspace folder that already has files in it.",
        Kind::Toggle,
        "off",
        Advanced,
    ),
    flag(
        "plan",
        "Only show the plan",
        "Print what setup would do, as JSON, without writing files or running anything.",
        Kind::Toggle,
        "off",
        Common,
    ),
    flag(
        "scaffold-only",
        "Only create files",
        "Create the workspace files and stop: no install, login, scan or AI processing.",
        Kind::Toggle,
        "off",
        Common,
    ),
    SETUP_SKIP_INSTALL,
    SETUP_PACKAGE_MANAGER,
    SETUP_MODEL_PROFILE,
    SETUP_MODEL_AUTH,
    SETUP_AI_PROVIDER,
    SETUP_AI_API_KEY_ENV,
    SETUP_AI_BASE_URL,
    SETUP_AI_CREDENTIAL_HEADER,
    SETUP_HEADLESS,
    SETUP_YES,
    SETUP_VERCEL_TEAM_ID,
    SETUP_VERCEL_PROJECT_ID,
    SETUP_VERCEL_PROJECT_NAME,
    SETUP_CONCURRENCY,
    SETUP_THROUGH,
    SETUP_MAX_COST_USD,
    SETUP_MAX_DURATION,
    SETUP_NO_TUI,
    SETUP_OUTPUT,
    FieldSpec {
        id: "arg:workspace",
        arg: Arg::Positional,
        label: "Workspace folder",
        help: "Folder to create for deepsec's files and results.",
        kind: Kind::Path,
        default: ".deepsec",
        level: Advanced,
        required: false,
        suggestions: &[],
    },
    FieldSpec {
        id: "arg:target-root",
        arg: Arg::Positional,
        label: "Code folder",
        help: "Folder with the code to scan.",
        kind: Kind::Path,
        default: "the current folder",
        level: Common,
        required: false,
        suggestions: &[],
    },
];

const INIT_RULES: &[Rule] = &[
    ROUTE_DETAIL_RULES[0],
    ROUTE_DETAIL_RULES[1],
    ROUTE_DETAIL_RULES[2],
    ROUTE_DETAIL_RULES[3],
    ROUTE_DETAIL_RULES[4],
    ROUTE_DETAIL_RULES[5],
    // --plan prints the plan and returns before scaffolding or running
    // setup (initCommand, 77911-77931).
    Rule::AtMostOne {
        fields: &["plan", "scaffold-only"],
        why: "Choose either Only show the plan or Only create files, not both.",
    },
    Rule::Conflicts {
        field: "plan",
        with: Cond::AnySet(&[
            "force",
            "skip-install",
            "headless",
            "concurrency",
            "through",
            "max-cost-usd",
            "max-duration",
            "no-tui",
        ]),
        why: "Only show the plan runs nothing, so it ignores install, run and limit settings; clear them or turn the plan off.",
    },
    // Everything that installs, connects or processes sits inside
    // `if (!opts.scaffoldOnly)` (78018-78150).
    Rule::Conflicts {
        field: "scaffold-only",
        with: Cond::AnySet(&[
            "skip-install",
            "package-manager",
            "model-profile",
            "model-auth",
            "ai-provider",
            "ai-api-key-env",
            "ai-base-url",
            "ai-credential-header",
            "headless",
            "yes",
            "vercel-team-id",
            "vercel-project-id",
            "vercel-project-name",
            "concurrency",
            "through",
            "max-cost-usd",
            "max-duration",
            "no-tui",
            "output",
        ]),
        why: "Only create files skips install, login and processing, so those settings would be ignored; clear them or turn it off.",
    },
    Rule::Conflicts {
        field: "scaffold-only",
        with: Cond::ModelChosen,
        why: "Only create files does not use a model; choose no model or turn it off.",
    },
    // A profile is consulted only when no model is given (78039, 78068).
    Rule::Conflicts {
        field: "model-profile",
        with: Cond::ModelChosen,
        why: "Model profile is ignored when you choose a model; clear one of them.",
    },
];

const INIT: CommandSpec = CommandSpec {
    id: CommandId::Init,
    name: "init",
    summary: "Create a deepsec workspace for your code and run the whole first audit.",
    model: ModelUse::Pi,
    costs_money: true,
    needs_workspace: false,
    takes_over_terminal: true,
    fields: INIT_FIELDS,
    rules: INIT_RULES,
    warning: None,
};

// ---------------------------------------------------------------- setup

const SETUP_FIELDS: &[FieldSpec] = &[
    PROJECT_ID,
    flag(
        "root",
        "Code folder override",
        "Read the code from this folder instead of the one in the workspace settings.",
        Kind::Path,
        "the configured folder",
        Advanced,
    ),
    flag(
        "status",
        "Only show progress",
        "Print which setup steps are done, as JSON, without running anything.",
        Kind::Toggle,
        "off",
        Common,
    ),
    SETUP_SKIP_INSTALL,
    SETUP_PACKAGE_MANAGER,
    SETUP_MODEL_PROFILE,
    SETUP_MODEL_AUTH,
    SETUP_AI_PROVIDER,
    SETUP_AI_API_KEY_ENV,
    SETUP_AI_BASE_URL,
    SETUP_AI_CREDENTIAL_HEADER,
    SETUP_HEADLESS,
    SETUP_YES,
    SETUP_VERCEL_TEAM_ID,
    SETUP_VERCEL_PROJECT_ID,
    SETUP_VERCEL_PROJECT_NAME,
    SETUP_CONCURRENCY,
    SETUP_THROUGH,
    SETUP_MAX_COST_USD,
    SETUP_MAX_DURATION,
    SETUP_NO_TUI,
    SETUP_OUTPUT,
];

const SETUP_RULES: &[Rule] = &[
    ROUTE_DETAIL_RULES[0],
    ROUTE_DETAIL_RULES[1],
    ROUTE_DETAIL_RULES[2],
    ROUTE_DETAIL_RULES[3],
    ROUTE_DETAIL_RULES[4],
    ROUTE_DETAIL_RULES[5],
    // --status prints the status and returns before anything runs
    // (setupCommand, 85512-85520); only project-id, root and output count.
    Rule::Conflicts {
        field: "status",
        with: Cond::AnySet(&[
            "skip-install",
            "package-manager",
            "model-profile",
            "model-auth",
            "ai-provider",
            "ai-api-key-env",
            "ai-base-url",
            "ai-credential-header",
            "headless",
            "yes",
            "vercel-team-id",
            "vercel-project-id",
            "vercel-project-name",
            "concurrency",
            "through",
            "max-cost-usd",
            "max-duration",
            "no-tui",
        ]),
        why: "Only show progress runs nothing, so it ignores the other settings; clear them or turn it off.",
    },
    Rule::Conflicts {
        field: "status",
        with: Cond::ModelChosen,
        why: "Only show progress does not use a model; choose no model or turn it off.",
    },
    Rule::Conflicts {
        field: "status",
        with: Cond::ThinkingChosen,
        why: "Only show progress does not use a thinking level; keep the default or turn it off.",
    },
    // `if (!model && (profile || ...))` (85486): a profile is ignored when a
    // model is given.
    Rule::Conflicts {
        field: "model-profile",
        with: Cond::ModelChosen,
        why: "Model profile is ignored when you choose a model; clear one of them.",
    },
];

const SETUP: CommandSpec = CommandSpec {
    id: CommandId::Setup,
    name: "setup",
    summary: "Continue or repair the first-time setup of a workspace project.",
    model: ModelUse::Pi,
    costs_money: true,
    needs_workspace: true,
    takes_over_terminal: true,
    fields: SETUP_FIELDS,
    rules: SETUP_RULES,
    warning: None,
};

// ---------------------------------------------------------------- init-project

const INIT_PROJECT: CommandSpec = CommandSpec {
    id: CommandId::InitProject,
    name: "init-project",
    summary: "Add another code folder as a new project to this workspace.",
    model: ModelUse::None,
    costs_money: false,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[
        flag(
            "id",
            "Project id",
            "Name for the new project; letters, digits, '.', '_' or '-'.",
            Kind::Text(TextRule::ProjectId),
            "the code folder's name",
            Common,
        ),
        flag(
            "force",
            "Replace existing",
            "Overwrite a project that already has this id.",
            Kind::Toggle,
            "off",
            Advanced,
        ),
        FieldSpec {
            id: "arg:target-root",
            arg: Arg::Positional,
            label: "Code folder",
            help: "Folder with the code of the new project.",
            kind: Kind::Path,
            default: "none (required)",
            level: Common,
            required: true,
            suggestions: &[],
        },
    ],
    rules: &[],
    warning: None,
};

// ---------------------------------------------------------------- scan

const SCAN: CommandSpec = CommandSpec {
    id: CommandId::Scan,
    name: "scan",
    summary: "Search the code with fast patterns for places worth a closer look (no AI).",
    model: ModelUse::None,
    costs_money: false,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[
        PROJECT_ID,
        ROOT,
        flag(
            "matchers",
            "Only these matchers",
            "Comma-separated matcher names to run, for example auth-bypass,xss.",
            Kind::List(ListItem::Slug),
            "all matchers",
            Advanced,
        ),
    ],
    rules: &[],
    warning: None,
};

// ---------------------------------------------------------------- process

/// The direct-mode inputs: any of them switches process to direct mode
/// (processCommand, 79148).
const DIRECT_INPUTS: &[&str] = &["diff", "diff-staged", "diff-working", "files", "files-from"];

/// Whether the values choose the files to read (direct mode of process).
pub fn files_chosen(values: &super::Values) -> bool {
    DIRECT_INPUTS.iter().any(|f| values.contains_key(*f))
}

/// Whether deepsec ignores this field of cmd once the files to read are
/// chosen: the command's rules forbid it with a file choice (process:
/// limit, filter and the rest not passed to process2, 79318-79329).
pub fn ignored_with_chosen_files(cmd: CommandId, field: &str) -> bool {
    cmd.spec().rules.iter().any(|r| {
        matches!(r, Rule::Conflicts { field: f, with: Cond::AnySet(ids), .. }
            if *f == field && ids.contains(&"files-from"))
    })
}

const PROCESS_FIELDS: &[FieldSpec] = &[
    PROJECT_ID,
    flag(
        "run-id",
        "Resume run with id",
        "Continues an unfinished run with this id. deepsec-tui never fills it in; running the run again from Past runs is usually better.",
        Kind::Text(TextRule::Word),
        "start a new run",
        Advanced,
    ),
    PI_AI_PROVIDER,
    PI_AI_BASE_URL,
    PI_AI_API_KEY_ENV,
    PI_AI_HEADER,
    MAX_TURNS,
    flag(
        "reinvestigate",
        "Redo finished files",
        "A wave is one earlier re-investigation pass. space redoes every file; a wave number N skips files already done in wave N.",
        // value check: 79172-79180 ("must be a positive integer")
        Kind::OptionalInteger {
            min: 1,
            max: super::fields::MAX_SAFE_INTEGER,
        },
        "off",
        Advanced,
    ),
    flag(
        "limit",
        "Most files to investigate",
        "Stops after this many files. A lower number makes a cheaper run.",
        POSITIVE,
        "all files",
        Common,
    ),
    AI_CONCURRENCY,
    flag(
        "filter",
        "Only paths starting with",
        "A path prefix such as src/api/. Files outside it are skipped.",
        Kind::Text(TextRule::Plain),
        "all paths",
        Common,
    ),
    BATCH_SIZE,
    flag(
        "root",
        "Project folder override",
        "Reads the code from another checkout. Rarely needed.",
        Kind::Path,
        "from project.json",
        Advanced,
    ),
    MANIFEST,
    flag(
        "only-slugs",
        "Only these vulnerability types",
        "Types are names such as xss or sql-injection; separate them with commas.",
        Kind::List(ListItem::Slug),
        "all types",
        Advanced,
    ),
    flag(
        "skip-slugs",
        "Skip these vulnerability types",
        "Skips a file when all of its candidate types are in this list.",
        Kind::List(ListItem::Slug),
        "none",
        Advanced,
    ),
    FieldSpec {
        suggestions: &["HEAD~1", "origin/main", "main", "HEAD~1..HEAD"],
        ..flag(
            "diff",
            "Git ref",
            // git diff --name-only --diff-filter=AMRC <ref> in the project
            // root (resolveFiles, 78853-78855): the ref against the working
            // folder, so uncommitted edits count and untracked files do not.
            "Files that differ between this ref and your working folder, uncommitted edits included; new untracked files are not. Example: origin/main.",
            Kind::Text(TextRule::GitRef),
            "all waiting files",
            Common,
        )
    },
    flag(
        "diff-staged",
        "Staged changes (git index)",
        // git diff --name-only --diff-filter=AMRC --cached (78856-78858)
        // names the files; the scan and the AI then read each one from the
        // working folder (scanFiles reads the path on disk, 66786).
        "Files whose staged version differs from HEAD. The AI reads them as they are in your working folder, unstaged edits included.",
        Kind::Toggle,
        "off",
        Common,
    ),
    flag(
        "diff-working",
        "Unstaged and untracked files",
        // git diff --name-only --diff-filter=AMRC (working folder against
        // the index) plus git ls-files --others --exclude-standard
        // (78859-78863): changes that are only staged are left out.
        "Files with unstaged edits, and new untracked files. Changes you already staged are not included.",
        Kind::Toggle,
        "off",
        Common,
    ),
    flag(
        "files",
        "Paths",
        "Comma-separated paths, relative to the project root.",
        Kind::List(ListItem::Path),
        "all waiting files",
        Advanced,
    ),
    flag(
        "files-from",
        "List file",
        "A text file with one path per line.",
        Kind::Path,
        "all waiting files",
        Advanced,
    ),
    flag(
        "no-ignore",
        "Include test and build files",
        "Changed-files choices skip tests, dist and similar folders. Turn on to include them.",
        Kind::Toggle,
        "off",
        Advanced,
    ),
    flag(
        "comment-out",
        "Write PR comment to",
        "Writes a pull-request comment in markdown to this file, only when there are findings.",
        Kind::Path,
        "none",
        Advanced,
    ),
];

/// An option of a group; empty is the sub-field error text.
const fn option(
    field: &'static str,
    label: &'static str,
    short: &'static str,
    empty: &'static str,
) -> GroupOption {
    GroupOption {
        field,
        value: None,
        label,
        short,
        empty,
    }
}

/// process 'Files to investigate' (DESIGN.md §8.4, §9): all waiting files,
/// or exactly one direct-mode input.
const FILES_GROUP: Group = Group {
    id: "group:files",
    label: "Files to investigate",
    help: "Which files the AI reads. With a changed-files choice the command exits with code 1 when it finds something, so scripts can stop on it.",
    default: option(
        "",
        "All files waiting for investigation",
        "All waiting files",
        "",
    ),
    options: &[
        option(
            "diff",
            "Files changed since a git ref",
            "Changed since a ref",
            "Enter a git ref, such as origin/main or HEAD~3.",
        ),
        option(
            "diff-staged",
            "Staged changes (git index)",
            "Staged changes",
            "",
        ),
        option(
            "diff-working",
            "Unstaged and untracked files",
            "Unstaged files",
            "",
        ),
        option(
            "files",
            "Only these files",
            "Only these files",
            "Enter at least one path.",
        ),
        option(
            "files-from",
            "Files listed in a text file",
            "Files from a list",
            "Enter the path of the list file.",
        ),
    ],
    why: "Choose only one of the ways to pick files to investigate.",
};

const PROCESS_RULES: &[Rule] = &[
    // "Conflicting file sources: ... Pick exactly one." (79247-79258)
    Rule::OneOf(&FILES_GROUP),
    // noIgnore is read only by resolveFiles in direct mode (79291).
    Rule::Needs {
        field: "no-ignore",
        when: Cond::Set("no-ignore"),
        needs: Cond::AnySet(DIRECT_INPUTS),
        why: "Include test and build files works only with a changed-files choice.",
    },
    // commentOut is written only in direct mode (79355).
    Rule::Needs {
        field: "comment-out",
        when: Cond::Set("comment-out"),
        needs: Cond::AnySet(DIRECT_INPUTS),
        why: "Write PR comment to works only with a changed-files choice.",
    },
    // Ignored in direct mode: reinvestigate (warning 79260), manifest
    // (warning 79265); limit, filter, only-slugs, skip-slugs are not passed
    // to process2 in direct mode (79318-79329).
    Rule::Conflicts {
        field: "reinvestigate",
        with: Cond::AnySet(DIRECT_INPUTS),
        why: "Redo finished files is ignored with a changed-files choice; clear one of them.",
    },
    Rule::Conflicts {
        field: "manifest",
        with: Cond::AnySet(DIRECT_INPUTS),
        why: "File list (JSON) is ignored with a changed-files choice; clear one of them.",
    },
    Rule::Conflicts {
        field: "limit",
        with: Cond::AnySet(DIRECT_INPUTS),
        why: "Most files to investigate is ignored with a changed-files choice; clear one of them.",
    },
    Rule::Conflicts {
        field: "filter",
        with: Cond::AnySet(DIRECT_INPUTS),
        why: "Only paths starting with is ignored with a changed-files choice; clear one of them.",
    },
    Rule::Conflicts {
        field: "only-slugs",
        with: Cond::AnySet(DIRECT_INPUTS),
        why: "Only these vulnerability types is ignored with a changed-files choice; clear one of them.",
    },
    Rule::Conflicts {
        field: "skip-slugs",
        with: Cond::AnySet(DIRECT_INPUTS),
        why: "Skip these vulnerability types is ignored with a changed-files choice; clear one of them.",
    },
    // Not a rule here: Pi provider overrides need a provider (73836), but
    // with --agent pi the model always resolves to provider/id (the Pi
    // default is zai/glm-5.2), so the condition always holds.
];

const PROCESS: CommandSpec = CommandSpec {
    id: CommandId::Process,
    name: "process",
    summary: "Have the AI investigate the candidate spots and record real findings.",
    model: ModelUse::Pi,
    costs_money: true,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: PROCESS_FIELDS,
    rules: PROCESS_RULES,
    warning: None,
};

// ---------------------------------------------------------------- report

const REPORT: CommandSpec = CommandSpec {
    id: CommandId::Report,
    name: "report",
    summary: "Write a markdown and JSON report of the current results.",
    model: ModelUse::None,
    costs_money: false,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[
        PROJECT_ID,
        flag(
            "run-id",
            "Only this run",
            "Report only the results of this run id.",
            Kind::Text(TextRule::Word),
            "all runs",
            Advanced,
        ),
    ],
    rules: &[],
    warning: None,
};

// ---------------------------------------------------------------- revalidate

const REVALIDATE: CommandSpec = CommandSpec {
    id: CommandId::Revalidate,
    name: "revalidate",
    summary: "Have the AI re-check existing findings and mark false alarms.",
    model: ModelUse::Pi,
    costs_money: true,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[
        PROJECT_ID,
        flag(
            "run-id",
            "Resume run",
            "Id of an earlier re-check run to continue.",
            Kind::Text(TextRule::Word),
            "start a new run",
            Advanced,
        ),
        PI_AI_PROVIDER,
        PI_AI_BASE_URL,
        PI_AI_API_KEY_ENV,
        PI_AI_HEADER,
        MAX_TURNS,
        flag(
            "min-severity",
            "Lowest severity",
            "Only re-check findings at this severity or worse (list is worst first).",
            Kind::Choice(SEVERITIES_REVALIDATE),
            "all severities",
            Common,
        ),
        flag(
            "force",
            "Re-check done ones",
            "Also re-check findings that were already re-checked.",
            Kind::Toggle,
            "off",
            Common,
        ),
        flag(
            "limit",
            "Most files to re-check",
            // cli.mjs 73146-73148: the limit cuts the list of files; every
            // matching finding of a kept file goes in (real run: --limit 2
            // sent all 6 findings of one file as one batch).
            "Counts files, not findings: re-checks every matching finding in at most this many files.",
            POSITIVE,
            "all files",
            Common,
        ),
        AI_CONCURRENCY,
        BATCH_SIZE,
        flag(
            "filter",
            "Only paths starting with",
            "A path prefix such as src/api/. Files outside it are skipped.",
            Kind::Text(TextRule::Plain),
            "all paths",
            Common,
        ),
        flag(
            "root",
            "Code folder override",
            "Read the code from this folder instead of the one in project.json (rarely needed).",
            Kind::Path,
            "the registered folder",
            Advanced,
        ),
        MANIFEST,
        ONLY_SLUGS,
        flag(
            "skip-slugs",
            "Skip these vulnerability types",
            "Skips findings with any of these comma-separated types.",
            Kind::List(ListItem::Slug),
            "none",
            Advanced,
        ),
    ],
    rules: &[],
    warning: None,
};

// ---------------------------------------------------------------- enrich

const ENRICH: CommandSpec = CommandSpec {
    id: CommandId::Enrich,
    name: "enrich",
    summary: "Add git history and code-owner details to files with findings.",
    model: ModelUse::None,
    costs_money: false,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[
        PROJECT_ID,
        flag(
            "filter",
            "Only paths starting with",
            "A path prefix such as src/api/.",
            Kind::Text(TextRule::Plain),
            "all paths",
            Common,
        ),
        flag(
            "min-severity",
            "Lowest severity",
            "Only files with a finding at this severity or above.",
            Kind::Choice(SEVERITIES_RANKED_HIGH_BUG_FIRST),
            "any severity",
            Common,
        ),
        flag(
            "force",
            "Enrich finished files again",
            "Redoes files that already have git history.",
            Kind::Toggle,
            "off",
            Common,
        ),
        flag(
            "concurrency",
            "Owner lookups in parallel",
            "Parallel requests to the ownership lookup.",
            POSITIVE,
            "CPU cores minus 1",
            Advanced,
        ),
    ],
    rules: &[],
    // enrichCommand calls commitAndPushData after enriching (74131 ->
    // 73980-74035): git add -A, git commit, git pull --rebase, git push.
    warning: Some(
        "When it finishes, enrich commits everything in the workspace's data folder with git and pushes it to the remote (git add -A, commit, pull --rebase, push).",
    ),
};

// ---------------------------------------------------------------- triage

const TRIAGE: CommandSpec = CommandSpec {
    id: CommandId::Triage,
    name: "triage",
    summary: "Have an AI sort findings into P0, P1, P2 or skip, without reading the code.",
    // triage always runs on the Claude Agent SDK (triageCommand 85697-85698,
    // query2 in triage 72495-72502). It takes no --agent and no
    // --thinking-level, and its --model is a Claude model name, so it is a
    // form field, not the Pi model step.
    model: ModelUse::None,
    costs_money: true,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[
        PROJECT_ID,
        flag(
            "severity",
            "Severity",
            "Which severity of findings to sort (exactly this one).",
            Kind::Choice(SEVERITIES_TRIAGE),
            "MEDIUM",
            Common,
        ),
        flag(
            "model",
            "Claude model",
            "Claude model name, for example claude-sonnet-4-6. Triage always uses Claude (Anthropic login or key), not Pi.",
            Kind::Text(TextRule::Word),
            "claude-sonnet-4-6",
            Common,
        ),
        flag(
            "force",
            "Redo sorted ones",
            "Also sort findings that were already sorted.",
            Kind::Toggle,
            "off",
            Common,
        ),
        flag(
            "limit",
            "Finding limit",
            "Sort at most this many findings.",
            POSITIVE,
            "all findings",
            Common,
        ),
        flag(
            "concurrency",
            "Batches in parallel",
            "How many triage batches run at once.",
            POSITIVE,
            "CPU cores minus 1",
            Advanced,
        ),
    ],
    rules: &[],
    warning: None,
};

// ---------------------------------------------------------------- status

const STATUS: CommandSpec = CommandSpec {
    id: CommandId::Status,
    name: "status",
    summary: "Show how far scanning and processing have got for a project.",
    model: ModelUse::None,
    costs_money: false,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[PROJECT_ID],
    rules: &[],
    warning: None,
};

// ---------------------------------------------------------------- export

/// export 'Format' (DESIGN.md §8.4, §9).
const FORMAT_GROUP: Group = Group {
    id: "group:format",
    label: "Format",
    help: "One JSON file, or a folder with one markdown file per finding.",
    default: option("", "One JSON file", "One JSON file", ""),
    options: &[GroupOption {
        value: Some("md-dir"),
        ..option(
            "format",
            "A folder of markdown files",
            "Markdown folder",
            "",
        )
    }],
    why: "Choose one format.",
};

const EXPORT: CommandSpec = CommandSpec {
    id: CommandId::Export,
    name: "export",
    summary: "Save findings as one JSON file or as a folder of markdown files.",
    model: ModelUse::None,
    costs_money: false,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[
        flag(
            "format",
            "Format",
            "json for one file, md-dir for a folder with one markdown file per finding.",
            // 74359-74362: must be "json" or "md-dir"
            Kind::Choice(&["json", "md-dir"]),
            "json",
            Common,
        ),
        flag(
            "project-id",
            "Projects",
            "Comma-separated project ids to export.",
            Kind::List(ListItem::ProjectId),
            "all projects",
            Common,
        ),
        flag(
            "min-severity",
            "Lowest severity",
            "Leaves out findings below this severity.",
            Kind::Choice(SEVERITIES_RANKED_HIGH_BUG_FIRST),
            "any severity",
            Common,
        ),
        flag(
            "only-severity",
            "Only this severity",
            "Keeps findings of exactly this severity.",
            // 74367-74369: checked against SEVERITY_ORDER3
            Kind::Choice(SEVERITIES_RANKED_HIGH_BUG_FIRST),
            "any severity",
            Advanced,
        ),
        flag(
            "discovered-today",
            "Only found today",
            "Keeps findings whose latest analysis ran today, local time.",
            Kind::Toggle,
            "off",
            Advanced,
        ),
        flag(
            "since",
            "Only found on or after",
            "An ISO date or time, such as 2026-11-01.",
            Kind::Timestamp,
            "any date",
            Advanced,
        ),
        flag(
            "only-true-positive",
            "Only confirmed true positives",
            "Keeps only findings that revalidate confirmed.",
            Kind::Toggle,
            "off",
            Common,
        ),
        flag(
            "include-resolved",
            "Include resolved findings",
            "Resolved means fixed, false positive or accepted risk. They are left out unless this is on.",
            Kind::Toggle,
            "off",
            Common,
        ),
        flag(
            "only-slugs",
            "Only these vulnerability types",
            "Types are names such as xss or sql-injection; separate them with commas.",
            Kind::List(ListItem::Slug),
            "all types",
            Advanced,
        ),
        flag(
            "skip-slugs",
            "Skip these vulnerability types",
            "Comma-separated types to leave out.",
            Kind::List(ListItem::Slug),
            "none",
            Advanced,
        ),
        flag(
            "require-owner",
            "Only findings with an owner",
            "Leaves out findings with no assignee and no team.",
            Kind::Toggle,
            "off",
            Advanced,
        ),
        flag(
            "only-agent",
            "Only from agent",
            "Keeps findings that this agent backend produced.",
            // resolveAgentType (74142): codex, claude (claude-agent-sdk) or pi
            Kind::Choice(&["pi", "codex", "claude"]),
            "any agent",
            Advanced,
        ),
        flag(
            "only-marker",
            "Only from wave",
            "Keeps findings from this re-investigation wave number.",
            // 74443-74446 accepts any finite number, but markers are the
            // positive integers that --reinvestigate takes (79172-79180),
            // so other numbers can never match.
            POSITIVE,
            "any wave",
            Advanced,
        ),
        flag(
            "out",
            "Save to",
            "A file name for JSON, a folder for markdown files.",
            Kind::Path,
            "show in the run log",
            Common,
        ),
    ],
    rules: &[
        // json is deepsec's default (74359-74362): the group's default sends
        // no flag.
        Rule::OneOf(&FORMAT_GROUP),
        // "--format md-dir requires --out <dir>" (74363-74365)
        Rule::Needs {
            field: "out",
            when: Cond::Is("format", "md-dir"),
            needs: Cond::Set("out"),
            why: "A folder of markdown files needs a folder in Save to.",
        },
        // `if (opts.discoveredToday) ... else if (opts.since)` (74374-74381):
        // since would be silently ignored.
        Rule::AtMostOne {
            fields: &["discovered-today", "since"],
            why: "Choose either Only found today or Only found on or after, not both.",
        },
    ],
    warning: None,
};

// ---------------------------------------------------------------- metrics

const METRICS: CommandSpec = CommandSpec {
    id: CommandId::Metrics,
    name: "metrics",
    summary: "Count findings by severity for one project or all projects.",
    model: ModelUse::None,
    costs_money: false,
    needs_workspace: true,
    takes_over_terminal: false,
    fields: &[
        flag(
            "project-id",
            "Project",
            "Count only this project.",
            Kind::Text(TextRule::ProjectId),
            "all projects",
            Common,
        ),
        flag(
            "min-severity",
            "Lowest severity",
            "Count only findings at this severity or worse.",
            Kind::Choice(SEVERITIES_HELP_ORDER),
            "LOW (everything)",
            Common,
        ),
    ],
    rules: &[],
    warning: None,
};
