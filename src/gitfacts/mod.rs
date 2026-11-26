//! Git facts about a project folder, read without letting the repository
//! start programs. No UI.
//!
//! [Reader::read] answers, for a project root folder: is it in a git work
//! tree, where the top is and where the project sits in it; the current
//! branch, its upstream and the counts ahead and behind; the default branch of
//! `origin` (from `refs/remotes/origin/HEAD`) with the merge base and counts;
//! and five file sets (staged, unstaged, untracked, changed in commits ahead
//! of the upstream, changed on this branch since the merge base with the
//! default branch). Every fact is its own [Fact]: a failing command turns that
//! fact into [NotAvailable] with the reason and never fails the reading.
//!
//! **Raw text.** Paths, ref names and git's messages are returned raw, as
//! bytes git printed (paths and refs as `PathBuf`/`OsString`, messages
//! lossy UTF-8). They may hold control characters, newlines and invalid
//! UTF-8. The caller cleans them for display (`crate::ui::clean`).
//!
//! **Trust.** Git's own documentation (git(1), SECURITY) says that running git
//! in a repository you do not trust is unsafe. This reader narrows what git
//! can do (below) but is no sandbox: the caller runs it only for a project
//! the user trusted (`crate::trust`). Git hints are off otherwise.
//!
//! # How git is run (runner.rs)
//!
//! - The program is looked up once, in the absolute entries of PATH only, and
//!   its version checked: 2.45 or newer ([MIN_VERSION]; the first git with
//!   `--no-lazy-fetch`), and `git --no-lazy-fetch version` must succeed on
//!   that very program. An older git gives one line, "git hints need git
//!   2.45 or newer (found …)", and no fact.
//! - The environment is cleared and rebuilt: HOME, XDG_CONFIG_HOME, PATH
//!   without relative entries, `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`,
//!   `GIT_OPTIONAL_LOCKS=0`, `GIT_NO_LAZY_FETCH=1`, an empty
//!   `GIT_ALLOW_PROTOCOL` (no transport at all), `GIT_PROTOCOL_FROM_USER=0`,
//!   `GIT_NO_REPLACE_OBJECTS=1`. No inherited GIT_* variable reaches git.
//! - Every command gets `--no-pager --no-optional-locks --no-replace-objects
//!   --no-lazy-fetch`
//!   and, as command-line configuration (it beats the repository's), an empty
//!   `core.fsmonitor`, `core.hooksPath=/dev/null`, `core.untrackedCache=false`,
//!   `protocol.allow=never`, an empty `credential.helper`,
//!   `submodule.recurse=false`, `log.showSignature=false`, `gc.auto=0`,
//!   `maintenance.auto=false`.
//! - Filter drivers, neutralised in two steps (the method the plan review
//!   verified): first `git config -z --name-only --get-regexp ^(filter|hook)\.`
//!   lists every driver and configured hook defined in any scope, includes
//!   followed (reading config runs nothing); then every later command gets
//!   `filter.<d>.clean`, `.smudge`, `.process` empty and
//!   `filter.<d>.required=false` for each driver d, and `hook.<h>.event` empty
//!   and `hook.<h>.enabled=false` for each configured hook h (no command used
//!   fires a hook event; this is a second line). The overrides go through
//!   `GIT_CONFIG_KEY_n`/`VALUE_n`, so a name with `=` or spaces is passed
//!   exactly.
//! - stdin is /dev/null, stdout and stderr are pipes (so no pager and no
//!   terminal prompt), stdout is capped ([Options::max_output]), each command
//!   has a timeout and the whole reading a budget; at the end of every command
//!   its process group is killed. A descendant that left the group (setsid)
//!   is not killed; its pipes are waited for at most a short grace, then the
//!   command fails ([GitError::PipeHeldOpen]) and the reading moves on.
//!
//! # Which repository, and when
//!
//! [Reader::read_granted] takes the saved trust grant (`crate::trust::TrustEntry`):
//! the project folder and the repository identity the user granted. Before
//! git runs, the repository found on disk must be the granted one; then the
//! first commands ask git for its work tree, git folder and common folder,
//! and each must be the granted one (path, device, inode, creation time),
//! else nothing else is read ([NotAvailable::NotTheTrustedRepository], naming
//! the part that differs). The repository on disk is compared with the
//! grant again before every later command; a difference stops the
//! reading there and returns only the refusal.
//!
//! # Stopping a reading ([Cancel])
//!
//! Every reading takes a cancel signal. It is asked before each command
//! (with the caller's own check: the app asks whether the trust store
//! still holds this very grant), and the runner polls it while a command
//! runs: once given, the running command's process group is killed and no
//! command starts after it. A stopped reading answers
//! [NotAvailable::Cancelled] for every fact; nothing it read is returned.
//! What remains: a command that started before the signal or the change
//! ran in full or in part; a folder swapped while one command runs is seen
//! at the next command or by the end-of-reading comparison below, not
//! during that command; trust withdrawn by another program is seen at the
//! next command (the app's own "off" gives the signal at once).
//!
//! The facts come from many commands, not one snapshot. The repository's
//! identity and the status data of HEAD, the index, packed-refs and the
//! branch ref are compared before and after a reading, and at its end the
//! refs the facts came from are read again through git (HEAD's branch and
//! commit, the upstream's name and commit, origin's default branch and its
//! commit), so a ref change is seen whatever the ref backend (reftable
//! too); a ref that cannot be read again counts as a change. A change
//! reads again once, and a second change gives
//! [NotAvailable::ChangedDuringRead] for every fact. Work tree files are
//! read live and are not covered: a file edited during the reading may show
//! in its old or new state. Configuration (the filter and hook inventory)
//! is read at the start and again at the end; a difference reads again,
//! as a ref change does. A driver configured in the middle of a reading
//! is not neutralised for the commands between its creation and the end
//! (the second reading neutralises it; the first one's facts are dropped).
//! The inventory is bounded (1,000 drivers and hooks, 64 KiB of names);
//! a larger one refuses the reading.
//!
//! # Read-only
//!
//! A full reading leaves every file under the git folder byte-identical,
//! with the same times (tested on a repository with a split index, an
//! untracked cache and an fsmonitor setting). One thing cannot be read
//! without a write: git refreshes the time of the shared index file of a
//! split index (`core.splitIndex`) on every read of the index
//! (read-cache.c, freshen_shared_index), whatever the lock settings. So
//! in a git folder with a `sharedindex.*` file every command that loads
//! the index is left out: the index facts (staged, unstaged,
//! untracked, tracked) and the two history sets, whose `diff-tree` loads the index
//! too (measured on git 2.56.1) ([NotAvailable::SplitIndex]). Measured
//! clean on a split index: every `rev-parse`, `config`, `symbolic-ref`,
//! `for-each-ref`, `merge-base` and `rev-list --count` of the table below,
//! so refs, merge bases and counts are still read.
//!
//! # The commands, and why each is safe
//!
//! Each runs in the project root with the settings above. None of them starts
//! a program named in the configuration (with fsmonitor off and filter
//! drivers emptied), none passes file contents to a program, none writes to
//! the repository (no index refresh is written, no ref updated; a split
//! index is not read, see above) and none contacts a network (no transport
//! is allowed, lazy fetch is off).
//!
//! | Command | Reads | Why it is safe |
//! |---|---|---|
//! | `version` (once, in the temp dir) | nothing | no repository |
//! | `rev-parse --is-inside-work-tree --is-inside-git-dir --is-bare-repository --is-shallow-repository` | config, HEAD | repository discovery only |
//! | `config -z --name-only --get-regexp ^(filter\|hook)\.` | config files | prints key names only |
//! | `rev-parse --show-toplevel`, `--show-prefix`, `--absolute-git-dir`, `--path-format=absolute --git-common-dir` | discovery | prints paths |
//! | `symbolic-ref -q HEAD`, `symbolic-ref -q refs/remotes/origin/HEAD` | refs | local ref read |
//! | `rev-parse -q --verify --end-of-options <ref>^{commit}` | refs, commits | object lookup |
//! | `for-each-ref --format=%(refname)%00%(upstream) refs/heads/<branch>` | refs, config | no signature or contents atoms |
//! | `config -z --name-only --get-regexp ^remote\.origin\.`, `^remote\.` | config files | key names only (no URL is read) |
//! | `merge-base <oid> <oid>`, `rev-list --left-right --count <oid>...<oid>` | commits | commit graph only; never `log`, so no signature check (gpg) |
//! | `diff-index --cached --raw -z --no-renames --ignore-submodules=all --relative <oid>` | index, trees | no work tree file is read; raw output, so no textconv or external diff |
//! | `ls-files -z --stage` (unborn HEAD only) | index | index only |
//! | `diff-files --raw -z --no-renames --ignore-submodules=all --relative` | index, lstat of work tree files | reads a file only for a racy entry, through built-in conversions; drivers emptied; never enters submodules (measured: without `--ignore-submodules=all` it runs `git status` in a dirty submodule, under that submodule's own config) |
//! | `hash-object -- <paths>` | the listed work tree files | without `-w` it writes nothing; built-in conversions only, drivers emptied |
//! | `ls-files -z --others --exclude-standard` | directories, ignore files | does not read file contents or enter nested repositories |
//! | `ls-files -z --cached` | index | index only (the tracked files, for the app's refresh stamp) |
//! | `diff-tree -r --raw -z --no-renames --ignore-submodules=all --relative <oid> <oid>` | trees | no work tree, raw output |
//! | `worktree list --porcelain -z` ([Reader::worktrees_granted], its own reading) | the worktree records in the shared git folder, HEAD of each | lists and checks folders only; never prunes or repairs (measured on git 2.56.1: every time in the git folder stays the same) |
//!
//! Never used: `status`, `diff` (measured: porcelain `git diff --name-only`
//! writes the refreshed index even with `--no-optional-locks`), `log`, `show`,
//! `fetch`, `pull`, `push`, `remote`, `ls-remote`, `submodule`, and
//! `rev-parse --show-superproject-working-tree` (measured: it runs
//! `git ls-files` in the superproject, a repository the user did not trust).
//!
//! # Unstaged files without an index refresh
//!
//! `diff-files` does not refresh the index, so a file whose stat data changed
//! but whose content did not (touched, copied with a new time) is reported
//! with an unknown work tree object. For each such regular file the reader
//! hashes the work tree file with `hash-object` and drops it when the hash
//! equals the index entry. Symbolic links with stat changes stay listed.
//! With a filter driver emptied, a file stored through that driver (Git LFS)
//! whose stat data changed is hashed raw and so listed as changed.
//!
//! # What the sets mean
//!
//! - staged: index against HEAD (against nothing on an unborn branch).
//! - unstaged: work tree against the index.
//! - untracked: not in the index and not ignored (.gitignore, info/exclude,
//!   core.excludesFile). A nested repository is not listed and not entered.
//! - ahead of upstream: `merge-base(HEAD, upstream)` against HEAD, the
//!   committed changes the upstream does not have; uncommitted changes are not
//!   in it.
//! - since the default base: `merge-base(HEAD, origin's default)` against HEAD,
//!   what a pull request would show; files only the default branch changed
//!   are not in it.
//!
//! Every set lists only files inside the project folder, relative to it
//! (`--relative`, run in the project root). Without rename detection a
//! renamed file is one deleted path (counted in [FileSet::deleted]) and one
//! added path (listed). Submodule entries are never listed.
//!
//! # Shallow clones, bare repositories, detached HEAD, submodules
//!
//! - Bare repository, or a project root inside the git folder or outside the
//!   work tree: every fact is not available with that reason.
//! - Shallow clone: branch and refs are read; merge bases, counts and the two
//!   history sets are not available, because the cut history can hide the real
//!   merge base and would make a count look exact when it is not.
//! - Detached HEAD: no branch and no upstream; the default branch facts are
//!   still read (they compare HEAD).
//! - Unborn branch: staged and untracked work; nothing that needs a commit.
//! - The project root inside a submodule: the submodule's own repository is
//!   read. [Repo::submodule_of] names the superproject's folder when the git
//!   folder sits in `<superproject>/.git/modules/` (a path test; git is not
//!   run in the superproject).

mod parse;
mod runner;
#[cfg(test)]
pub(crate) mod testgit;
#[cfg(test)]
pub(crate) mod tests;

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

pub use parse::FileSet;
pub use runner::{
    Cancel, Check, Git, GitError, LocateError, MIN_VERSION, Output, run_bounded, run_bounded_until,
};

use parse::{Collect, RawEntry};

/// One fact: its value, or why it is not available.
pub type Fact<T> = Result<T, NotAvailable>;

/// Why a fact is not available. States of the repository first, then a
/// failing command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotAvailable {
    /// The project root cannot be resolved (missing, no permission).
    RootUnreadable { detail: String },
    /// git says the folder is not in a repository; its message, raw.
    NotARepository { git_says: String },
    /// A bare repository has no work tree.
    BareRepository,
    /// The project root is inside the git folder itself.
    InsideGitDir,
    /// The project root is not inside the work tree (core.worktree elsewhere).
    OutsideWorkTree,
    /// The current branch has no commit yet.
    UnbornHead,
    /// HEAD is detached: there is no current branch.
    DetachedHead,
    /// The current branch has no upstream configured.
    NoUpstream,
    /// A ref that is configured or pointed to does not exist (an upstream
    /// that is gone, an origin/HEAD that names a missing branch).
    RefMissing { refname: OsString },
    /// The repository has no remote at all (so no upstream and no default
    /// branch can be known).
    NoRemote,
    /// There is no remote named origin.
    NoOrigin,
    /// origin exists but its default branch is not known locally
    /// (`refs/remotes/origin/HEAD` is not set; `git remote set-head origin
    /// --auto` sets it, over the network).
    NoOriginHead,
    /// A shallow clone: history is cut, so merge bases and counts could be
    /// wrong.
    ShallowClone,
    /// HEAD and the other branch share no commit.
    NoCommonAncestor,
    /// The index is split (`core.splitIndex`): git refreshes the time of
    /// the shared index file on every read, so reading it is not read-only.
    SplitIndex,
    /// The folder, or the repository git would read there, is not the one
    /// the user granted (the saved trust entry, `crate::trust::TrustEntry`):
    /// `part` names what differs ("project folder", "work tree", "git
    /// folder", "shared git folder"), `found` what is there now and
    /// `granted` what was granted. Nothing else is read.
    NotTheTrustedRepository {
        part: &'static str,
        found: Option<PathBuf>,
        granted: Option<PathBuf>,
    },
    /// HEAD, the index, the refs or the repository changed while the facts
    /// were read, twice in a row: the sets would mix two moments.
    ChangedDuringRead,
    /// The reading was stopped by its [Cancel] signal (trust withdrawn,
    /// another project, a newer reading, the screen gone); `why` says
    /// which. Its facts are never shown.
    Cancelled { why: String },
    /// A git command failed, timed out or printed too much.
    Git(GitError),
}

impl std::fmt::Display for NotAvailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotAvailable::RootUnreadable { detail } => {
                write!(f, "the project folder cannot be read: {detail}")
            }
            NotAvailable::NotARepository { git_says } => {
                write!(f, "not in a git repository ({})", git_says.trim_end())
            }
            NotAvailable::BareRepository => write!(f, "a bare repository has no work tree"),
            NotAvailable::InsideGitDir => write!(f, "the folder is inside the git folder"),
            NotAvailable::OutsideWorkTree => {
                write!(f, "the folder is outside the repository's work tree")
            }
            NotAvailable::UnbornHead => write!(f, "the branch has no commit yet"),
            NotAvailable::DetachedHead => write!(f, "HEAD is detached (no current branch)"),
            NotAvailable::NoUpstream => write!(f, "the branch has no upstream"),
            NotAvailable::RefMissing { refname } => {
                write!(f, "{} does not exist", refname.to_string_lossy())
            }
            NotAvailable::NoRemote => write!(f, "the repository has no remote"),
            NotAvailable::NoOrigin => write!(f, "there is no remote named origin"),
            NotAvailable::NoOriginHead => {
                write!(f, "the default branch of origin is not known locally")
            }
            NotAvailable::ShallowClone => {
                write!(
                    f,
                    "a shallow clone: history is cut, so this cannot be exact"
                )
            }
            NotAvailable::NoCommonAncestor => write!(f, "the branches share no commit"),
            NotAvailable::SplitIndex => write!(
                f,
                "the git setting core.splitIndex is on, and reading that index writes to the git folder; with it off, git hints list them"
            ),
            NotAvailable::NotTheTrustedRepository {
                part,
                found,
                granted,
            } => {
                let show = |p: &Option<PathBuf>| {
                    p.as_ref()
                        .map_or_else(|| "none".to_string(), |p| p.display().to_string())
                };
                if found == granted {
                    write!(
                        f,
                        "the {part} {} was replaced since git hints were turned on for it",
                        show(found)
                    )
                } else {
                    write!(
                        f,
                        "the {part} is {} now, not {} that git hints were turned on for",
                        show(found),
                        show(granted)
                    )
                }
            }
            NotAvailable::ChangedDuringRead => write!(
                f,
                "the repository changed while git was read (twice); try again"
            ),
            NotAvailable::Cancelled { why } => write!(f, "the git reading was stopped: {why}"),
            NotAvailable::Git(e) => write!(f, "{e}"),
        }
    }
}

impl From<GitError> for NotAvailable {
    fn from(e: GitError) -> Self {
        NotAvailable::Git(e)
    }
}

/// The most filter drivers and configured hooks a reading neutralises;
/// more refuses the reading.
const INVENTORY_MAX: usize = 1000;
/// The most bytes of their names, in all.
const INVENTORY_BYTES: usize = 64 * 1024;

/// The most tracked files listed by default ([Options::max_tracked]): the
/// app's refresh stats each of them every few seconds, and above this it
/// falls back to a slower full reading (`app::guidance::watch`).
pub const TRACKED_CAP: usize = 20_000;

/// Limits of one reading.
#[derive(Clone, Debug)]
pub struct Options {
    /// The longest one git command may take.
    pub command_timeout: Duration,
    /// The longest the whole reading may take; commands after it are not run
    /// and their facts are not available.
    pub total_budget: Duration,
    /// The most bytes one command may print on stdout.
    pub max_output: usize,
    /// The longest list in a [FileSet]; the rest is counted in `more`.
    pub max_files: usize,
    /// The longest list of tracked files ([Facts::tracked]).
    pub max_tracked: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            command_timeout: Duration::from_secs(10),
            total_budget: Duration::from_secs(30),
            max_output: 16 * 1024 * 1024,
            max_files: 5000,
            max_tracked: TRACKED_CAP,
        }
    }
}

/// Where the project sits in its repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The top of the work tree, as git prints it.
    pub top: PathBuf,
    /// The project root relative to the top; empty when it is the top.
    pub prefix: PathBuf,
    /// The repository's git folder (absolute; for a linked work tree its
    /// private folder).
    pub git_dir: PathBuf,
    /// The common git folder (absolute; the main git folder of a linked
    /// work tree, else git_dir).
    pub common_dir: PathBuf,
    /// A shallow clone.
    pub shallow: bool,
    /// Some(superproject folder) when the git folder lies in
    /// `<superproject>/.git/modules/`.
    pub submodule_of: Option<PathBuf>,
}

/// What HEAD is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    /// On a branch (name without `refs/heads/`) at a commit.
    Branch { name: OsString, oid: String },
    /// Detached at a commit.
    Detached { oid: String },
    /// On a branch with no commit yet.
    Unborn { name: OsString },
}

impl Head {
    fn oid(&self) -> Option<&str> {
        match self {
            Head::Branch { oid, .. } | Head::Detached { oid } => Some(oid),
            Head::Unborn { .. } => None,
        }
    }
}

/// Commits on each side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AheadBehind {
    /// Commits reachable from HEAD and not from the other ref.
    pub ahead: u64,
    /// Commits reachable from the other ref and not from HEAD.
    pub behind: u64,
}

/// HEAD compared with another ref (the upstream, or origin's default branch).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tracking {
    /// The full ref name, e.g. `refs/remotes/origin/main`. A local copy: the
    /// reader never contacts the remote, so it is as fresh as the last fetch.
    pub refname: OsString,
    /// The commit the ref points to.
    pub oid: String,
    /// The best common ancestor of HEAD and the ref.
    pub merge_base: Fact<String>,
    /// Commits ahead of and behind the ref.
    pub counts: Fact<AheadBehind>,
}

/// Everything read about one project root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The project root that was read (canonical when it could be resolved).
    pub root: PathBuf,
    pub repo: Fact<Repo>,
    pub head: Fact<Head>,
    pub upstream: Fact<Tracking>,
    /// origin's default branch.
    pub default_branch: Fact<Tracking>,
    pub staged: Fact<FileSet>,
    pub unstaged: Fact<FileSet>,
    pub untracked: Fact<FileSet>,
    /// Files changed in the commits ahead of the upstream.
    pub ahead_of_upstream: Fact<FileSet>,
    /// Files changed on this branch since the merge base with origin's
    /// default branch.
    pub since_default_base: Fact<FileSet>,
    /// Every file in the index inside the project folder (`ls-files`),
    /// at most [Options::max_tracked]; the rest counted in `more`.
    pub tracked: Fact<FileSet>,
}

impl Facts {
    fn unavailable(root: PathBuf, why: NotAvailable) -> Facts {
        Facts {
            root,
            repo: Err(why.clone()),
            head: Err(why.clone()),
            upstream: Err(why.clone()),
            default_branch: Err(why.clone()),
            staged: Err(why.clone()),
            unstaged: Err(why.clone()),
            untracked: Err(why.clone()),
            ahead_of_upstream: Err(why.clone()),
            since_default_base: Err(why.clone()),
            tracked: Err(why),
        }
    }
}

/// One worktree git has registered for the repository (`git worktree list
/// --porcelain -z`), raw as git printed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    /// The top of its work tree, absolute, as git recorded it.
    pub path: PathBuf,
    /// The full ref it has checked out (`refs/heads/<name>`); None when
    /// detached or bare.
    pub branch: Option<OsString>,
    /// HEAD is detached there.
    pub detached: bool,
    /// The main worktree of a bare repository: no work tree.
    pub bare: bool,
    /// git says it can be pruned (its folder or its git file is gone), with
    /// git's reason (may be empty).
    pub prunable: Option<String>,
}

/// The worktrees of a repository, and the top of the work tree the read
/// folder is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktrees {
    /// The top of the work tree that holds the read folder, as git prints it.
    pub top: PathBuf,
    /// The git folder of that work tree and the shared git folder (as
    /// [Repo::git_dir] and [Repo::common_dir]): git names the shared one's
    /// parent as the main worktree, also when it is no work tree (a
    /// separate git folder, a submodule's `.git/modules/<name>`).
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    /// Every registered worktree, the main one first, in git's order.
    pub list: Vec<Worktree>,
}

/// A located git and the limits of a reading. Locate once, read many times.
#[derive(Clone, Debug)]
pub struct Reader {
    git: Git,
    opts: Options,
}

impl Reader {
    /// Locate git in the absolute entries of path_env (normally
    /// `std::env::var_os("PATH")`) and check its version. Runs `git version`
    /// once, bounded by [Options::command_timeout].
    pub fn new(path_env: Option<&OsStr>, opts: Options) -> Result<Reader, LocateError> {
        Self::with_env(path_env, std::env::vars_os(), opts)
    }

    /// As [Reader::new], with the variables the git environment is built from
    /// given (tests pass hostile ones).
    pub fn with_env<I>(
        path_env: Option<&OsStr>,
        inherited: I,
        opts: Options,
    ) -> Result<Reader, LocateError>
    where
        I: IntoIterator<Item = (OsString, OsString)>,
    {
        let git = Git::locate(path_env, inherited, opts.command_timeout, opts.max_output)?;
        Ok(Reader { git, opts })
    }

    /// Read every fact about the project root of a trust grant (the saved
    /// entry, `crate::trust::TrustEntry`). The folder, and the repository
    /// git reports there (work tree, git folder, shared git folder), must
    /// be the granted ones; anything else is refused with what differs
    /// ([NotAvailable::NotTheTrustedRepository]), before git runs when the
    /// folders on disk already differ, and again on a retry. Blocks for the
    /// git commands (some tens of milliseconds on a small repository; never
    /// longer than [Options::total_budget] plus one command's grace); run
    /// it off the interface thread.
    ///
    /// `cancel` stops the reading (see [Cancel]): it is asked before each
    /// command, together with the on-disk identity check, and a command
    /// that runs when it is given is killed with its process group. A
    /// stopped reading answers [NotAvailable::Cancelled] for every fact
    /// (or the identity refusal that stopped it), never a partial result.
    pub fn read_granted(&self, grant: &crate::trust::TrustEntry, cancel: &Cancel) -> Facts {
        self.read_at(grant.root(), grant.repo.as_ref(), cancel)
    }

    fn read_at(
        &self,
        project_root: &Path,
        granted: Option<&crate::trust::RepoIdentity>,
        cancel: &Cancel,
    ) -> Facts {
        let stopped =
            |root: PathBuf| Facts::unavailable(root, NotAvailable::Cancelled { why: cancel.why() });
        let deadline = Instant::now() + self.opts.total_budget;
        let root = match std::fs::canonicalize(project_root) {
            Ok(r) => r,
            Err(e) => {
                return Facts::unavailable(
                    project_root.to_path_buf(),
                    NotAvailable::RootUnreadable {
                        detail: e.to_string(),
                    },
                );
            }
        };
        if root != project_root {
            return Facts::unavailable(
                root.clone(),
                NotAvailable::NotTheTrustedRepository {
                    part: "project folder",
                    found: Some(root),
                    granted: Some(project_root.to_path_buf()),
                },
            );
        }
        // The facts come from many commands. HEAD, the index, the refs and
        // the repository's identity are compared before and after; a
        // change reads again once, a second change gives no facts.
        let mut facts = None;
        for _ in 0..2 {
            if cancel.check_now() {
                return stopped(root);
            }
            let before = Stamp::now(&root);
            let mut refs_same = true;
            let refused = std::cell::RefCell::new(None);
            let f = self.read_once(&root, granted, deadline, cancel, &refused, &mut refs_same);
            // The repository changed between two commands: nothing read
            // from it is returned, only the refusal.
            if let Some(why) = refused.take() {
                return Facts::unavailable(root, why);
            }
            if cancel.is_cancelled() {
                // Stopped part way: nothing of what was read.
                return stopped(root);
            }
            if refs_same && Stamp::now(&root) == before {
                return f;
            }
            facts = Some(f);
        }
        let last = facts.expect("read twice");
        let mut f = Facts::unavailable(last.root, NotAvailable::ChangedDuringRead);
        f.repo = last.repo;
        f
    }

    /// The worktrees of the repository of a trust grant (`git worktree
    /// list --porcelain -z`): every worktree git has registered, wherever
    /// it lives, with the same checks as [Reader::read_granted] before and
    /// between the commands (the folder and the repository must be the
    /// granted ones, the configured programs switched off). Blocking; run
    /// it off the interface thread, or where a launch check may wait for a
    /// few git commands.
    pub fn worktrees_granted(
        &self,
        grant: &crate::trust::TrustEntry,
        cancel: &Cancel,
    ) -> Fact<Worktrees> {
        let stopped = || NotAvailable::Cancelled { why: cancel.why() };
        let project_root = grant.root();
        let granted = grant.repo.as_ref();
        let root =
            std::fs::canonicalize(project_root).map_err(|e| NotAvailable::RootUnreadable {
                detail: e.to_string(),
            })?;
        if root != project_root {
            return Err(NotAvailable::NotTheTrustedRepository {
                part: "project folder",
                found: Some(root),
                granted: Some(project_root.to_path_buf()),
            });
        }
        if cancel.check_now() {
            return Err(stopped());
        }
        let refused = std::cell::RefCell::new(None);
        let mut run = Run {
            git: &self.git,
            dir: &root,
            extra: Vec::new(),
            deadline: Instant::now() + self.opts.total_budget,
            cancel,
            granted,
            refused: &refused,
            config_moved: std::cell::Cell::new(false),
        };
        let listed = run.start().map_err(|(why, _)| why).and_then(|repo| {
            let args = ["worktree", "list", "--porcelain", "-z"];
            let out = run.ok(&args)?;
            let list = parse::worktrees(&out).map_err(|e| {
                let os: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
                NotAvailable::from(unexpected(&os, e.as_bytes()))
            })?;
            Ok(Worktrees {
                top: repo.top,
                git_dir: repo.git_dir,
                common_dir: repo.common_dir,
                list,
            })
        });
        // The repository changed between two commands, or the reading was
        // stopped: nothing read from it is returned.
        if let Some(why) = refused.take() {
            return Err(why);
        }
        if cancel.is_cancelled() {
            return Err(stopped());
        }
        listed
    }

    /// [Reader::read_granted] for a folder as it is now (the grant made
    /// from a fresh look at it), for tests of the reading itself.
    #[cfg(test)]
    pub fn read(&self, project_root: &Path) -> Facts {
        let now = std::fs::canonicalize(project_root).map(|root| {
            let id = crate::trust::repository_identity(&root).ok().flatten();
            (root, id)
        });
        match now {
            Ok((root, id)) => self.read_at(&root, id.as_ref(), &Cancel::new()),
            Err(e) => Facts::unavailable(
                project_root.to_path_buf(),
                NotAvailable::RootUnreadable {
                    detail: e.to_string(),
                },
            ),
        }
    }

    fn read_once(
        &self,
        root: &Path,
        granted: Option<&crate::trust::RepoIdentity>,
        deadline: Instant,
        cancel: &Cancel,
        refused: &std::cell::RefCell<Option<NotAvailable>>,
        refs_same: &mut bool,
    ) -> Facts {
        let root = root.to_path_buf();
        let mut run = Run {
            git: &self.git,
            dir: &root,
            extra: Vec::new(),
            deadline,
            cancel,
            granted,
            refused,
            config_moved: std::cell::Cell::new(false),
        };
        let repo = match run.start() {
            Ok(r) => r,
            Err((why, repo)) => {
                let mut facts = Facts::unavailable(root.clone(), why);
                if let Some(repo) = repo {
                    facts.repo = Ok(*repo);
                }
                return facts;
            }
        };
        let max = self.opts.max_files;
        let head = run.head();
        #[cfg(test)]
        tests::mid_read();
        let head_oid = head.as_ref().ok().and_then(Head::oid).map(str::to_string);
        let upstream = run.upstream(&head, repo.shallow);
        let default_branch = run.default_branch(&head, repo.shallow);
        // A split index is refreshed (its shared file's time) by every
        // command that reads the index: those facts are not read at all.
        // diff-tree loads the index too (measured on git 2.56.1: the shared
        // index's time changes), so the two history sets go with them; the
        // refs, merge bases and counts need no index and are read.
        let split = has_split_index(&repo.git_dir);
        let no = || Err(NotAvailable::SplitIndex);
        let (staged, unstaged, untracked, tracked) = if split {
            (no(), no(), no(), no())
        } else {
            (
                run.staged(head_oid.as_deref(), &head, max),
                run.unstaged(max),
                run.untracked(max),
                run.tracked(self.opts.max_tracked),
            )
        };
        let (ahead_of_upstream, since_default_base) = if split {
            (no(), no())
        } else {
            (
                run.history_set(&upstream, head_oid.as_deref(), max),
                run.history_set(&default_branch, head_oid.as_deref(), max),
            )
        };
        #[cfg(test)]
        tests::late_read();
        *refs_same = !run.config_moved.get()
            && run.refs_unchanged(&head, &upstream, &default_branch)
            // A driver or hook configured during the reading was not
            // neutralised for the commands after it: read again.
            && run.config_overrides().ok().as_ref() == Some(&run.extra);
        Facts {
            root,
            repo: Ok(repo),
            head,
            upstream,
            default_branch,
            staged,
            unstaged,
            untracked,
            ahead_of_upstream,
            since_default_base,
            tracked,
        }
    }
}

/// One reading: the folder, the driver overrides, the deadline, the
/// cancel signal and the granted repository (checked before each command).
struct Run<'a> {
    git: &'a Git,
    dir: &'a Path,
    extra: Vec<(OsString, OsString)>,
    deadline: Instant,
    cancel: &'a Cancel,
    granted: Option<&'a crate::trust::RepoIdentity>,
    /// The identity refusal that stopped the reading, if one did.
    refused: &'a std::cell::RefCell<Option<NotAvailable>>,
    /// The driver and hook inventory differed from [Run::extra] before a
    /// command that reads work tree files through conversions: the
    /// reading is made again.
    config_moved: std::cell::Cell<bool>,
}

fn shown(args: &[&OsStr]) -> String {
    args.iter()
        .map(|a| a.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

fn exit_error(args: &[&OsStr], out: &runner::Output) -> GitError {
    GitError::Exit {
        args: shown(args),
        code: out.code,
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn unexpected(args: &[&OsStr], output: &[u8]) -> GitError {
    GitError::Unexpected {
        args: shown(args),
        output: String::from_utf8_lossy(output).into_owned(),
    }
}

impl Run<'_> {
    /// The first steps of every reading: the repository on disk (found
    /// without git) must be the granted one before git runs at all; then
    /// the one git reports, and the overrides that switch off its
    /// configured programs are made ([Run::extra]). Err: why nothing else
    /// may run, with the repository when git had named it.
    fn start(&mut self) -> Result<Repo, (NotAvailable, Option<Box<Repo>>)> {
        on_disk_as_granted(self.dir, self.granted).map_err(|why| (why, None))?;
        let repo = self.repo_state().map_err(|why| (why, None))?;
        // git must use the repository the user granted, not one it found
        // some other way.
        if let Err(why) = same_as_granted(self.dir, &repo, self.granted) {
            return Err((why, Some(Box::new(repo))));
        }
        match self.config_overrides() {
            Ok(extra) => self.extra = extra,
            // Without the list of drivers no further command is run.
            Err(e) => return Err((e.into(), Some(Box::new(repo)))),
        }
        Ok(repo)
    }

    /// One command, after the checks of [Reader::read_granted]: the cancel
    /// signal (with its own check), then the repository on disk must still
    /// be the granted one; a failed identity check gives the signal.
    fn exec(&self, args: &[&OsStr]) -> Result<runner::Output, GitError> {
        let stop = || GitError::Cancelled { args: shown(args) };
        if self.cancel.check_now() {
            return Err(stop());
        }
        if let Err(why) = on_disk_as_granted(self.dir, self.granted) {
            self.cancel.cancel(why.to_string());
            *self.refused.borrow_mut() = Some(why);
            return Err(stop());
        }
        self.git.run_until(
            self.dir,
            &self.extra,
            args,
            self.deadline,
            Some(self.cancel),
        )
    }

    /// stdout of a command that must succeed.
    fn ok(&self, args: &[&str]) -> Result<Vec<u8>, GitError> {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.ok_os(&args)
    }

    fn ok_os(&self, args: &[&OsStr]) -> Result<Vec<u8>, GitError> {
        let out = self.exec(args)?;
        if out.code == Some(0) {
            Ok(out.stdout)
        } else {
            Err(exit_error(args, &out))
        }
    }

    /// stdout when the command succeeds, None when it ends with status 1 (the
    /// "no such thing" answer of symbolic-ref -q, rev-parse --verify -q,
    /// merge-base and config --get-regexp).
    fn maybe(&self, args: &[&OsStr]) -> Result<Option<Vec<u8>>, GitError> {
        let out = self.exec(args)?;
        match out.code {
            Some(0) => Ok(Some(out.stdout)),
            Some(1) => Ok(None),
            _ => Err(exit_error(args, &out)),
        }
    }

    fn repo_state(&self) -> Result<Repo, NotAvailable> {
        let args = [
            "rev-parse",
            "--is-inside-work-tree",
            "--is-inside-git-dir",
            "--is-bare-repository",
            "--is-shallow-repository",
        ];
        let os: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        let out = self.exec(&os)?;
        if out.code != Some(0) {
            let says = String::from_utf8_lossy(&out.stderr).into_owned();
            if says.contains("not a git repository") {
                return Err(NotAvailable::NotARepository { git_says: says });
            }
            return Err(exit_error(&os, &out).into());
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let flags: Vec<&str> = text.lines().collect();
        let [in_work_tree, in_git_dir, bare, shallow] = flags[..] else {
            return Err(unexpected(&os, &out.stdout).into());
        };
        if bare == "true" {
            return Err(NotAvailable::BareRepository);
        }
        if in_git_dir == "true" {
            return Err(NotAvailable::InsideGitDir);
        }
        if in_work_tree != "true" {
            return Err(NotAvailable::OutsideWorkTree);
        }
        let top = parse::path_of(parse::one_line(
            &self.ok(&["rev-parse", "--show-toplevel"])?,
        ));
        let prefix = parse::path_of(parse::one_line(&self.ok(&["rev-parse", "--show-prefix"])?));
        let git_dir = parse::path_of(parse::one_line(
            &self.ok(&["rev-parse", "--absolute-git-dir"])?,
        ));
        let common_dir = parse::path_of(parse::one_line(&self.ok(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ])?));
        let submodule_of = superproject_of(&git_dir);
        Ok(Repo {
            top,
            prefix,
            git_dir,
            common_dir,
            shallow: shallow == "true",
            submodule_of,
        })
    }

    /// The overrides that empty every filter driver and switch off every
    /// configured hook (`hook.<name>.command`) defined in any scope.
    fn config_overrides(&self) -> Result<Vec<(OsString, OsString)>, GitError> {
        let args: Vec<&OsStr> = [
            "config",
            "-z",
            "--name-only",
            "--get-regexp",
            r"^(filter|hook)\.",
        ]
        .iter()
        .map(OsStr::new)
        .collect();
        let Some(out) = self.maybe(&args)? else {
            return Ok(Vec::new());
        };
        // (section, name) pairs, each once; a name may itself hold dots.
        // Bounded: a repository with more drivers and hooks than
        // INVENTORY_MAX, or longer names than INVENTORY_BYTES in all, is
        // refused (no further command), so the overrides stay small.
        let mut seen: std::collections::BTreeSet<(&'static str, Vec<u8>)> =
            std::collections::BTreeSet::new();
        let mut bytes = 0usize;
        for key in parse::nul_items(&out) {
            let (section, rest) = if let Some(r) = key.strip_prefix(b"filter.") {
                ("filter", r)
            } else if let Some(r) = key.strip_prefix(b"hook.") {
                ("hook", r)
            } else {
                continue;
            };
            let Some(dot) = rest.iter().rposition(|b| *b == b'.') else {
                continue;
            };
            let item = (section, rest[..dot].to_vec());
            if !seen.contains(&item) {
                bytes += item.1.len();
                seen.insert(item);
                if seen.len() > INVENTORY_MAX || bytes > INVENTORY_BYTES {
                    return Err(unexpected(
                        &args,
                        format!(
                            "more than {INVENTORY_MAX} filter drivers and hooks (or {INVENTORY_BYTES} bytes of their names) are configured"
                        )
                        .as_bytes(),
                    ));
                }
            }
        }
        let mut extra = Vec::new();
        for (section, name) in seen {
            let vars: &[(&str, &str)] = if section == "filter" {
                &[
                    ("clean", ""),
                    ("smudge", ""),
                    ("process", ""),
                    ("required", "false"),
                ]
            } else {
                // No command used here fires a hook event (measured: the
                // porcelain `git diff` that writes the index fires
                // post-index-change, also through hook.<name>.command, which
                // core.hooksPath does not cover). An empty event resets the
                // list; enabled=false is the newer switch.
                &[("event", ""), ("enabled", "false")]
            };
            for (var, value) in vars {
                let mut key = format!("{section}.").into_bytes();
                key.extend_from_slice(&name);
                key.push(b'.');
                key.extend_from_slice(var.as_bytes());
                extra.push((parse::os_of(&key), OsString::from(value)));
            }
        }
        Ok(extra)
    }

    /// Before a command that reads work tree files through git's
    /// conversions (diff-files, hash-object): the driver and hook inventory
    /// must still be the one the overrides were made from; else no such
    /// command runs and the reading is made again ([Run::config_moved]).
    fn same_inventory(&self) -> Result<(), NotAvailable> {
        if self.config_overrides()? == self.extra {
            Ok(())
        } else {
            self.config_moved.set(true);
            Err(NotAvailable::ChangedDuringRead)
        }
    }

    fn verify(&self, rev: &[u8]) -> Result<Option<String>, GitError> {
        let mut spec = rev.to_vec();
        spec.extend_from_slice(b"^{commit}");
        let spec = parse::os_of(&spec);
        let args = [
            OsStr::new("rev-parse"),
            OsStr::new("-q"),
            OsStr::new("--verify"),
            OsStr::new("--end-of-options"),
            &spec,
        ];
        Ok(self
            .maybe(&args)?
            .map(|o| String::from_utf8_lossy(parse::one_line(&o)).into_owned()))
    }

    fn head(&self) -> Fact<Head> {
        let args = [
            OsStr::new("symbolic-ref"),
            OsStr::new("-q"),
            OsStr::new("HEAD"),
        ];
        let target = self.maybe(&args)?;
        let oid = self.verify(b"HEAD")?;
        Ok(match (target, oid) {
            (Some(t), oid) => {
                let full = parse::one_line(&t);
                let name = parse::os_of(full.strip_prefix(b"refs/heads/").unwrap_or(full));
                match oid {
                    Some(oid) => Head::Branch { name, oid },
                    None => Head::Unborn { name },
                }
            }
            (None, Some(oid)) => Head::Detached { oid },
            (None, None) => {
                return Err(unexpected(&args, b"HEAD is neither a branch nor a commit").into());
            }
        })
    }

    /// Merge base and counts of HEAD against a commit.
    fn compare(&self, head: &str, other: &str, shallow: bool) -> (Fact<String>, Fact<AheadBehind>) {
        if shallow {
            return (
                Err(NotAvailable::ShallowClone),
                Err(NotAvailable::ShallowClone),
            );
        }
        let base = (|| {
            let args = [
                OsStr::new("merge-base"),
                OsStr::new(head),
                OsStr::new(other),
            ];
            match self.maybe(&args)? {
                Some(o) => Ok(String::from_utf8_lossy(parse::one_line(&o)).into_owned()),
                None => Err(NotAvailable::NoCommonAncestor),
            }
        })();
        let counts = (|| {
            let range = format!("{head}...{other}");
            let args = ["rev-list", "--left-right", "--count", &range];
            let out = self.ok(&args)?;
            let text = String::from_utf8_lossy(&out);
            let mut it = text.split_whitespace().map(str::parse::<u64>);
            match (it.next(), it.next(), it.next()) {
                (Some(Ok(ahead)), Some(Ok(behind)), None) => Ok(AheadBehind { ahead, behind }),
                _ => {
                    let os: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
                    Err(unexpected(&os, &out).into())
                }
            }
        })();
        (base, counts)
    }

    fn tracking(&self, refname: OsString, head: &Fact<Head>, shallow: bool) -> Fact<Tracking> {
        let Some(oid) = self.verify(refname.as_bytes())? else {
            return Err(NotAvailable::RefMissing { refname });
        };
        let (merge_base, counts) = match head {
            Ok(h) => match h.oid() {
                Some(h) => self.compare(h, &oid, shallow),
                None => (Err(NotAvailable::UnbornHead), Err(NotAvailable::UnbornHead)),
            },
            Err(e) => (Err(e.clone()), Err(e.clone())),
        };
        Ok(Tracking {
            refname,
            oid,
            merge_base,
            counts,
        })
    }

    fn upstream(&self, head: &Fact<Head>, shallow: bool) -> Fact<Tracking> {
        let refname = self.upstream_ref(head)?;
        self.tracking(refname, head, shallow)
    }

    /// The full name of the current branch's upstream ref.
    fn upstream_ref(&self, head: &Fact<Head>) -> Fact<OsString> {
        let name = match head.as_ref().map_err(Clone::clone)? {
            Head::Branch { name, .. } => name,
            Head::Detached { .. } => return Err(NotAvailable::DetachedHead),
            Head::Unborn { .. } => return Err(NotAvailable::UnbornHead),
        };
        let mut full = b"refs/heads/".to_vec();
        full.extend_from_slice(name.as_bytes());
        let pattern = parse::os_of(&full);
        let args = [
            OsStr::new("for-each-ref"),
            OsStr::new("--format=%(refname)%00%(upstream)"),
            &pattern,
        ];
        let out = self.ok_os(&args)?;
        // The pattern also matches refs below it (refs/heads/<name>/x); take
        // the exact line. Ref names hold no newline and no NUL.
        let upstream = out
            .split(|b| *b == b'\n')
            .filter_map(|line| {
                let nul = line.iter().position(|b| *b == 0)?;
                (line[..nul] == full[..]).then(|| line[nul + 1..].to_vec())
            })
            .next()
            .unwrap_or_default();
        if upstream.is_empty() {
            return Err(if self.has_remote()? {
                NotAvailable::NoUpstream
            } else {
                NotAvailable::NoRemote
            });
        }
        Ok(parse::os_of(&upstream))
    }

    fn default_branch(&self, head: &Fact<Head>, shallow: bool) -> Fact<Tracking> {
        let refname = self.default_ref()?;
        self.tracking(refname, head, shallow)
    }

    /// The ref origin's HEAD names (origin's default branch).
    fn default_ref(&self) -> Fact<OsString> {
        let args = [
            OsStr::new("symbolic-ref"),
            OsStr::new("-q"),
            OsStr::new("refs/remotes/origin/HEAD"),
        ];
        let Some(target) = self.maybe(&args)? else {
            let args: Vec<&OsStr> = [
                "config",
                "-z",
                "--name-only",
                "--get-regexp",
                r"^remote\.origin\.",
            ]
            .iter()
            .map(OsStr::new)
            .collect();
            return Err(match self.maybe(&args)? {
                Some(_) => NotAvailable::NoOriginHead,
                None if self.has_remote()? => NotAvailable::NoOrigin,
                None => NotAvailable::NoRemote,
            });
        };
        Ok(parse::os_of(parse::one_line(&target)))
    }

    /// Whether the refs the facts came from are, read again through git now
    /// (whatever the ref backend, reftable too), as the facts say: HEAD's
    /// branch and commit, the upstream's name and commit, origin's default
    /// branch and its commit. A ref that cannot be
    /// read again counts as changed: the facts may be stale.
    fn refs_unchanged(
        &self,
        head: &Fact<Head>,
        upstream: &Fact<Tracking>,
        default: &Fact<Tracking>,
    ) -> bool {
        if self.head() != *head {
            return false;
        }
        let same = |was: &Fact<Tracking>, now: Fact<OsString>| match (was, now) {
            (Ok(t), Ok(n)) => {
                t.refname == n && self.verify(n.as_bytes()).ok() == Some(Some(t.oid.clone()))
            }
            (Err(NotAvailable::RefMissing { refname }), Ok(n)) => {
                *refname == n && self.verify(n.as_bytes()).ok() == Some(None)
            }
            (Err(a), Err(b)) => *a == b,
            _ => false,
        };
        same(upstream, self.upstream_ref(head)) && same(default, self.default_ref())
    }

    /// Whether any remote is configured (a `remote.<name>.*` key in any
    /// scope; key names only, no URL is read).
    fn has_remote(&self) -> Result<bool, GitError> {
        let args: Vec<&OsStr> = ["config", "-z", "--name-only", "--get-regexp", r"^remote\."]
            .iter()
            .map(OsStr::new)
            .collect();
        Ok(self.maybe(&args)?.is_some())
    }

    fn diff(&self, args: &[&str], max: usize) -> Result<(Vec<RawEntry>, FileSet), GitError> {
        let out = self.ok(args)?;
        let entries = parse::raw_diff(&out).map_err(|e| {
            let os: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
            unexpected(&os, e.as_bytes())
        })?;
        let set = parse::diff_set(&entries, max);
        Ok((entries, set))
    }

    fn staged(&self, head_oid: Option<&str>, head: &Fact<Head>, max: usize) -> Fact<FileSet> {
        if let Some(oid) = head_oid {
            let args = [
                "diff-index",
                "--cached",
                "--raw",
                "-z",
                "--no-renames",
                "--ignore-submodules=all",
                "--relative",
                oid,
            ];
            return Ok(self.diff(&args, max)?.1);
        }
        match head {
            // No commit: everything in the index is staged. ls-files lists
            // the folder it runs in, relative to it.
            Ok(Head::Unborn { .. }) => {
                let args = ["ls-files", "-z", "--stage"];
                let out = self.ok(&args)?;
                let items = parse::staged_index(&out).map_err(|e| {
                    let os: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
                    unexpected(&os, e.as_bytes())
                })?;
                let mut c = Collect::new(max);
                for (mode, path) in items {
                    if mode != parse::GITLINK {
                        c.file(&path);
                    }
                }
                Ok(c.finish())
            }
            Ok(_) => Err(unexpected(&[OsStr::new("rev-parse")], b"HEAD has no commit").into()),
            Err(e) => Err(e.clone()),
        }
    }

    fn unstaged(&self, max: usize) -> Fact<FileSet> {
        let args = [
            "diff-files",
            "--raw",
            "-z",
            "--no-renames",
            "--ignore-submodules=all",
            "--relative",
        ];
        self.same_inventory()?;
        let (entries, _) = self.diff(&args, usize::MAX)?;
        // Entries whose work tree object git did not compute because only the
        // stat data differs: hash the file and compare with the index.
        let zero = |oid: &str| oid.bytes().all(|b| b == b'0');
        let is_file = |m: u32| m == 0o100644 || m == 0o100755;
        let unsure: Vec<&RawEntry> = entries
            .iter()
            .filter(|e| {
                e.status == b'M'
                    && e.old_mode == e.new_mode
                    && is_file(e.new_mode)
                    && zero(&e.new_oid)
            })
            .collect();
        let mut same: std::collections::HashSet<&[u8]> = std::collections::HashSet::new();
        for batch in unsure.chunks(256) {
            let paths: Vec<OsString> = batch.iter().map(|e| parse::os_of(&e.path)).collect();
            self.same_inventory()?;
            let mut args: Vec<&OsStr> = vec![OsStr::new("hash-object"), OsStr::new("--")];
            args.extend(paths.iter().map(OsString::as_os_str));
            let out = self.ok_os(&args)?;
            let oids: Vec<&[u8]> = out
                .split(|b| *b == b'\n')
                .filter(|l| !l.is_empty())
                .collect();
            if oids.len() != batch.len() {
                return Err(unexpected(&args, &out).into());
            }
            for (e, oid) in batch.iter().zip(oids) {
                if oid == e.old_oid.as_bytes() {
                    same.insert(&e.path);
                }
            }
        }
        let kept: Vec<RawEntry> = entries
            .iter()
            .filter(|e| !same.contains(e.path.as_slice()))
            .cloned()
            .collect();
        Ok(parse::diff_set(&kept, max))
    }

    /// The index's paths inside the project folder, each once (an
    /// unmerged path has several entries).
    fn tracked(&self, max: usize) -> Fact<FileSet> {
        let out = self.ok(&["ls-files", "-z", "--cached"])?;
        let mut c = Collect::new(max);
        let mut last: Option<Vec<u8>> = None;
        for p in parse::nul_items(&out) {
            if last.as_deref() != Some(p.as_slice()) {
                c.file(&p);
            }
            last = Some(p);
        }
        Ok(c.finish())
    }

    fn untracked(&self, max: usize) -> Fact<FileSet> {
        #[cfg(test)]
        if tests::untracked_fails() {
            return Err(GitError::OutputTooLarge {
                args: "ls-files -z --others --exclude-standard".into(),
                limit: 0,
            }
            .into());
        }
        let out = self.ok(&["ls-files", "-z", "--others", "--exclude-standard"])?;
        let mut c = Collect::new(max);
        for p in parse::nul_items(&out) {
            // "dir/": a nested repository, which ls-files does not enter.
            if !p.ends_with(b"/") {
                c.file(&p);
            }
        }
        Ok(c.finish())
    }

    fn history_set(
        &self,
        against: &Fact<Tracking>,
        head_oid: Option<&str>,
        max: usize,
    ) -> Fact<FileSet> {
        let t = against.as_ref().map_err(Clone::clone)?;
        let base = t.merge_base.as_ref().map_err(Clone::clone)?;
        let Some(head) = head_oid else {
            return Err(NotAvailable::UnbornHead);
        };
        let args = [
            "diff-tree",
            "-r",
            "--raw",
            "-z",
            "--no-renames",
            "--ignore-submodules=all",
            "--relative",
            base,
            head,
        ];
        Ok(self.diff(&args, max)?.1)
    }
}

/// The repository found on disk for root (`crate::trust::repository_identity`,
/// no git) compared with the granted one, part by part.
fn on_disk_as_granted(
    root: &Path,
    granted: Option<&crate::trust::RepoIdentity>,
) -> Result<(), NotAvailable> {
    let now =
        crate::trust::repository_identity(root).map_err(|e| NotAvailable::RootUnreadable {
            detail: e.to_string(),
        })?;
    compare_identity(now.as_ref(), granted)
}

/// Which part of two repository identities differs: the git folder (path,
/// device, inode, creation time) first, then the shared git folder.
fn compare_identity(
    now: Option<&crate::trust::RepoIdentity>,
    granted: Option<&crate::trust::RepoIdentity>,
) -> Result<(), NotAvailable> {
    let path = |id: Option<&crate::trust::RepoIdentity>| id.map(|i| PathBuf::from(&i.git_dir));
    let common =
        |id: Option<&crate::trust::RepoIdentity>| id.map(|i| PathBuf::from(i.common_dir()));
    let folder = |id: &crate::trust::RepoIdentity| (id.git_dir.clone(), id.dev, id.ino, id.born);
    let shared =
        |id: &crate::trust::RepoIdentity| id.common.as_deref().map_or_else(|| folder(id), folder);
    match (now, granted) {
        (Some(n), Some(g)) if folder(n) != folder(g) => {
            Err(NotAvailable::NotTheTrustedRepository {
                part: "git folder",
                found: path(now),
                granted: path(granted),
            })
        }
        (Some(n), Some(g)) if shared(n) != shared(g) => {
            Err(NotAvailable::NotTheTrustedRepository {
                part: "shared git folder",
                found: common(now),
                granted: common(granted),
            })
        }
        (Some(_), Some(_)) | (None, None) => Ok(()),
        _ => Err(NotAvailable::NotTheTrustedRepository {
            part: "git folder",
            found: path(now),
            granted: path(granted),
        }),
    }
}

/// What git reports (the work tree top with the prefix, the git folder and
/// the shared git folder) compared with the grant: the work tree must hold
/// root at the granted place, and both folders must be the granted ones
/// (path, device, inode, creation time).
fn same_as_granted(
    root: &Path,
    repo: &Repo,
    granted: Option<&crate::trust::RepoIdentity>,
) -> Result<(), NotAvailable> {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let here = canon(&repo.top.join(&repo.prefix));
    if here != root {
        return Err(NotAvailable::NotTheTrustedRepository {
            part: "work tree",
            found: Some(here),
            granted: Some(root.to_path_buf()),
        });
    }
    let unreadable = |part: &'static str, p: &Path| NotAvailable::NotTheTrustedRepository {
        part,
        found: Some(p.to_path_buf()),
        granted: granted.map(|g| {
            PathBuf::from(if part == "git folder" {
                g.git_dir.as_str()
            } else {
                g.common_dir()
            })
        }),
    };
    let mut git = crate::trust::folder_identity(&repo.git_dir)
        .map_err(|_| unreadable("git folder", &repo.git_dir))?;
    let common = crate::trust::folder_identity(&repo.common_dir)
        .map_err(|_| unreadable("shared git folder", &repo.common_dir))?;
    if common.git_dir != git.git_dir {
        git.common = Some(Box::new(common));
    }
    compare_identity(Some(&git), granted)
}

/// What a change during a reading shows in: the repository's identity and
/// the status data of HEAD, the index, packed-refs and the ref HEAD names.
/// Read without git. Work tree files are not in it: their reading stays a
/// live observation (see the module docs).
///
/// Also the cheap change check of Home's refresh
/// (`app::guidance::watch`): taken without running git, so it is safe
/// for any folder.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Stamp {
    id: Option<crate::trust::RepoIdentity>,
    files: Vec<Option<[i64; 6]>>,
}

impl Stamp {
    /// The stamp of the repository at `root` now (no git command runs).
    pub fn now(root: &Path) -> Stamp {
        use std::os::unix::fs::MetadataExt;
        let id = crate::trust::repository_identity(root).ok().flatten();
        let mut paths = Vec::new();
        if let Some(id) = &id {
            let git = Path::new(&id.git_dir);
            let common = Path::new(id.common_dir());
            paths.push(git.join("HEAD"));
            paths.push(git.join("index"));
            paths.push(common.join("packed-refs"));
            if let Ok(head) = crate::trust::read_small(&git.join("HEAD"), 255)
                && let Some(r) = head.strip_prefix(b"ref: ")
            {
                let r = r.strip_suffix(b"\n").unwrap_or(r);
                paths.push(common.join(OsStr::from_bytes(r)));
            }
        }
        let files = paths
            .iter()
            .map(|p| {
                std::fs::symlink_metadata(p).ok().map(|m| {
                    [
                        m.ino() as i64,
                        m.size() as i64,
                        m.mtime(),
                        m.mtime_nsec(),
                        m.ctime(),
                        m.ctime_nsec(),
                    ]
                })
            })
            .collect();
        Stamp { id, files }
    }
}

/// Whether the git folder holds a shared index (`sharedindex.<hash>`), the
/// sign of a split index. git's read_index_from freshens that file's time
/// on every read (read-cache.c, freshen_shared_index), whatever the lock
/// settings. A leftover shared file without a split index also counts: the
/// cost is a fact not read, never a write.
fn has_split_index(git_dir: &Path) -> bool {
    match std::fs::read_dir(git_dir) {
        Ok(entries) => entries
            .flatten()
            .any(|e| e.file_name().as_bytes().starts_with(b"sharedindex.")),
        // Cannot tell: treat it as split, so nothing reads the index.
        Err(_) => true,
    }
}

/// The superproject folder when git_dir lies in `<super>/.git/modules/...`.
fn superproject_of(git_dir: &Path) -> Option<PathBuf> {
    let comps: Vec<Component> = git_dir.components().collect();
    let i = comps
        .windows(2)
        .position(|w| w[0].as_os_str() == ".git" && w[1].as_os_str() == "modules")?;
    Some(comps[..i].iter().collect())
}
